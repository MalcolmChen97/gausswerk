//! Depth maps of the splats seen from a capture's views (see
//! `gw_core::capture::depth`): each view's pinhole camera is drawn with the
//! normal splat pipeline's sort and a fragment shader that blends view depth
//! instead of color (`fs_depth`), then read back without waiting. Several
//! views are drawn per step, each submitted at once so its uniforms aren't
//! overwritten by the next view's before they're used.

use glam::{Mat4, Vec4};
use gw_core::capture::depth::{RenderCamera, ViewDepth};

use crate::readback::Readback;
use crate::splat::{FrameParams, GpuSplats, SplatRenderer};

/// Bytes per texel of either target format.
const TEXEL_BYTES: u32 = 8;
/// Texture rows are copied in multiples of 256 bytes.
const ROW_TEXELS: u32 = 256 / TEXEL_BYTES;

/// Nearest depth drawn, in layer units (the splat shader culls closer
/// splats anyway).
const NEAR: f32 = 0.01;
const FAR: f32 = 1.0e5;

/// The view and projection matrices the renderer draws `camera` with, for a
/// layer placed by `world_from_layer`: view depth comes out as the camera's
/// z in layer units.
pub fn camera_matrices(camera: &RenderCamera, world_from_layer: Mat4) -> (Mat4, Mat4) {
    let pose = &camera.pose;
    let camera_from_layer =
        Mat4::from_rotation_translation(pose.rotation.as_quat(), pose.translation.as_vec3());
    // OpenCV axes (y down, looking along +z) to the renderer's (y up,
    // looking along −z).
    let flip = Mat4::from_diagonal(Vec4::new(1.0, -1.0, -1.0, 1.0));
    let view = flip * camera_from_layer * world_from_layer.inverse();
    let (w, h) = (camera.width as f32, camera.height as f32);
    let (f, c) = (camera.focal.as_vec2(), camera.center.as_vec2());
    // Pixel u = fx·x/z + cx spans 0..w over NDC −1..1 (v: 1..−1); the
    // depth range is Direct3D's 0..1, as `proj::directx::perspective`.
    let proj = Mat4::from_cols(
        Vec4::new(2.0 * f.x / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 * f.y / h, 0.0, 0.0),
        Vec4::new(
            1.0 - 2.0 * c.x / w,
            2.0 * c.y / h - 1.0,
            FAR / (NEAR - FAR),
            -1.0,
        ),
        Vec4::new(0.0, 0.0, NEAR * FAR / (NEAR - FAR), 0.0),
    );
    (view, proj)
}

/// One readback and the view it's reading.
struct Slot {
    readback: Readback,
    /// The view's index, and its rows' length in texels as copied.
    reading: Option<(usize, u32)>,
}

/// Depth maps of a list of views in progress; see [`ViewDepthRender::step`].
pub struct ViewDepthRender {
    cameras: Vec<RenderCamera>,
    world_from_layer: Mat4,
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    target: wgpu::Texture,
    slots: Vec<Slot>,
    /// The next view to draw.
    next: usize,
    maps: Vec<Option<ViewDepth>>,
    finished: usize,
}

impl ViewDepthRender {
    /// Renders of `cameras` (in the layer's space, placed in the world by
    /// `world_from_layer`), up to `in_flight` read back at once.
    pub fn new(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        cameras: Vec<RenderCamera>,
        world_from_layer: Mat4,
        in_flight: usize,
    ) -> Self {
        // Depth blended in 16-bit floats is off by ~0.1 % (a sum of tens
        // of rounded fragments); 32-bit floats need a feature to blend.
        let format = if device
            .features()
            .contains(wgpu::Features::FLOAT32_BLENDABLE)
        {
            wgpu::TextureFormat::Rg32Float
        } else {
            wgpu::TextureFormat::Rgba16Float
        };
        Self::with_format(
            device,
            renderer,
            cameras,
            world_from_layer,
            in_flight,
            format,
        )
    }

    /// [`ViewDepthRender::new`] into `format` targets: `Rg32Float` (needs
    /// `FLOAT32_BLENDABLE`) or `Rgba16Float`.
    fn with_format(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        cameras: Vec<RenderCamera>,
        world_from_layer: Mat4,
        in_flight: usize,
        format: wgpu::TextureFormat,
    ) -> Self {
        let width = cameras.iter().map(|c| c.width).max().unwrap_or(1);
        let height = cameras.iter().map(|c| c.height).max().unwrap_or(1);
        let width = width.div_ceil(ROW_TEXELS) * ROW_TEXELS;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("view depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let bytes = u64::from(width * height * TEXEL_BYTES);
        let slots = (0..in_flight.max(1))
            .map(|_| Slot {
                readback: Readback::new(device, "view depth readback", bytes),
                reading: None,
            })
            .collect();
        let maps = vec![None; cameras.len()];
        Self {
            cameras,
            world_from_layer,
            format,
            pipeline: renderer.depth_pipeline(device, format),
            target,
            slots,
            next: 0,
            maps,
            finished: 0,
        }
    }

    /// Fraction done (0–1).
    pub fn progress(&self) -> f32 {
        if self.cameras.is_empty() {
            1.0
        } else {
            self.finished as f32 / self.cameras.len() as f32
        }
    }

    /// Call once a frame: collects the views read back since the last
    /// call and draws the next ones (of `splats`, placed and drawn as
    /// `frame` says, its camera ignored), as many as there are free
    /// readbacks. Returns whether every view is in.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        for s in 0..self.slots.len() {
            let slot = &mut self.slots[s];
            if let Some((view, row)) = slot.reading
                && let Some(bytes) = slot.readback.poll(device)
            {
                slot.reading = None;
                let map = self.decode(view, row, &bytes);
                self.maps[view] = Some(map);
                self.finished += 1;
            }
        }
        for s in 0..self.slots.len() {
            if self.next == self.cameras.len() {
                break;
            }
            if self.slots[s].readback.busy() {
                continue;
            }
            let view = self.next;
            self.next += 1;
            let row = self.draw(device, queue, renderer, splats, frame, view, s);
            self.slots[s].reading = Some((view, row));
        }
        self.finished == self.cameras.len()
    }

    /// Draws view `view` and starts reading it back into slot `slot`;
    /// returns the copied rows' length in texels.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        view: usize,
        slot: usize,
    ) -> u32 {
        let camera = &self.cameras[view];
        let (w, h) = (camera.width, camera.height);
        let (view_matrix, proj) = camera_matrices(camera, self.world_from_layer);
        let params = FrameParams {
            view: view_matrix,
            proj,
            viewport_px: [w as f32, h as f32],
            ..frame.clone()
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("view depth"),
        });
        renderer.prepare(device, queue, &mut encoder, splats, &params);
        {
            let target = self.target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("view depth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
            renderer.paint_with(&mut pass, splats, &self.pipeline);
        }
        let row = w.div_ceil(ROW_TEXELS) * ROW_TEXELS;
        let readback = &mut self.slots[slot].readback;
        readback.copy_texture_corner(&mut encoder, &self.target, [row, h], TEXEL_BYTES);
        queue.submit([encoder.finish()]);
        readback.start();
        row
    }

    /// A read-back view as a depth map in its render camera's pixels.
    fn decode(&self, view: usize, row: u32, bytes: &[u8]) -> ViewDepth {
        let camera = &self.cameras[view];
        let (w, h) = (camera.width, camera.height);
        let n = (w * h) as usize;
        let mut map = ViewDepth {
            width: w,
            height: h,
            weighted: Vec::with_capacity(n),
            alpha: Vec::with_capacity(n),
        };
        for y in 0..h {
            for x in 0..w {
                let i = ((y * row + x) * TEXEL_BYTES) as usize;
                let texel = &bytes[i..i + TEXEL_BYTES as usize];
                let (weighted, alpha) = if self.format == wgpu::TextureFormat::Rg32Float {
                    let f = |k: usize| f32::from_le_bytes(texel[k..k + 4].try_into().unwrap());
                    (f(0), f(4))
                } else {
                    let f = |k: usize| {
                        half::f16::from_le_bytes(texel[k..k + 2].try_into().unwrap()).to_f32()
                    };
                    (f(0), f(2))
                };
                map.weighted.push(weighted);
                map.alpha.push(alpha);
            }
        }
        map
    }

    /// The finished maps, one per camera in order, in the cameras' pixels.
    /// Panics if [`ViewDepthRender::step`] hasn't returned `true` yet.
    pub fn into_maps(self) -> Vec<ViewDepth> {
        self.maps
            .into_iter()
            .map(|m| m.expect("every view read back"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayerParams;
    use crate::radix_sort::tests::device;
    use glam::{DQuat, DVec2, DVec3, Quat, Vec3};
    use gw_core::capture::depth::{self, ViewRender};
    use gw_core::capture::{Capture, Distortion, Lens, LensModel, Pose, View};
    use gw_core::transform::Trs;
    use gw_core::{SplatCloud, SplatState};

    /// An opaque wall of flat splats: the plane z = 5 (layer space) over
    /// x, y in −4..4, except a square hole at x, y in 1..2.
    fn wall() -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(0, 0);
        let step = 0.05;
        for i in 0..=160 {
            for j in 0..=160 {
                let (x, y) = (i as f32 * step - 4.0, j as f32 * step - 4.0);
                if (1.0..2.0).contains(&x) && (1.0..2.0).contains(&y) {
                    continue;
                }
                cloud.positions.push([x, y, 5.0]);
                cloud.scales.push([step.ln(), step.ln(), 0.002f32.ln()]);
                cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
                cloud.opacities.push(8.0);
                cloud.sh_dc.push([0.0; 3]);
            }
        }
        cloud
    }

    fn frame() -> FrameParams {
        FrameParams {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            max_sh_degree: 0,
            mip_filter: false,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers: vec![LayerParams::default()],
            selection_transform: None,
            selection_lattice: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: false,
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
        }
    }

    /// A view from the layer origin, turned a little about y, looking
    /// along +z at the wall.
    fn capture(lens: Lens) -> (Capture, View) {
        let view = View {
            name: "v.jpg".into(),
            lens: 0,
            pose: Pose {
                rotation: DQuat::from_rotation_y(0.1),
                translation: DVec3::new(0.2, -0.1, 0.3),
            },
            observed: Vec::new(),
            depth: None,
            normal: None,
            anchor: None,
        };
        let capture = Capture {
            lenses: vec![lens],
            views: vec![view.clone()],
            ..Default::default()
        };
        (capture, view)
    }

    #[test]
    fn views_see_the_wall_at_its_depth_and_its_hole_where_it_is() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let cloud = wall();
        // The layer is moved and scaled in the world; maps stay in layer
        // units.
        let trs = Trs {
            translation: Vec3::new(3.0, 1.0, -2.0),
            rotation: Quat::from_rotation_z(0.7),
            scale: Vec3::splat(2.0),
        };
        let mut frame = frame();
        frame.layers = vec![LayerParams {
            model: trs.matrix(),
            ..Default::default()
        }];
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let n = cloud.len();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );

        let pinhole = Lens::pinhole(800, 600, DVec2::new(700.0, 700.0), DVec2::new(430.0, 280.0));
        let opencv = Lens::new(
            LensModel::OpenCv,
            800,
            600,
            DVec2::new(700.0, 700.0),
            DVec2::new(430.0, 280.0),
            Distortion {
                radial: [-0.15, 0.03, 0.0],
                tangential: [0.001, -0.0005],
                ..Default::default()
            },
        );
        let mut formats = vec![wgpu::TextureFormat::Rgba16Float];
        if device
            .features()
            .contains(wgpu::Features::FLOAT32_BLENDABLE)
        {
            formats.push(wgpu::TextureFormat::Rg32Float);
        }
        let cases = formats
            .iter()
            .flat_map(|&f| [(f, pinhole.clone()), (f, opencv.clone())]);
        for (format, lens) in cases {
            let (capture, view) = capture(lens.clone());
            let render: ViewRender = depth::view_render(&capture, &view, 200);
            let mut job = ViewDepthRender::with_format(
                &device,
                &renderer,
                vec![render.camera.clone()],
                trs.matrix(),
                2,
                format,
            );
            while !job.step(&device, &queue, &renderer, &mut splats, &frame) {
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
            let map = render.finish(job.into_maps().pop().unwrap());
            let (mut checked, mut holes) = (0, 0);
            for y in (2..map.height - 2).step_by(3) {
                for x in (2..map.width - 2).step_by(3) {
                    let pixel = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                    // Where the pixel's ray meets the wall's plane.
                    let ray = render.lens.ray(pixel).unwrap();
                    let o = view.pose.center();
                    let dir = view.pose.to_world_direction(ray);
                    let t = (5.0 - o.z) / dir.z;
                    let hit = o + dir * t;
                    let z = view.pose.to_camera(hit).z as f32;
                    // Well inside the wall or well inside the hole: the
                    // edge splats reach 2√2 σ ≈ 0.14 past their centers.
                    let inside = |lo: f64, hi: f64, m: f64| {
                        (lo + m..hi - m).contains(&hit.x) && (lo + m..hi - m).contains(&hit.y)
                    };
                    if inside(1.0, 2.0, 0.2) {
                        holes += 1;
                        assert!(
                            map.alpha[(y * map.width + x) as usize] < 0.1,
                            "hole at {x}, {y}"
                        );
                    } else if inside(-4.0, 4.0, 0.3) && !inside(1.0, 2.0, -0.3) {
                        checked += 1;
                        let got = map.solid(x, y).unwrap_or_else(|| {
                            panic!("{format:?} {:?}: no surface at {x}, {y}", lens.model)
                        });
                        assert!(
                            (got - z).abs() < 0.003 * z,
                            "{format:?} {:?} at {x}, {y}: {got} vs {z}",
                            lens.model
                        );
                    }
                }
            }
            assert!(checked > 500 && holes > 10, "{checked} {holes}");
        }
    }

    /// `GAUSSWERK_TEST_SPLATS=<splats trained from it> GAUSSWERK_TEST_CAPTURE=<COLMAP
    /// dataset> [GAUSSWERK_TEST_VIEWS=48] [GAUSSWERK_TEST_SIZE=256]
    /// [GAUSSWERK_TEST_SHOTS=<dir>] cargo test --release -p gw-render --
    /// --ignored --nocapture real_view_depth` renders the splats' depth from
    /// evenly picked views and compares it with the depth priors; the shots
    /// are, side by side, splat depth, prior depth (same gray scale) and
    /// where they differ by over 5 % (red: prior nearer, blue: further).
    #[test]
    #[ignore = "needs GAUSSWERK_TEST_SPLATS and GAUSSWERK_TEST_CAPTURE"]
    fn real_view_depth() {
        let (Ok(splats_path), Ok(capture_path)) = (
            std::env::var("GAUSSWERK_TEST_SPLATS"),
            std::env::var("GAUSSWERK_TEST_CAPTURE"),
        ) else {
            panic!("set GAUSSWERK_TEST_SPLATS and GAUSSWERK_TEST_CAPTURE");
        };
        let env = |name: &str, default: usize| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let (count, size) = (
            env("GAUSSWERK_TEST_VIEWS", 48),
            env("GAUSSWERK_TEST_SIZE", 256),
        );
        let shots = std::env::var_os("GAUSSWERK_TEST_SHOTS").map(std::path::PathBuf::from);
        let Some((device, queue)) = device() else {
            panic!("no GPU adapter");
        };
        let start = std::time::Instant::now();
        let data = std::fs::read(&splats_path).unwrap();
        let cloud = match gw_io::read_file(&splats_path, &data, &|_| None).unwrap() {
            gw_io::Content::Splats(s) => s.cloud,
            _ => panic!("not a splat file"),
        };
        drop(data);
        let progress = gw_core::progress::Progress::default();
        let capture =
            gw_io::capture::read_capture(capture_path.as_ref(), progress.span(0.0, 1.0)).unwrap();
        eprintln!(
            "{} splats, {} views, read in {:.1?}; alignment {:?}",
            cloud.len(),
            capture.views.len(),
            start.elapsed(),
            capture.alignment(&cloud.positions)
        );
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let n = cloud.len();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        drop(cloud);

        let pool: Vec<usize> = (0..capture.views.len())
            .filter(|&i| capture.views[i].anchor.is_some())
            .collect();
        let count = count.min(pool.len());
        let views: Vec<usize> = (0..count).map(|k| pool[k * pool.len() / count]).collect();
        let renders: Vec<ViewRender> = views
            .iter()
            .map(|&v| depth::view_render(&capture, &capture.views[v], size as u32))
            .collect();
        let cameras = renders.iter().map(|r| r.camera.clone()).collect();
        let start = std::time::Instant::now();
        let mut job = ViewDepthRender::new(&device, &renderer, cameras, Mat4::IDENTITY, 4);
        while !job.step(&device, &queue, &renderer, &mut splats, &frame()) {
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let maps = job.into_maps();
        let elapsed = start.elapsed();
        eprintln!(
            "rendered {count} views at {size} px in {elapsed:.1?} ({:.1?} per view)",
            elapsed / count.max(1) as u32
        );

        let mut comparisons = Vec::new();
        for ((map, render), &v) in maps.into_iter().zip(&renders).zip(&views) {
            let view = &capture.views[v];
            let map = render.finish(map);
            let prior = gw_io::capture::prior_depth(&capture, view, &render.lens)
                .unwrap()
                .unwrap();
            let c = depth::compare(&map, &prior);
            eprintln!(
                "{:>24}: surface {:>3.0} %, compared {:>6}, within 5 % {:>3.0} %, median {:.1} %",
                view.name,
                c.solid as f32 / c.pixels as f32 * 100.0,
                c.compared,
                c.within as f32 / c.compared.max(1) as f32 * 100.0,
                c.median * 100.0
            );
            comparisons.push(c);
            if let Some(dir) = &shots {
                save_comparison(dir, &view.name, &map, &prior);
            }
        }
        let s = depth::summarize(&comparisons);
        eprintln!("{s:?}");
    }

    /// Splat depth | prior depth | where they disagree, as a PNG.
    fn save_comparison(dir: &std::path::Path, name: &str, map: &ViewDepth, prior: &[f32]) {
        let (w, h) = (map.width, map.height);
        let mut depths: Vec<f32> = (0..(w * h) as usize).filter_map(|i| map.depth(i)).collect();
        if depths.is_empty() {
            return;
        }
        depths.sort_by(f32::total_cmp);
        let lo = depths[depths.len() / 50];
        let hi = depths[depths.len() * 49 / 50].max(lo + 1e-6);
        let gray = |d: f32| (255.0 * (1.0 - ((d - lo) / (hi - lo)).clamp(0.0, 1.0))) as u8;
        let mut image = image::RgbImage::new(w * 3, h);
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                let solid = map.solid(x, y);
                let splat = map.depth(i).map_or([40, 0, 40], |d| {
                    let g = (f32::from(gray(d)) * map.alpha[i].min(1.0)) as u8;
                    [g; 3]
                });
                let p = prior[i];
                let prior_px = if p.is_finite() {
                    [gray(p); 3]
                } else {
                    [40, 0, 40]
                };
                let diff = match solid {
                    Some(d) if p.is_finite() => {
                        let e = (p - d) / d;
                        if e < -0.05 {
                            [255, 60, 40]
                        } else if e > 0.05 {
                            [40, 90, 255]
                        } else {
                            [gray(d) / 2; 3]
                        }
                    }
                    _ => [0, 0, 0],
                };
                image.put_pixel(x, y, image::Rgb(splat));
                image.put_pixel(x + w, y, image::Rgb(prior_px));
                image.put_pixel(x + 2 * w, y, image::Rgb(diff));
            }
        }
        std::fs::create_dir_all(dir).unwrap();
        let stem = name.replace(['/', '\\'], "_");
        image.save(dir.join(format!("depth_{stem}.png"))).unwrap();
    }
}
