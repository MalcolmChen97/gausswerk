//! Training splats against views ([`TrainViews`]): splats drawn as the
//! renderer draws them are fitted by gradient descent on every splat
//! parameter at once, in compute shaders ([`TrainJob`], `train.wgsl`).
//! After a bake, the views are of the mesh lit as it was baked
//! (`gw_gpu_bake::mesh::MeshViews`); for Decimate's refine, of the original splats
//! ([`SplatViews`]).
//!
//! The bake fits each splat's colors on its own, from the light at its
//! center. Drawn together, overlapping splats blend: their colors mix,
//! edges blur, and silhouettes come out as soft as the splats are wide.
//! Training on what the views show fixes what the per-splat fit can't
//! see: colors, opacities, shapes and positions settle so that the blend
//! matches the mesh.
//!
//! It follows 3DGS (Kerbl et al. 2023) without densification: one view per
//! step, Adam, an L1 loss. The loss is on color premultiplied by coverage,
//! and on coverage, so silhouettes are fitted without a background. Each
//! step leaves out the splats behind the surface its view sees (the views'
//! depths, `hidden` in `train.wgsl`), so that the far side of a surface
//! can't stand in for a see-through splat in front.
//!
//! Each view is drawn just before the step that uses it, into one pair of
//! targets, so a view's size costs drawing time rather than memory. Views
//! need to be fine, a couple of pixels a splat: splats smaller than a pixel
//! in every view are fitted only as a blend, so their opacities drift where
//! no view tells them apart, and the culling's slack of a couple of pixels
//! lets the far side of thin parts through, which turns them see-through.
//! The maths are written from the published papers (and gsplat's derivation
//! notes); no code is taken from the Inria rasterizer, whose license forbids
//! it. The tests check the kernels' gradients against finite differences
//! of the loss (`gpu/tests.rs`).

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod camera;
#[cfg(all(test, windows))]
mod fxc_tests;
mod gpu;
mod splat_views;
#[cfg(test)]
mod tests;

use glam::Vec4;
use gw_core::SplatCloud;
use gw_core::views::ViewCamera;
use rayon::prelude::*;

pub use self::gpu::TrainJob;
pub use self::splat_views::SplatViews;

/// The format of [`ViewTargets::colors`].
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The format of [`ViewTargets::depths`]: f32 bits, as a float texture
/// would need filtering the kernels can't have.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

/// Where a [`TrainJob`]'s views come from: each is drawn into the job's
/// targets as an op needs it, recorded in the op's own commands, so that a
/// single view is on the GPU at a time, however many there are and however
/// large. `gw_gpu_bake::mesh::MeshViews` draws a bake's mesh, [`SplatViews`]
/// splats.
pub trait TrainViews {
    /// Records drawing view `index` (of the cameras the job was made with)
    /// into the top-left corner of `targets`, as large as its camera says.
    fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        index: usize,
        targets: &ViewTargets<'_>,
    );

    /// Whether [`TrainViews::draw`] writes buffers through `queue`. A write
    /// lands before the next submission's commands, all of them, so the
    /// job then submits what it has recorded before each draw: otherwise
    /// the views of one submission would all see the last one's writes.
    /// Views whose buffers are all written up front can say no, and the
    /// job submits many ops at once.
    fn uses_queue(&self) -> bool {
        false
    }
}

/// What [`TrainViews::draw`] draws into: each as large as the job's largest
/// view, usable as a render attachment and a copy's destination.
pub struct ViewTargets<'a> {
    /// [`COLOR_FORMAT`]: per pixel, display color (sRGB-encoded, as splat
    /// colors are) premultiplied by the view's coverage, and the coverage.
    pub colors: &'a wgpu::Texture,
    /// [`DEPTH_FORMAT`]: per pixel, how far along the camera's view
    /// direction the nearest surface is that the pixel's center sees, in
    /// the units of the camera's view space; infinite where it sees none.
    pub depths: &'a wgpu::Texture,
}

/// A view of the mesh as [`TrainViews`] draws it, kept on the CPU: what
/// tests train against and measure with.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshView {
    pub camera: ViewCamera,
    /// `camera.width × camera.height` pixels, rows top first, as
    /// [`ViewTargets::colors`] holds them.
    pub pixels: Vec<[u8; 4]>,
    /// Per pixel, as [`ViewTargets::depths`] holds them.
    pub depth: Vec<f32>,
}

/// How long to train.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrainSettings {
    /// Steps, one view each.
    pub steps: usize,
}

impl Default for TrainSettings {
    fn default() -> Self {
        Self { steps: 600 }
    }
}

/// What a [`TrainJob`] hands back.
#[derive(Clone, Debug)]
pub struct Trained {
    /// The splats left visible (those that trained fainter than the
    /// renderer draws are left out), with the SH degree they came with.
    pub cloud: SplatCloud,
    /// Each one's index in the cloud the job was made with.
    pub kept: Vec<u32>,
    pub report: TrainReport,
}

/// How close the splats came to the views, before and after.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrainReport {
    /// PSNR in dB over the views held out from training (all of them if
    /// too few to hold any out), on color premultiplied by coverage and on
    /// coverage, over the pixels the view or the splats cover.
    pub before: f64,
    pub after: f64,
    /// Views trained on, and held out.
    pub trained: usize,
    pub held_out: usize,
}

/// Coefficients per color channel up to degree 3.
const COEFFICIENTS: usize = 16;
/// The floats of one splat's parameters, as training keeps them.
const PARAMS: usize = 11 + 3 * COEFFICIENTS;
/// Where each parameter starts in a splat's [`PARAMS`] floats: the
/// position, log-scales, rotation (w, x, y, z, not necessarily of unit
/// length), pre-sigmoid opacity and SH coefficients (coefficient-major: the
/// red, green and blue of each in turn, DC first). `train.wgsl` has the same.
const POSITION: usize = 0;
const SCALE: usize = 3;
const ROTATION: usize = 6;
const OPACITY: usize = 10;
const SH: usize = 11;

/// Every how many views one is held out at least, to measure the result on
/// views it wasn't trained on.
const HOLD_OUT_EVERY: usize = 8;
/// The most views held out: each is measured before and after training,
/// and its measurement kept until the end, a few MB for a large view.
const MAX_HELD: usize = 32;

/// Adam's step sizes, per parameter (in a splat's [`PARAMS`] floats). The
/// position's is a multiple of each splat's size instead: a splat moves
/// about that far a step at most.
const POSITION_RATE: f32 = 0.01;
/// The position's rate at the end, as a share of [`POSITION_RATE`]
/// (falling exponentially, as in 3DGS).
const POSITION_RATE_END: f32 = 0.1;
const SCALE_RATE: f32 = 0.005;
const ROTATION_RATE: f32 = 0.001;
const OPACITY_RATE: f32 = 0.025;
const DC_RATE: f32 = 0.0025;
/// The higher SH degrees learn 20 × slower than the base color, as in 3DGS.
const REST_RATE: f32 = DC_RATE / 20.0;
const BETA1: f32 = 0.9;
const BETA2: f32 = 0.999;
const EPSILON: f32 = 1e-15;

/// Adam's step size per parameter (the position's is per splat: unused),
/// for splats with `rest` SH coefficients per channel besides the DC: the
/// ones beyond aren't trained, so they stay zero and the splats keep their
/// SH degree (a document's splats all have one, which training can't add
/// to).
fn rates(rest: usize) -> [f32; PARAMS] {
    let mut rates = [0.0; PARAMS];
    rates[SCALE..SCALE + 3].fill(SCALE_RATE);
    rates[ROTATION..ROTATION + 4].fill(ROTATION_RATE);
    rates[OPACITY] = OPACITY_RATE;
    rates[SH..SH + 3].fill(DC_RATE);
    let trained = rest.min(COEFFICIENTS - 1);
    rates[SH + 3..SH + 3 * (trained + 1)].fill(REST_RATE);
    rates
}

/// One step's Adam settings.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Adam {
    /// [`POSITION_RATE`] as it has fallen by this step.
    position_rate: f32,
    /// The bias corrections of the moments, `1 - βᵗ`.
    correct1: f32,
    correct2: f32,
}

impl Adam {
    /// Step `step` (from 0) of `steps`.
    fn new(step: usize, steps: usize) -> Self {
        let decay = POSITION_RATE_END.powf(step as f32 / steps.max(2) as f32);
        let t = step as i32 + 1;
        Self {
            position_rate: POSITION_RATE * decay,
            correct1: 1.0 - BETA1.powi(t),
            correct2: 1.0 - BETA2.powi(t),
        }
    }
}

/// Whether view `index` of `count` is held out of the training, to measure
/// the result on: one in eight, at most 32, spread evenly. With fewer than
/// eight, none is: all are trained on and measured.
pub fn held_out(index: usize, count: usize) -> bool {
    let every = HOLD_OUT_EVERY.max(count.div_ceil(MAX_HELD));
    count >= HOLD_OUT_EVERY && index % every == every / 2
}

/// Which of `count` views are trained on and which held out
/// ([`held_out`]); with too few to hold any out, all are both.
fn split_views(count: usize) -> (Vec<usize>, Vec<usize>) {
    if count < HOLD_OUT_EVERY {
        return ((0..count).collect(), (0..count).collect());
    }
    (0..count).partition(|&i| !held_out(i, count))
}

/// The training views in a shuffled order, reshuffled every round.
struct Order {
    views: Vec<usize>,
    next: usize,
    rng: u64,
}

impl Order {
    fn new(views: Vec<usize>) -> Self {
        Self {
            next: views.len(),
            views,
            rng: 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next(&mut self) -> usize {
        if self.next >= self.views.len() {
            // Fisher-Yates with xorshift: any fixed shuffle will do.
            for i in (1..self.views.len()).rev() {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                self.views.swap(i, (self.rng % (i as u64 + 1)) as usize);
            }
            self.next = 0;
        }
        self.next += 1;
        self.views[self.next - 1]
    }
}

/// Each splat's size, its largest scale: the position's step is a share of
/// it.
fn sizes(cloud: &SplatCloud) -> Vec<f32> {
    cloud
        .scales
        .iter()
        .map(|s| glam::Vec3::from_array(*s).exp().max_element())
        .collect()
}

/// `cloud` as [`PARAMS`] floats a splat. SH beyond what it has are zero.
fn to_params(cloud: &SplatCloud) -> Vec<f32> {
    let rest = cloud.sh_rest_count / 3;
    let mut params = vec![0.0f32; cloud.len() * PARAMS];
    params
        .par_chunks_mut(PARAMS)
        .enumerate()
        .for_each(|(i, p)| {
            p[POSITION..POSITION + 3].copy_from_slice(&cloud.positions[i]);
            p[SCALE..SCALE + 3].copy_from_slice(&cloud.scales[i]);
            p[ROTATION..ROTATION + 4].copy_from_slice(&cloud.rotations[i]);
            p[OPACITY] = cloud.opacities[i];
            p[SH..SH + 3].copy_from_slice(&cloud.sh_dc[i]);
            let own = &cloud.sh_rest[i * cloud.sh_rest_count..(i + 1) * cloud.sh_rest_count];
            for k in 1..COEFFICIENTS.min(rest + 1) {
                for c in 0..3 {
                    // The cloud's are channel-major.
                    p[SH + 3 * k + c] = own[c * rest + k - 1];
                }
            }
        });
    params
}

/// SH coefficients per channel besides the DC that `cloud`'s splats have,
/// as many as training keeps.
fn rest_of(cloud: &SplatCloud) -> usize {
    (cloud.sh_rest_count / 3).min(COEFFICIENTS - 1)
}

/// Splats made of [`PARAMS`] floats each, with `rest` SH coefficients per
/// channel besides the DC; those fainter than the renderer draws are left
/// out. Also each one's index in `params`.
fn to_cloud(params: &[f32], rest: usize) -> (SplatCloud, Vec<u32>) {
    let rest = rest.min(COEFFICIENTS - 1);
    let mut cloud = SplatCloud::with_capacity(params.len() / PARAMS, rest * 3);
    let mut kept = Vec::with_capacity(params.len() / PARAMS);
    let min_logit = gw_core::encoding::logit(1.0 / 255.0);
    for (i, p) in params.as_chunks::<PARAMS>().0.iter().enumerate() {
        if p[OPACITY].is_nan() || p[OPACITY] < min_logit {
            continue;
        }
        kept.push(i as u32);
        cloud
            .positions
            .push([p[POSITION], p[POSITION + 1], p[POSITION + 2]]);
        cloud.scales.push([p[SCALE], p[SCALE + 1], p[SCALE + 2]]);
        let q = Vec4::from_slice(&p[ROTATION..]).normalize_or(Vec4::X);
        cloud.rotations.push(q.to_array());
        cloud.opacities.push(p[OPACITY]);
        cloud.sh_dc.push([p[SH], p[SH + 1], p[SH + 2]]);
        for c in 0..3 {
            cloud.sh_rest.extend((1..=rest).map(|k| p[SH + 3 * k + c]));
        }
    }
    (cloud, kept)
}

/// PSNR in dB of a squared error summed over `n` values.
fn psnr(sum: f64, n: f64) -> f64 {
    if n == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (1.0 / (sum / n).max(1e-12)).log10()
}

/// Whether the trainer can use a camera: perspective, and no larger than a
/// texture can be on `device`.
fn usable(device: &wgpu::Device, camera: &ViewCamera) -> bool {
    let largest = device.limits().max_texture_dimension_2d;
    camera::Camera::new(camera).is_some() && camera.width <= largest && camera.height <= largest
}
