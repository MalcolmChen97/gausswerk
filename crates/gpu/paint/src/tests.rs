//! GPU tests of the paint previews: what they draw, and what they read back
//! for the stroke's edit.

use std::collections::HashMap;

use glam::{IVec3, Mat4, Vec2, Vec3};
use gw_core::encoding::{logit, rgb_to_sh_dc, sigmoid};
use gw_core::paint::{Paint, PaintPreview};
use gw_core::{DepthLimit, SelectionShape, SplatCloud, SplatState};
use gw_gpu::testing::{device, read_u32s};
use gw_render::{Falloff, FrameParams, GpuSplats, LayerParams, SelectionRequest, SplatRenderer};

use crate::{FinishedStroke, PaintPreviews, recolor};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Splats on the GPU, and what draws them with a stroke's preview.
struct Painted {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: SplatRenderer,
    previews: PaintPreviews,
    splats: GpuSplats,
}

impl Painted {
    /// `None` without a GPU.
    fn new(cloud: &SplatCloud) -> Option<Self> {
        Self::with_sh_parts(cloud, u64::MAX)
    }

    /// With the splats' SH in buffers of at most `bytes`.
    fn with_sh_parts(cloud: &SplatCloud, bytes: u64) -> Option<Self> {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return None;
        };
        let mut renderer = SplatRenderer::new(&device, FORMAT);
        renderer.limit_sh_parts(bytes);
        let mut splats = renderer.upload(&device, &queue, cloud).unwrap();
        let n = cloud.len();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        Some(Self {
            previews: PaintPreviews::new(&device, &renderer),
            device,
            queue,
            renderer,
            splats,
        })
    }

    /// Records a frame of the stroke `paint` previews, taking `step` of it.
    fn prepare(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        paint: PaintPreview,
        step: Option<SelectionRequest>,
    ) {
        let still = FrameParams::still(vec![LayerParams::default()], 3, false, false);
        let frame = FrameParams {
            proj: camera.proj,
            viewport_px: camera.viewport.map(|v| v as f32),
            selection: step,
            recolor: Some(recolor(&paint)),
            ..still
        };
        self.renderer.prepare_previewed(
            &self.device,
            &self.queue,
            encoder,
            &mut self.splats,
            &frame,
            &mut self.previews.of(Some(paint)),
        );
    }

    /// The frame [`Self::prepare`] records, as RGBA pixels row by row. The
    /// viewport must be 64 pixels wide (a texture copy's rows are whole
    /// multiples of 256 bytes).
    fn draw(
        &mut self,
        camera: &Camera,
        paint: PaintPreview,
        step: Option<SelectionRequest>,
    ) -> Vec<[u8; 4]> {
        let [width, height] = camera.viewport;
        assert_eq!(width, 64);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.prepare(&mut encoder, camera, paint, step);
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer.paint(&mut pass, &self.splats, None);
        }
        let pixels = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(width * height * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &pixels,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        self.queue.submit([encoder.finish()]);
        let len = (width * height) as usize;
        let words = read_u32s(&self.device, &self.queue, &pixels, len);
        words.into_iter().map(u32::to_le_bytes).collect()
    }

    /// Sends `step`, the whole of a stroke, and waits for what it read back.
    fn finish(
        &mut self,
        camera: &Camera,
        paint: PaintPreview,
        step: SelectionRequest,
    ) -> FinishedStroke {
        // The second frame starts the readbacks.
        for step in [Some(step), None] {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.prepare(&mut encoder, camera, paint, step);
            self.queue.submit([encoder.finish()]);
        }
        loop {
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let (previews, splats) = (&mut self.previews, &mut self.splats);
            if let Some(done) = previews.poll_finished_stroke(&self.device, splats) {
                return done;
            }
        }
    }
}

/// Looks down -Z from the origin.
struct Camera {
    proj: Mat4,
    viewport: [u32; 2],
}

impl Camera {
    fn new(fov_y: f32, viewport: [u32; 2]) -> Self {
        Self {
            proj: glam::camera::rh::proj::directx::perspective(fov_y, 1.0, 0.1, 100.0),
            viewport,
        }
    }
}

/// A stroke's step from `a` to `b`, its first if `begin`, weighing hits fully
/// up to `span` of its radius.
fn step(a: [f32; 2], b: [f32; 2], radius: f32, span: f32, begin: bool) -> SelectionRequest {
    SelectionRequest {
        shape: SelectionShape::Capsule { a, b, radius },
        whole_gaussian: false,
        depth: DepthLimit::Off,
        begin,
        finish: false,
        live: false,
        layer: None,
        falloff: Some(Falloff {
            hardness: 1.0,
            span,
        }),
    }
}

/// A brush at full strength, whose falloff ends at `span` of its radius.
fn brush(span: f32) -> PaintPreview {
    PaintPreview {
        hardness: Some(1.0),
        falloff_span: span,
        ..PaintPreview::new(Paint {
            strength: 1.0,
            ..Default::default()
        })
    }
}

/// A wall of red splats left of x = 0 and blue ones right of it, 10 away, a
/// splat every 0.25.
fn wall() -> SplatCloud {
    let n = 24;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for k in 0..n * n {
        let at = |v: usize| (v as f32 - (n - 1) as f32 / 2.0) * 0.25;
        let (x, y) = (at(k % n), at(k / n));
        cloud.positions.push([x, y, -10.0]);
        cloud.scales.push([0.15f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(0.99));
        let red = if x < 0.0 { 1.0 } else { 0.0 };
        cloud
            .sh_dc
            .push(rgb_to_sh_dc(Vec3::new(red, 0.0, 1.0 - red)));
    }
    cloud
}

/// Side of the viewport the wall is drawn in, and how much of the wall a
/// pixel of it covers.
const SIZE: f32 = 64.0;

fn wall_pixel() -> f32 {
    2.0 * 10.0 * 0.5f32.tan() / SIZE
}

/// The color in the middle row at `column`.
fn at(image: &[[u8; 4]], column: f32) -> [u8; 3] {
    let [r, g, b, _] = image[(SIZE / 2.0 * SIZE) as usize + column as usize];
    [r, g, b]
}

#[test]
fn a_blend_preview_mixes_toward_the_colors_around() {
    let Some(mut painted) = Painted::new(&wall()) else {
        return;
    };
    let camera = Camera::new(1.0, [SIZE as u32; 2]);
    // A stroke down the seam, blending over 1 world unit (about 6 px),
    // with a capsule twice as wide to take in the splats around it.
    let (middle, pixel) = (SIZE / 2.0, wall_pixel());
    let ends = [[middle, 4.0], [middle, SIZE - 4.0]];
    // Left of the seam, between splats the plugin's averages make about
    // 3 % and 30 % blue, and far left of the stroke.
    let (near, far) = (middle - 0.25 / pixel, middle - 2.5 / pixel);
    let mut draw = |blend, begin: Option<bool>| {
        let paint = PaintPreview {
            blend,
            ..brush(0.5)
        };
        let step = begin.map(|begin| step(ends[0], ends[1], 2.0 / pixel, 0.5, begin));
        let image = painted.draw(&camera, paint, step);
        (at(&image, near), at(&image, far))
    };
    // The radius not known yet: drawn as they are.
    let (red, far_red) = draw(Some(0.0), Some(true));
    assert!(red[0] > 2 * red[2], "{red:?}");
    // Known: the splats near the seam take some of the blue across it, in
    // a frame with a step and in one without; those far off don't.
    for step in [Some(false), None] {
        let (mixed, far) = draw(Some(1.0), step);
        assert!(
            mixed[2] > red[2] + 10 && mixed[0] < red[0] - 10,
            "{mixed:?} vs {red:?}"
        );
        assert_eq!(far, far_red);
    }
}

#[test]
fn a_stamp_preview_copies_the_colors_at_its_offset() {
    let Some(mut painted) = Painted::new(&wall()) else {
        return;
    };
    let camera = Camera::new(1.0, [SIZE as u32; 2]);
    // A stroke down x = -1.5 (red), half a world unit wide, copying from
    // 3 world units to the right (blue).
    let (middle, pixel) = (SIZE / 2.0, wall_pixel());
    let column = middle - 1.5 / pixel;
    let ends = [[column, 4.0], [column, SIZE - 4.0]];
    let far = middle - 2.5 / pixel;
    let mut draw = |stamp, begin: Option<bool>| {
        let paint = PaintPreview {
            stamp: Some(stamp),
            ..brush(1.0)
        };
        let step = begin.map(|begin| step(ends[0], ends[1], 0.5 / pixel, 1.0, begin));
        let image = painted.draw(&camera, paint, step);
        (at(&image, column), at(&image, far))
    };
    let offset = Vec2::new(3.0 / pixel, 0.0);
    // Copying from the red side itself changes nothing.
    let (red, far_red) = draw(Vec2::new(-0.5 / pixel, 0.0), Some(true));
    assert!(red[0] > 200 && red[2] < 30, "{red:?}");
    // From the blue side: blue, in a frame with a step and in one without;
    // splats off the stroke stay red.
    for step in [Some(true), None] {
        let (stamped, far) = draw(offset, step);
        assert!(
            stamped[2] > 200 && stamped[0] < 30,
            "{stamped:?} ({step:?})"
        );
        assert_eq!(far, far_red);
    }
    // From off the viewport: as they are.
    let (off, _) = draw(Vec2::new(-200.0, 0.0), Some(true));
    assert_eq!(off, red);
}

/// A big scene's SH takes several buffers: Blend sums over all of them, and
/// Stamp copies from splats in others than the one it paints.
#[test]
fn previews_are_the_same_with_the_sh_in_parts() {
    let cloud = wall();
    // 8 bytes a splat: 256 splats a part.
    let bytes = [u64::MAX, 8 * 256];
    let [Some(mut whole), Some(mut parted)] =
        bytes.map(|bytes| Painted::with_sh_parts(&cloud, bytes))
    else {
        return;
    };
    assert!(cloud.len() > 2 * 256);
    let camera = Camera::new(1.0, [SIZE as u32; 2]);
    let (middle, pixel) = (SIZE / 2.0, wall_pixel());
    let ends = [[middle, 4.0], [middle, SIZE - 4.0]];
    let blend = PaintPreview {
        blend: Some(1.0),
        ..brush(0.5)
    };
    // From below and across the seam: other rows, so other parts.
    let stamp = PaintPreview {
        stamp: Some(Vec2::new(2.0 / pixel, 2.0 / pixel)),
        ..brush(1.0)
    };
    for (paint, name) in [(blend, "blend"), (stamp, "stamp")] {
        let step = || Some(step(ends[0], ends[1], 1.0 / pixel, 0.5, true));
        let expected = whole.draw(&camera, paint, step());
        assert_eq!(parted.draw(&camera, paint, step()), expected, "{name}");
        let undone = whole.draw(&camera, brush(0.0), None);
        assert!(expected != undone, "{name} changes nothing");
    }
}

#[test]
fn a_blending_strokes_cells_come_back_with_its_hits() {
    // Red splats left of x = 0, blue ones right, a splat every 0.25, with
    // SH degree 1: each rest coefficient of its own, a channel at a time.
    let n = 12;
    let mut cloud = SplatCloud::with_capacity(n * n, 9);
    for k in 0..n * n {
        let at = |v: usize| (v as f32 - (n - 1) as f32 / 2.0) * 0.25;
        let (x, y) = (at(k % n), at(k / n));
        cloud.positions.push([x, y, -10.0]);
        cloud.scales.push([0.1f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(0.5 + 0.04 * (k % 10) as f32));
        let red = if x < 0.0 { 1.0 } else { 0.0 };
        cloud
            .sh_dc
            .push(rgb_to_sh_dc(Vec3::new(red, 0.25, 1.0 - red)));
        let sign = if x < 0.0 { 1.0 } else { -1.0 };
        cloud
            .sh_rest
            .extend((0..9).map(|j| sign * 0.05 * (j + 1) as f32));
    }
    let Some(mut painted) = Painted::new(&cloud) else {
        return;
    };
    // One stroke over everything, blending over 1 world unit.
    let camera = Camera::new(std::f32::consts::FRAC_PI_2, [100, 100]);
    let paint = PaintPreview {
        blend: Some(1.0),
        ..brush(0.5)
    };
    let stroke = SelectionRequest {
        finish: true,
        ..step([50.0, 0.0], [50.0, 100.0], 100.0, 0.5, true)
    };
    let done = painted.finish(&camera, paint, stroke);
    let (hits, cells) = (done.hits, done.blend);
    assert!(hits.iter().map(|w| w.count_ones()).sum::<u32>() as usize == n * n);
    let cells = cells.expect("the table had room");
    assert_eq!((cells.cell, cells.sh_rest_count), (0.25, 9));

    let width = 13;
    let expected = blurred_sums(&cloud, 0.25);
    // Every cell a splat is in came back, with what the CPU makes of it
    // (but for the GPU's halves and fixed point).
    for p in &cloud.positions {
        let key = (Vec3::from(*p) / 0.25).floor().as_ivec3();
        assert!(cells.cells.contains(&key), "{key} missing");
    }
    for (c, gpu) in cells.cells.iter().zip(cells.sums.chunks(width)) {
        let cpu = &expected[c];
        for (j, (g, e)) in gpu.iter().zip(cpu).enumerate() {
            assert!(
                (g - e).abs() <= 2e-3 * cpu[0] + 1e-3,
                "cell {c}, float {j}: {g} vs {e}\n{gpu:?}\n{cpu:?}"
            );
        }
    }
}

#[test]
fn a_stamping_strokes_cells_come_back_with_its_hits() {
    // Behind: small splats every 0.1 over 4 × 2.4 world units, faint ones
    // (which can't be sources) on every third column. In front of their
    // left part: a big one (splat 0), with their centers in its pixels.
    let (columns, rows) = (40, 24);
    let mut cloud = SplatCloud::with_capacity(1 + columns * rows, 0);
    let front = [-0.4, 0.0, -2.0];
    let mut add = |p: [f32; 3], scale: f32, alpha: f32| {
        cloud.positions.push(p);
        cloud.scales.push([scale.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(alpha));
        cloud.sh_dc.push(rgb_to_sh_dc(Vec3::splat(0.5)));
    };
    add(front, 0.4, 0.99);
    for k in 0..columns * rows {
        let at = |v: usize, n: usize| (v as f32 - (n - 1) as f32 / 2.0) * 0.1;
        let alpha = if k % 3 == 0 { 0.2 } else { 0.9 };
        add(
            [at(k % columns, columns), at(k / columns, rows), -4.0],
            0.05,
            alpha,
        );
    }
    let n = cloud.len();
    let faint = |i: usize| i > 0 && (i - 1).is_multiple_of(3);
    let Some(mut painted) = Painted::new(&cloud) else {
        return;
    };
    let viewport = [100.0, 80.0];
    let camera = Camera::new(std::f32::consts::FRAC_PI_2, [100, 80]);
    let paint = PaintPreview {
        stamp: Some(Vec2::new(17.0, -3.0)),
        ..brush(1.0)
    };
    let stroke = SelectionRequest {
        finish: true,
        ..step([40.0, 30.0], [40.0, 70.0], 6.0, 1.0, true)
    };
    let done = painted.finish(&camera, paint, stroke);
    assert!(done.blend.is_none());
    let cells = done.stamp.expect("the cells came back");
    assert_eq!(cells.size, [100, 80]);
    // Where each splat is seen, in pixels.
    let px = |p: [f32; 3]| {
        let clip = camera.proj * Vec3::from(p).extend(1.0);
        let ndc = clip.truncate() / clip.w;
        Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * Vec2::from(viewport)
    };
    let at = |p: Vec2| cells.splats[p.y as usize * 100 + p.x as usize];
    // Around the big splat's center, it's what's seen, though splats
    // behind have their centers there.
    let center = px(front);
    let near = |i: usize| i > 0 && px(cloud.positions[i]).distance(center) < 3.0;
    assert!((0..n).filter(|&i| near(i)).count() > 5);
    for (x, y) in (-3..=3).flat_map(|x| (-3..=3).map(move |y| (x, y))) {
        let p = center + Vec2::new(x as f32, y as f32);
        assert_eq!(at(p), 0, "at {p}");
    }
    // Clear of it, the small splats are, the opaque ones.
    let clear = (1..n)
        .map(|i| px(cloud.positions[i]))
        .filter(|p| p.x > center.x + 22.0 && p.x < 99.0);
    for p in clear {
        let splat = at(p) as usize;
        assert!(splat > 0 && splat < n && !faint(splat), "at {p}: {splat}");
    }
    assert!(
        cells
            .splats
            .iter()
            .all(|&s| s == u32::MAX || !faint(s as usize))
    );
    // The stroke hit something to copy to.
    assert!(done.hits.iter().any(|w| *w != 0));
}

/// The Paint plugin's Blend sums of `cloud` (every splat) in cells `cell`
/// wide, blurred, for every cell within the blur's reach of a splat.
fn blurred_sums(cloud: &SplatCloud, cell: f32) -> HashMap<IVec3, Vec<f32>> {
    let n = cloud.sh_rest_count();
    let width = 4 + n;
    let mut sums: HashMap<IVec3, Vec<f32>> = Default::default();
    for i in 0..cloud.len() {
        let key = (Vec3::from(cloud.positions[i]) / cell).floor().as_ivec3();
        let sum = sums.entry(key).or_insert_with(|| vec![0.0; width]);
        let alpha = sigmoid(cloud.opacities[i]);
        sum[0] += alpha;
        let values = cloud.sh_dc[i].iter().chain(cloud.sh_rest.row(i));
        for (s, v) in sum[1..].iter_mut().zip(values) {
            *s += alpha * v;
        }
    }
    let kernel: Vec<(IVec3, f32)> = (0..125)
        .map(|k| IVec3::new(k % 5, (k / 5) % 5, k / 25) - 2)
        .filter_map(|o| {
            let d2 = o.length_squared() as f32 / 6.25;
            (d2 < 1.0).then_some((o, (1.0 - d2) * (1.0 - d2)))
        })
        .collect();
    let mut blurred: HashMap<IVec3, Vec<f32>> = Default::default();
    for (&c, s) in &sums {
        for &(o, w) in &kernel {
            let out = blurred.entry(c - o).or_insert_with(|| vec![0.0; width]);
            out.iter_mut().zip(s).for_each(|(a, s)| *a += w * s);
        }
    }
    blurred
}
