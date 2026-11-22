//! Fitting merged splats to what their groups cover.
//!
//! Each merged splat is first fitted to its own group alone
//! ([`fit_to_coverage`]), then all of them are refined together
//! ([`refine`]): merged splats that tile a surface overlap, and where they
//! do they composite (`1 − (1 − a)(1 − b)`), so splats fitted one by one
//! leave the surface thinner between their centers than in them. Refining
//! fits each splat to the original coverage *given its neighbours*, so a
//! splat can stretch or turn to fill a gap its neighbours leave. Only
//! neighbours of a similar color near its plane count: on 3D detail, a
//! splat stretching over others' gaps gets the coverage right but the
//! color wrong (a statue's reeds turned to bright smears).

use glam::{Mat3, Vec2, Vec3};

use super::{Blob, Own, SH_C0, Sym};
use gw_core::kdtree::{KdTree, Nearest};
use rayon::prelude::*;

use gw_core::parallel::for_each_chunk;
use gw_core::progress::{Cancelled, Span};
use gw_core::transform::{MIN_SCALE, decompose_covariance};

/// Samples per side of the grid a merged splat is fitted on.
const FIT_SAMPLES: usize = 13;
const SAMPLES: usize = FIT_SAMPLES * FIT_SAMPLES;
/// The grid reaches this many standard deviations of the moment-matched
/// splat out from its center.
const FIT_EXTENT: f32 = 5.0;
/// Merged splats are made at most this opaque, and wider instead.
const MAX_ALPHA: f32 = 0.99;
/// Kept splats around a merged one that its refinement takes into account.
const NEAR: usize = 24;
/// The width of the samples' weighting window (see [`window`]), in standard
/// deviations of the moment-matched splat.
const WINDOW_SIGMAS: f32 = 3.0;
/// Kept splats take part in refining a merged one only within this share
/// of its grid's half size from its plane, and with display colors at
/// most this far apart (RGB distance, 0..1): see [`Kept::stands_in`].
const PLANE_TOLERANCE: f32 = 0.1;
const COLOR_MATCH: f32 = 0.1;
/// Rounds of refinement: in each, every merged splat is refitted once.
const ROUNDS: usize = 2;
/// Levenberg–Marquardt steps per splat and round.
const STEPS: usize = 6;
/// Merged splats per task in a refinement pass.
const PASS_CHUNK: usize = 64;
/// Standard deviations of a refined splat that stay on its grid.
const REACH: f32 = 2.5;
/// How strongly a splat is held where it was, per parameter (see [`solve`]).
const PRIOR: f32 = 0.05;

/// A splat as a Gaussian: its center, covariance and peak opacity.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Gaussian {
    pub mean: Vec3,
    pub cov: Sym,
    pub alpha: f32,
}

/// A merged splat's plane (through its two widest axes) and the grid of
/// samples it's fitted on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    center: Vec3,
    e1: Vec3,
    e2: Vec3,
    normal: Vec3,
    thickness: f32,
    half: Vec2,
    step: Vec2,
}

impl Frame {
    /// The frame of `merged`, the moment-matched blob of a group.
    pub fn of(merged: &Blob) -> Self {
        let (rotation, s) = decompose_covariance(merged.cov.to_mat3());
        let m = Mat3::from_quat(rotation);
        let mut axes = [(s.x, m.x_axis), (s.y, m.y_axis), (s.z, m.z_axis)];
        axes.sort_by(|a, b| b.0.total_cmp(&a.0));
        let [(s1, e1), (s2, e2), (thickness, normal)] = axes;
        let half = Vec2::new(s1, s2).max(Vec2::splat(MIN_SCALE)) * FIT_EXTENT;
        Self {
            center: merged.mean,
            e1,
            e2,
            normal,
            thickness,
            half,
            step: half * (2.0 / (FIT_SAMPLES - 1) as f32),
        }
    }

    /// Sample `k`'s position in the plane, relative to the center.
    fn sample(&self, k: usize) -> Vec2 {
        Vec2::new((k % FIT_SAMPLES) as f32, (k / FIT_SAMPLES) as f32) * self.step - self.half
    }

    /// The variance splats are widened by when sampled: half a sample, like
    /// a pixel filter, so small ones still fall on the grid.
    fn widen(&self) -> Vec2 {
        self.step * self.step * 0.25
    }

    /// A Gaussian's footprint seen face on: its center and covariance
    /// (xx, xy, yy) in the plane.
    fn project(&self, mean: Vec3, cov: Sym) -> (Vec2, [f32; 3]) {
        let d = mean - self.center;
        let cov = cov.to_mat3();
        let (e1, e2) = (self.e1, self.e2);
        (
            Vec2::new(d.dot(e1), d.dot(e2)),
            [e1.dot(cov * e1), e1.dot(cov * e2), e2.dot(cov * e2)],
        )
    }

    /// The Gaussian with footprint center `offset` and covariance `c` in
    /// the plane, and the frame's thickness across it.
    fn gaussian(&self, offset: Vec2, c: [f32; 3], alpha: f32) -> Gaussian {
        let basis = Mat3::from_cols(self.e1, self.e2, self.normal);
        let local = Mat3::from_cols(
            Vec3::new(c[0], c[1], 0.0),
            Vec3::new(c[1], c[2], 0.0),
            Vec3::new(0.0, 0.0, self.thickness * self.thickness),
        );
        Gaussian {
            mean: self.center + self.e1 * offset.x + self.e2 * offset.y,
            cov: Sym::from_mat3(basis * local * basis.transpose()),
            alpha,
        }
    }

    /// Multiplies `clear` (the share of light let through at each sample)
    /// by what a Gaussian lets through, widened by [`Self::widen`] and
    /// dimmed to keep its total.
    fn cover(&self, clear: &mut [f32; SAMPLES], mean: Vec3, cov: Sym, alpha: f32) {
        let (center, [a11, a12, a22]) = self.project(mean, cov);
        let c = center + self.half;
        let widen = self.widen();
        let (b11, b22) = (a11 + widen.x, a22 + widen.y);
        let det = b11 * b22 - a12 * a12;
        let alpha = alpha * ((a11 * a22 - a12 * a12).max(0.0) / det).sqrt();
        let (i11, i12, i22) = (b22 / det, -a12 / det, b11 / det);
        // Samples within 4 σ (where it blocks more than e^-8).
        let reach = Vec2::new(b11, b22).sqrt() * 4.0;
        let lo = ((c - reach) / self.step).ceil().max(Vec2::ZERO);
        let hi = ((c + reach) / self.step)
            .floor()
            .min(Vec2::splat((FIT_SAMPLES - 1) as f32));
        if lo.x > hi.x || lo.y > hi.y {
            return;
        }
        for v in lo.y as usize..=hi.y as usize {
            for u in lo.x as usize..=hi.x as usize {
                let p = Vec2::new(u as f32, v as f32) * self.step - c;
                let q = i11 * p.x * p.x + 2.0 * i12 * p.x * p.y + i22 * p.y * p.y;
                clear[v * FIT_SAMPLES + u] *= 1.0 - alpha * (-0.5 * q).exp();
            }
        }
    }
}

/// Fits a splat to what the `group` of splats covers, seen face on in
/// `frame`, the plane of `merged` (their moment-matched blob).
///
/// Moment matching alone gives splats tiling a surface too small a
/// footprint: a Gaussian is peaked where the patch they cover is flat, so
/// at the same spread only its middle is opaque, and gaps open between
/// merged splats. Instead, the members' footprints are composited
/// (`1 − ∏(1 − αᵢ Gᵢ)`, so stacked layers don't count twice) on the grid,
/// and the splat takes that coverage's total and spread, made wider where
/// it would need to be more than opaque.
pub(super) fn fit_to_coverage(
    frame: &Frame,
    merged: &Blob,
    group: &[u32],
    originals: &[Blob],
    own: &[Own],
) -> Gaussian {
    let mut clear = [1.0f32; SAMPLES];
    for &k in group {
        let b = &originals[k as usize];
        frame.cover(&mut clear, b.mean, b.cov, own[k as usize].alpha);
    }

    // Total, center and spread of the coverage.
    let (mut total, mut sum, mut sum_sq) = (0.0f32, Vec2::ZERO, [0.0f32; 3]);
    for (k, t) in clear.iter().enumerate() {
        let f = 1.0 - t;
        let p = frame.sample(k);
        total += f;
        sum += p * f;
        sum_sq[0] += p.x * p.x * f;
        sum_sq[1] += p.x * p.y * f;
        sum_sq[2] += p.y * p.y * f;
    }
    let area = total * frame.step.x * frame.step.y;
    let fallback = || {
        // Nothing to see from this side: keep the moment-matched shape.
        let (_, s) = decompose_covariance(merged.cov.to_mat3());
        let mut s = s.to_array();
        s.sort_by(|a, b| b.total_cmp(a));
        let footprint = std::f32::consts::TAU * s[0] * s[1];
        Gaussian {
            mean: merged.mean,
            cov: merged.cov,
            alpha: (area / footprint.max(1e-30)).clamp(1e-4, MAX_ALPHA),
        }
    };
    if total <= 1e-6 {
        return fallback();
    }
    let mean = sum / total;
    let mut c = [
        sum_sq[0] / total - mean.x * mean.x,
        sum_sq[1] / total - mean.x * mean.y,
        sum_sq[2] / total - mean.y * mean.y,
    ];
    let det = c[0] * c[2] - c[1] * c[1];
    if det <= 0.0 {
        return fallback();
    }
    // A Gaussian with peak α and covariance C covers 2π √det C · α.
    let mut alpha = area / (std::f32::consts::TAU * det.sqrt());
    if alpha > MAX_ALPHA {
        // Widen until it covers as much at the most opacity allowed.
        let grow = alpha / MAX_ALPHA;
        c = c.map(|x| x * grow);
        alpha = MAX_ALPHA;
    }
    frame.gaussian(mean, c, alpha.max(1e-4))
}

/// The splats kept after merging, as [`refine`] sees them: the merged
/// ones (being refined) and the ones kept as they were (fixed).
pub(super) struct Kept<'a> {
    pub frames: &'a [Frame],
    /// Per merged splat, its group's members: `members[offsets[s]..offsets[s + 1]]`.
    pub members: &'a [u32],
    pub offsets: &'a [u32],
    /// Splats in no group (source indices).
    pub lone: &'a [u32],
    pub originals: &'a [Blob],
    pub own: &'a [Own],
    /// Per merged splat, its SH DC color.
    pub colors: &'a [Vec3],
}

impl Kept<'_> {
    /// The splats kept splat `u` stands for: a merged splat's group, or a
    /// lone splat itself (`u` past the merged ones).
    fn members(&self, u: usize) -> &[u32] {
        let merged = self.frames.len();
        if u < merged {
            &self.members[self.offsets[u] as usize..self.offsets[u + 1] as usize]
        } else {
            std::slice::from_ref(&self.lone[u - merged])
        }
    }

    /// Kept splat `u` as it is now.
    fn gaussian(&self, fitted: &[Gaussian], u: usize) -> Gaussian {
        match fitted.get(u) {
            Some(&g) => g,
            None => {
                let k = self.lone[u - fitted.len()] as usize;
                let b = &self.originals[k];
                Gaussian {
                    mean: b.mean,
                    cov: b.cov,
                    alpha: self.own[k].alpha,
                }
            }
        }
    }

    fn layer(&self, u: usize) -> u16 {
        self.originals[self.members(u)[0] as usize].layer
    }

    fn color(&self, u: usize) -> Vec3 {
        match self.colors.get(u) {
            Some(&c) => c,
            None => self.originals[self.lone[u - self.colors.len()] as usize].dc,
        }
    }

    /// Whether kept splat `u` takes part in refining merged splat `s`:
    /// the same layer, a similar color and near its plane. Others (a
    /// different color, or nearer the viewer on a curved surface) are left
    /// out of both the target and the model: `s` mustn't stretch to cover
    /// for them, it would only have the coverage right, not the color.
    fn stands_in(&self, fitted: &[Gaussian], s: usize, u: usize) -> bool {
        let frame = &self.frames[s];
        let off_plane = (self.gaussian(fitted, u).mean - frame.center)
            .dot(frame.normal)
            .abs();
        let color = ((self.color(s) - self.color(u)) * SH_C0).length();
        self.layer(u) == self.layer(s)
            && off_plane <= PLANE_TOLERANCE * frame.half.min_element()
            && color <= COLOR_MATCH
    }
}

/// Merged splat `s`'s neighbourhood: the kept splats near it that stand in
/// for it (`u32::MAX` where there are fewer), and what the original splats
/// of it and all of them let through at its samples (0..=255).
#[derive(Clone)]
struct Neighbourhood {
    near: [u32; NEAR],
    target: [u8; SAMPLES],
}

impl Default for Neighbourhood {
    fn default() -> Self {
        Self {
            near: [u32::MAX; NEAR],
            target: [255; SAMPLES],
        }
    }
}

/// Refines the merged splats (`fitted`, one per frame) together, so that
/// with their neighbours they cover what the original splats did.
///
/// For each merged splat, the original splats of it and its neighbours are
/// composited on its grid (the target), and so are the neighbours as they
/// are now (merged or kept); then the splat's offset, in-plane covariance
/// and opacity are solved for (Levenberg–Marquardt, a few steps) to make
/// the composite match the target. Only neighbours that could stand in for
/// the splat count ([`Kept::stands_in`]). Neighbours take turns ([`ROUNDS`]
/// rounds of passes over color classes of the neighbour graph).
pub(super) fn refine(
    kept: &Kept,
    fitted: &mut [Gaussian],
    progress: Span,
) -> Result<(), Cancelled> {
    let merged = fitted.len();
    let total = merged + kept.lone.len();
    if merged == 0 {
        return Ok(());
    }
    let points = (0..total)
        .map(|u| (kept.gaussian(fitted, u).mean, u as u32))
        .collect();
    let tree = KdTree::new(points);
    let mut hoods = vec![Neighbourhood::default(); merged];
    let setup = progress.span(0.0, 0.3);
    for_each_chunk(&mut hoods, setup, |first, out| {
        for (k, hood) in out.iter_mut().enumerate() {
            let s = first + k;
            let frame = &kept.frames[s];
            let mut nearest = Nearest::<NEAR>::default();
            tree.nearest(fitted[s].mean, s as u32, &mut nearest);
            let near = nearest
                .ids()
                .filter(|&u| kept.stands_in(fitted, s, u as usize));
            for (slot, u) in hood.near.iter_mut().zip(near) {
                *slot = u;
            }
            let mut clear = [1.0f32; SAMPLES];
            let units = std::iter::once(s as u32).chain(hood.near.iter().copied());
            for u in units.take_while(|&u| u != u32::MAX) {
                for &i in kept.members(u as usize) {
                    let b = &kept.originals[i as usize];
                    frame.cover(&mut clear, b.mean, b.cov, kept.own[i as usize].alpha);
                }
            }
            hood.target = clear.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    })?;

    // Neighbours never move in the same pass: if they did, all of them
    // would grow into the same gap at once, then all shrink back the next
    // round. Greedy coloring of the (symmetric) neighbour graph gives the
    // passes; each pass refines one color's splats in parallel.
    let classes = color_classes(&hoods);
    let passes = (ROUNDS * classes.len()).max(1) as f32;
    for round in 0..ROUNDS {
        for (c, class) in classes.iter().enumerate() {
            let at = (round * classes.len() + c) as f32;
            progress.set(0.3 + 0.7 * at / passes)?;
            let mut moved = vec![Gaussian::default(); class.len()];
            let now = &fitted[..];
            // Small chunks: a class is only a share of the splats, too few
            // for `for_each_chunk`'s chunks to spread over the threads.
            let mut chunks: Vec<(usize, &mut [Gaussian])> = moved
                .chunks_mut(PASS_CHUNK)
                .enumerate()
                .map(|(k, c)| (k * PASS_CHUNK, c))
                .collect();
            chunks.par_iter_mut().try_for_each(|(first, out)| {
                for (k, g) in out.iter_mut().enumerate() {
                    let s = class[*first + k] as usize;
                    *g = refine_one(kept, now, s, &hoods[s]);
                }
                progress.check()
            })?;
            for (&s, g) in class.iter().zip(moved) {
                fitted[s as usize] = g;
            }
        }
    }
    Ok(())
}

/// Merged splat `s` refined with its neighbours as they are in `now`.
fn refine_one(kept: &Kept, now: &[Gaussian], s: usize, hood: &Neighbourhood) -> Gaussian {
    let frame = &kept.frames[s];
    let mut rest = [1.0f32; SAMPLES];
    for &u in hood.near.iter().take_while(|&&u| u != u32::MAX) {
        let n = kept.gaussian(now, u as usize);
        frame.cover(&mut rest, n.mean, n.cov, n.alpha);
    }
    let target = hood.target.map(|t| f32::from(t) / 255.0);
    let g = &now[s];
    let (offset, c) = frame.project(g.mean, g.cov);
    let (o, c, alpha) = solve(frame, &target, &rest, Params::new(offset, c, g.alpha)).footprint();
    frame.gaussian(o, c, alpha)
}

/// The merged splats grouped so that no two in a group are neighbours
/// (either way round), by greedy coloring.
fn color_classes(hoods: &[Neighbourhood]) -> Vec<Vec<u32>> {
    let merged = hoods.len();
    // Edges both ways between merged splats, as adjacency lists (CSR).
    let mut degree = vec![0u32; merged + 1];
    let edges = || {
        hoods.iter().enumerate().flat_map(|(s, h)| {
            h.near
                .iter()
                .take_while(|&&u| u != u32::MAX)
                .filter(|&&u| (u as usize) < merged)
                .map(move |&u| (s as u32, u))
        })
    };
    for (a, b) in edges() {
        degree[a as usize + 1] += 1;
        degree[b as usize + 1] += 1;
    }
    for k in 1..=merged {
        degree[k] += degree[k - 1];
    }
    let mut fill = degree.clone();
    let mut adjacent = vec![0u32; degree[merged] as usize];
    for (a, b) in edges() {
        adjacent[fill[a as usize] as usize] = b;
        fill[a as usize] += 1;
        adjacent[fill[b as usize] as usize] = a;
        fill[b as usize] += 1;
    }
    let mut color = vec![u32::MAX; merged];
    let mut classes: Vec<Vec<u32>> = Vec::new();
    let mut taken = Vec::new();
    for s in 0..merged {
        taken.clear();
        taken.resize(classes.len() + 1, false);
        for &u in &adjacent[degree[s] as usize..degree[s + 1] as usize] {
            if let Some(t) = taken.get_mut(color[u as usize] as usize) {
                *t = true;
            }
        }
        let c = taken.iter().position(|&t| !t).unwrap();
        if c == classes.len() {
            classes.push(Vec::new());
        }
        classes[c].push(s as u32);
        color[s] = c as u32;
    }
    classes
}

/// A footprint as the solver varies it: offset, log standard deviations
/// along its axes, the first axis' angle, and the opacity as
/// `MAX_ALPHA · sigmoid(t)`.
#[derive(Clone, Copy, Debug)]
struct Params([f32; 6]);

impl Params {
    fn new(offset: Vec2, c: [f32; 3], alpha: f32) -> Self {
        let [a, b, d] = c;
        let mid = 0.5 * (a + d);
        let r = (0.25 * (a - d) * (a - d) + b * b).sqrt();
        let floor = MIN_SCALE * MIN_SCALE;
        let (l1, l2) = ((mid + r).max(floor), (mid - r).max(floor));
        let phi = 0.5 * (2.0 * b).atan2(a - d);
        let x = (alpha / MAX_ALPHA).clamp(1e-4, 1.0 - 1e-4);
        Self([
            offset.x,
            offset.y,
            0.5 * l1.ln(),
            0.5 * l2.ln(),
            phi,
            (x / (1.0 - x)).ln(),
        ])
    }

    fn alpha(&self) -> f32 {
        MAX_ALPHA / (1.0 + (-self.0[5]).exp())
    }

    /// Offset, covariance (xx, xy, yy) and opacity.
    fn footprint(&self) -> (Vec2, [f32; 3], f32) {
        let [ox, oy, l1, l2, phi, _] = self.0;
        let (v1, v2) = ((2.0 * l1).exp(), (2.0 * l2).exp());
        let (sin, cos) = phi.sin_cos();
        let c = [
            v1 * cos * cos + v2 * sin * sin,
            (v1 - v2) * cos * sin,
            v1 * sin * sin + v2 * cos * cos,
        ];
        (Vec2::new(ox, oy), c, self.alpha())
    }

    /// Kept within reason: on the grid, no smaller than [`MIN_SCALE`] or
    /// much larger than the grid.
    ///
    /// The fit only sees the grid, so a splat reaching past it could cover
    /// anything there unchecked (it spilled over the edges of surfaces):
    /// [`REACH`] standard deviations from its center stay on the grid.
    fn clamped(mut self, frame: &Frame) -> Self {
        let p = &mut self.0;
        let limit = frame.half * 0.5;
        p[0] = p[0].clamp(-limit.x, limit.x);
        p[1] = p[1].clamp(-limit.y, limit.y);
        p[5] = p[5].clamp(-12.0, 12.0);
        // No thinner than half a sample: the grid can't tell.
        let thin = (0.5 * frame.step.min_element()).max(MIN_SCALE).ln();
        p[2] = p[2].max(thin);
        p[3] = p[3].max(thin);
        // Shrink the covariance where its spread along a grid axis is too
        // wide for the room left on that side.
        let (offset, c, _) = self.footprint();
        let room = (frame.half - offset.abs()) / REACH;
        let shrink = (room * room / Vec2::new(c[0], c[2])).min_element().min(1.0);
        let p = &mut self.0;
        let l = 0.5 * shrink.ln();
        p[2] += l;
        p[3] += l;
        self
    }
}

/// Per sample, the square root of its weight in a fit: samples far out on
/// the grid count less, since kept splats near them but not among the
/// [`NEAR`] considered are missing from both the target and the model.
fn window() -> &'static [f32; SAMPLES] {
    static WINDOW: std::sync::OnceLock<[f32; SAMPLES]> = std::sync::OnceLock::new();
    WINDOW.get_or_init(|| {
        let w = WINDOW_SIGMAS;
        let unit = 2.0 / (FIT_SAMPLES - 1) as f32;
        std::array::from_fn(|k| {
            // In units of the moment-matched splat's standard deviations.
            let p = (Vec2::new((k % FIT_SAMPLES) as f32, (k / FIT_SAMPLES) as f32) * unit
                - Vec2::ONE)
                * FIT_EXTENT;
            (-0.25 * p.length_squared() / (w * w)).exp()
        })
    })
}

/// Symmetric 2 × 2 matrices as (xx, xy, yy).
fn trace_product(m: [f32; 3], d: [f32; 3]) -> f32 {
    m[0] * d[0] + 2.0 * m[1] * d[1] + m[2] * d[2]
}

fn quadratic(d: [f32; 3], z: Vec2) -> f32 {
    d[0] * z.x * z.x + 2.0 * d[1] * z.x * z.y + d[2] * z.y * z.y
}

fn inverse(m: [f32; 3]) -> [f32; 3] {
    let det = m[0] * m[2] - m[1] * m[1];
    [m[2] / det, -m[1] / det, m[0] / det]
}

/// The squared error between what the footprint `p` lets through with the
/// neighbours (`rest`) and the `target`, with its gradient `Jᵀr` and the
/// Gauss–Newton matrix `JᵀJ`.
#[expect(
    clippy::needless_range_loop,
    reason = "indices read better in matrix code"
)]
fn evaluate(
    frame: &Frame,
    target: &[f32; SAMPLES],
    rest: &[f32; SAMPLES],
    p: &Params,
) -> (f64, [[f64; 6]; 6], [f64; 6]) {
    let [ox, oy, l1, l2, phi, _] = p.0;
    let (v1, v2) = ((2.0 * l1).exp(), (2.0 * l2).exp());
    let (sin, cos) = phi.sin_cos();
    let (u, v) = (Vec2::new(cos, sin), Vec2::new(-sin, cos));
    let outer = |a: Vec2, b: Vec2| [a.x * b.x, 0.5 * (a.x * b.y + a.y * b.x), a.y * b.y];
    let (uu, vv, uv) = (outer(u, u), outer(v, v), outer(u, v));
    let cov = [
        v1 * uu[0] + v2 * vv[0],
        v1 * uu[1] + v2 * vv[1],
        v1 * uu[2] + v2 * vv[2],
    ];
    let widen = frame.widen();
    let filtered = [cov[0] + widen.x, cov[1], cov[2] + widen.y];
    let (inv, inv_f) = (inverse(cov), inverse(filtered));
    let det = v1 * v2;
    let det_f = filtered[0] * filtered[2] - filtered[1] * filtered[1];
    let alpha = p.alpha();
    let peak = alpha * (det / det_f).sqrt();
    // The covariance's derivatives along the log scales and the angle.
    let d = [
        uu.map(|x| 2.0 * v1 * x),
        vv.map(|x| 2.0 * v2 * x),
        uv.map(|x| 2.0 * (v1 - v2) * x),
    ];
    // How the peak (through the filter's dimming) changes with them.
    let dim = d.map(|d| 0.5 * (trace_product(inv, d) - trace_product(inv_f, d)));
    let dt = 1.0 - alpha / MAX_ALPHA;

    let window = window();
    let (mut err, mut jtj, mut jtr) = (0.0f64, [[0.0f64; 6]; 6], [0.0f64; 6]);
    for k in 0..SAMPLES {
        let delta = frame.sample(k) - Vec2::new(ox, oy);
        let z = Vec2::new(
            inv_f[0] * delta.x + inv_f[1] * delta.y,
            inv_f[1] * delta.x + inv_f[2] * delta.y,
        );
        let g = peak * (-0.5 * delta.dot(z)).exp();
        let w = window[k];
        let r = w * ((1.0 - g) * rest[k] - target[k]);
        err += f64::from(r * r);
        if g < 1e-7 {
            continue;
        }
        // d(clear)/dθ = −rest · dg/dθ.
        let s = -w * rest[k] * g;
        let j = [
            s * z.x,
            s * z.y,
            s * (dim[0] + 0.5 * quadratic(d[0], z)),
            s * (dim[1] + 0.5 * quadratic(d[1], z)),
            s * (dim[2] + 0.5 * quadratic(d[2], z)),
            s * dt,
        ]
        .map(f64::from);
        for a in 0..6 {
            jtr[a] += j[a] * f64::from(r);
            for b in a..6 {
                jtj[a][b] += j[a] * j[b];
            }
        }
    }
    for a in 0..6 {
        for b in 0..a {
            jtj[a][b] = jtj[b][a];
        }
    }
    (err, jtj, jtr)
}

/// The footprint (from `start`) that, with the neighbours letting `rest`
/// through, best matches `target`.
///
/// Where the neighbours already cover the grid, the splat hardly changes
/// what's seen, and the fit alone would let it drift anywhere (shrink to
/// nothing, then leave a hole the next round). A weak pull back to `start`
/// ([`PRIOR`] per parameter) keeps it where the data doesn't decide.
#[expect(
    clippy::needless_range_loop,
    reason = "indices read better in matrix code"
)]
fn solve(frame: &Frame, target: &[f32; SAMPLES], rest: &[f32; SAMPLES], start: Params) -> Params {
    let start = start.clamped(frame);
    // Offsets count in units of the grid's half size.
    let weight = [
        PRIOR / frame.half.x,
        PRIOR / frame.half.y,
        PRIOR,
        PRIOR,
        PRIOR,
        PRIOR,
    ]
    .map(|w| f64::from(w * w));
    let evaluate = |p: &Params| {
        let (mut err, mut jtj, mut jtr) = evaluate(frame, target, rest, p);
        for k in 0..6 {
            let d = f64::from(p.0[k] - start.0[k]);
            err += weight[k] * d * d;
            jtj[k][k] += weight[k];
            jtr[k] += weight[k] * d;
        }
        (err, jtj, jtr)
    };
    let mut p = start;
    let (mut err, mut jtj, mut jtr) = evaluate(&p);
    let mut lambda = 1e-3;
    for _ in 0..STEPS {
        let mut a = jtj;
        for k in 0..6 {
            a[k][k] += lambda * a[k][k] + 1e-12;
        }
        let Some(step) = solve6(a, jtr.map(|x| -x)) else {
            break;
        };
        let mut trial = p;
        for k in 0..6 {
            trial.0[k] += step[k] as f32;
        }
        let trial = trial.clamped(frame);
        let (e, j, r) = evaluate(&trial);
        if e < err {
            (p, err, jtj, jtr) = (trial, e, j, r);
            lambda = (lambda / 3.0).max(1e-7);
        } else {
            lambda *= 4.0;
        }
    }
    p
}

/// Solves `a x = b` by Gaussian elimination with partial pivoting; `None`
/// if `a` is singular.
#[expect(
    clippy::needless_range_loop,
    reason = "indices read better in matrix code"
)]
fn solve6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> Option<[f64; 6]> {
    for col in 0..6 {
        let pivot = (col..6).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..6 {
            let f = a[row][col] / a[col][col];
            for k in col..6 {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = [0.0; 6];
    for row in (0..6).rev() {
        let sum: f64 = (row + 1..6).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - sum) / a[row][row];
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            center: Vec3::ZERO,
            e1: Vec3::X,
            e2: Vec3::Z,
            normal: Vec3::Y,
            thickness: 0.01,
            half: Vec2::splat(1.0),
            step: Vec2::splat(2.0 / (FIT_SAMPLES - 1) as f32),
        }
    }

    #[test]
    fn params_round_trip() {
        let c = [0.09, 0.02, 0.04];
        let p = Params::new(Vec2::new(0.1, -0.2), c, 0.7);
        let (o, c2, a) = p.footprint();
        assert!(o.abs_diff_eq(Vec2::new(0.1, -0.2), 1e-6));
        for k in 0..3 {
            assert!((c[k] - c2[k]).abs() < 1e-6, "{c2:?}");
        }
        assert!((a - 0.7).abs() < 1e-5);
    }

    #[test]
    fn gradient_matches_finite_differences() {
        let frame = frame();
        let truth = Params::new(Vec2::new(0.1, 0.0), [0.12, 0.03, 0.06], 0.8);
        let mut target = [1.0f32; SAMPLES];
        let g = {
            let (o, c, a) = truth.footprint();
            frame.gaussian(o, c, a)
        };
        frame.cover(&mut target, g.mean, g.cov, g.alpha);
        let rest: [f32; SAMPLES] = std::array::from_fn(|k| 0.6 + 0.4 * (k % 7) as f32 / 7.0);
        let p = Params::new(Vec2::new(-0.05, 0.1), [0.08, -0.01, 0.1], 0.5);
        let (_, _, jtr) = evaluate(&frame, &target, &rest, &p);
        for (k, jtr_k) in jtr.into_iter().enumerate() {
            let h = 1e-3;
            let (mut a, mut b) = (p, p);
            a.0[k] += h;
            b.0[k] -= h;
            let numeric = (evaluate(&frame, &target, &rest, &a).0
                - evaluate(&frame, &target, &rest, &b).0)
                / (2.0 * f64::from(h));
            // err = Σ r², so its gradient is 2 Jᵀr.
            let analytic = 2.0 * jtr_k;
            assert!(
                (numeric - analytic).abs() < 1e-2 * analytic.abs().max(1e-2),
                "{k}: {numeric} vs {analytic}"
            );
        }
    }

    #[test]
    fn the_solver_finds_a_footprint() {
        let frame = frame();
        let truth = Params::new(Vec2::new(0.1, -0.1), [0.12, 0.03, 0.06], 0.8);
        let (o, c, a) = truth.footprint();
        let g = frame.gaussian(o, c, a);
        let mut target = [1.0f32; SAMPLES];
        frame.cover(&mut target, g.mean, g.cov, g.alpha);
        let rest = [1.0f32; SAMPLES];
        let mut p = Params::new(Vec2::ZERO, [0.05, 0.0, 0.05], 0.5);
        for _ in 0..5 {
            p = solve(&frame, &target, &rest, p);
        }
        let (o2, c2, a2) = p.footprint();
        assert!(o2.abs_diff_eq(o, 1e-3), "{o2}");
        for k in 0..3 {
            assert!((c[k] - c2[k]).abs() < 2e-3, "{c2:?}");
        }
        assert!((a - a2).abs() < 1e-2, "{a2}");
    }
}
