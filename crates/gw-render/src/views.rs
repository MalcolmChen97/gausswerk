//! Views of the scene from cameras other than the viewport's
//! (`gw_core::views`, asked for by plugins through
//! `gw_plugin_api::EditorContext::run_view_job`). The splats alone are drawn
//! with the normal splat pipeline's sort and projection, in color or as
//! depth (a fragment shader that blends view depth instead of color,
//! `fs_depth`); the scene as the viewport shows it
//! ([`ViewOutput::Shown`]) is drawn as the viewport draws it, into a
//! [`ViewportTarget`] of its own ([`ViewRenders::step_shown`]). Each view is
//! then read back without waiting and decoded. Several views are drawn per
//! step, each submitted at once so its uniforms aren't overwritten by the
//! next view's before they're used.

use gw_core::capture::depth::ViewDepth;
use gw_core::color::srgb_to_linear;
use gw_core::views::{ColorView, ShownView, ViewCamera, ViewImage, ViewOutput};

use crate::readback::{Readback, padded_row};
use crate::scene::{SceneFrame, SceneRenderer};
use crate::splat::{FrameParams, GpuSplats, SplatRenderer};
use crate::target::{ViewportDraw, ViewportTarget};

/// Texture rows are copied in multiples of this many bytes.
const ROW_BYTES: u32 = 256;

/// How many steps [`ViewRenders::step_shown`] waits for the contact
/// shadows and sky light to be worked out before drawing anyway: they take
/// a few dozen at most, so more means something keeps them from settling.
const MOST_SETTLING_STEPS: u32 = 600;

/// One readback and the view it's reading.
struct Slot {
    readback: Readback,
    /// The view's index, and its rows' length in texels as copied.
    reading: Option<(usize, u32)>,
}

/// What the views are drawn into, and how.
enum Drawing {
    /// The splats alone, into a texture as wide as a whole number of
    /// copied rows; `pipeline` is depth's (color draws with the renderer's
    /// own).
    Splats {
        target: wgpu::Texture,
        pipeline: Option<wgpu::RenderPipeline>,
    },
    /// The scene as the viewport draws it.
    Shown {
        target: Box<ViewportTarget>,
        /// The solid background's bottom and top colors, put under what's
        /// drawn when the background isn't left out (the viewport has the
        /// window's gradient there, `gw_render::Lighting::background_color`).
        background: Option<[[f32; 3]; 2]>,
        /// Steps spent waiting for the contact shadows and sky light.
        settling: u32,
    },
}

/// Views of a list of cameras in progress; see [`ViewRenders::step`] and
/// [`ViewRenders::step_shown`].
pub struct ViewRenders {
    cameras: Vec<ViewCamera>,
    output: ViewOutput,
    format: wgpu::TextureFormat,
    drawing: Drawing,
    slots: Vec<Slot>,
    /// The next view to draw.
    next: usize,
    images: Vec<Option<ViewImage>>,
    finished: usize,
}

/// What [`ViewRenders::step_shown`] draws: the scene as the viewport has
/// it, with `frame` and `scene_frame` saying how (their cameras ignored).
pub struct ShownScene<'a> {
    pub renderer: &'a SplatRenderer,
    pub splats: Option<&'a mut GpuSplats>,
    pub scene: &'a mut SceneRenderer,
    pub frame: &'a FrameParams,
    pub scene_frame: &'a SceneFrame,
}

impl ViewRenders {
    /// Views of `cameras` drawn as `output`, up to `in_flight` read back at
    /// once. Fails if a camera is empty or larger than the device's
    /// textures, or (for color) if the renderer's target format isn't 8-bit
    /// RGBA or BGRA, or `Rgba16Float` (the viewport's,
    /// [`crate::ViewportTarget::FORMAT`]; for the scene as shown, only that).
    pub fn new(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        cameras: Vec<ViewCamera>,
        output: ViewOutput,
        in_flight: usize,
    ) -> Result<Self, String> {
        use wgpu::TextureFormat as F;
        let format = match output {
            ViewOutput::Color => {
                let format = renderer.target_format();
                if !matches!(
                    format,
                    F::Rgba8Unorm
                        | F::Rgba8UnormSrgb
                        | F::Bgra8Unorm
                        | F::Bgra8UnormSrgb
                        | F::Rgba16Float
                ) {
                    return Err(format!(
                        "can't draw views with the {format:?} viewport format"
                    ));
                }
                format
            }
            // Depth blended in 16-bit floats is off by 0.1–0.4 % (a sum of
            // tens of rounded fragments, rounded as the GPU's blender does);
            // 32-bit floats need a feature to blend.
            ViewOutput::Depth
                if device
                    .features()
                    .contains(wgpu::Features::FLOAT32_BLENDABLE) =>
            {
                F::Rg32Float
            }
            ViewOutput::Depth => F::Rgba16Float,
            ViewOutput::Shown { .. } => {
                if renderer.target_format() != ViewportTarget::FORMAT {
                    return Err(format!(
                        "can't draw the scene with the {:?} splat format",
                        renderer.target_format()
                    ));
                }
                ViewportTarget::FORMAT
            }
        };
        Self::with_format(device, renderer, cameras, output, in_flight, format)
    }

    /// [`ViewRenders::new`] into `format` targets: for depth, `Rg32Float`
    /// (needs `FLOAT32_BLENDABLE`) or `Rgba16Float`; for color, the
    /// renderer's target format.
    fn with_format(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        cameras: Vec<ViewCamera>,
        output: ViewOutput,
        in_flight: usize,
        format: wgpu::TextureFormat,
    ) -> Result<Self, String> {
        let largest = device.limits().max_texture_dimension_2d;
        if let Some(c) = cameras
            .iter()
            .find(|c| c.width == 0 || c.height == 0 || c.width > largest || c.height > largest)
        {
            return Err(format!(
                "Can't draw a view of {} × {} pixels: each side must be 1 to {largest}.",
                c.width, c.height
            ));
        }
        let texel = texel_bytes(format);
        let row_texels = ROW_BYTES / texel;
        let width = cameras.iter().map(|c| c.width).max().unwrap_or(1);
        let height = cameras.iter().map(|c| c.height).max().unwrap_or(1);
        let (drawing, bytes) = if let ViewOutput::Shown { transparent } = output {
            // The target is made at each view's size; its rows are copied
            // into rows padded to whole multiples of 256 bytes.
            let target = Box::new(ViewportTarget::new(device, wgpu::TextureFormat::Rgba8Unorm));
            let drawing = Drawing::Shown {
                target,
                background: (!transparent).then_some([[0.0; 3]; 2]),
                settling: 0,
            };
            (
                drawing,
                u64::from(padded_row(width, texel)) * u64::from(height),
            )
        } else {
            // Rows are copied whole multiples of 256 bytes wide, so the
            // target is that wide; within the limit, as the limit is a
            // multiple of 256.
            let width = (width.div_ceil(row_texels) * row_texels).min(largest);
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("views"),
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
            let pipeline =
                (output == ViewOutput::Depth).then(|| renderer.depth_pipeline(device, format));
            let bytes = u64::from(width) * u64::from(height) * u64::from(texel);
            (Drawing::Splats { target, pipeline }, bytes)
        };
        let slots = (0..in_flight.max(1))
            .map(|_| Slot {
                readback: Readback::new(device, "views readback", bytes),
                reading: None,
            })
            .collect();
        let images = vec![None; cameras.len()];
        Ok(Self {
            cameras,
            output,
            format,
            drawing,
            slots,
            next: 0,
            images,
            finished: 0,
        })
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
    /// readbacks. Returns whether every view is in. For
    /// [`ViewOutput::Shown`], [`ViewRenders::step_shown`] instead: this
    /// draws nothing then.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        self.collect(device);
        if matches!(self.drawing, Drawing::Splats { .. }) {
            // The splats as captured: without contact shadows from the meshes.
            let strength = std::mem::replace(&mut splats.contact_strength, 0.0);
            while let Some((view, slot)) = self.next_free() {
                let row = self.draw(device, queue, renderer, splats, frame, view, slot);
                self.slots[slot].reading = Some((view, row));
            }
            splats.contact_strength = strength;
        }
        self.finished == self.cameras.len()
    }

    /// [`ViewRenders::step`] for [`ViewOutput::Shown`]: draws the scene
    /// as the viewport does, but for the grid. The contact shadows and the
    /// sky light are worked out over several frames (as in the viewport,
    /// whose camera they don't depend on), and the views wait for them.
    pub fn step_shown(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut scene: ShownScene<'_>,
    ) -> bool {
        self.collect(device);
        let Drawing::Shown {
            background,
            settling,
            ..
        } = &mut self.drawing
        else {
            return self.finished == self.cameras.len();
        };
        if let Some(colors) = background {
            let lighting = &scene.scene_frame.lighting;
            *colors = [lighting.background_color, lighting.background_top];
        }
        let Some(&first) = self.cameras.get(self.next) else {
            return self.finished == self.cameras.len();
        };
        let (frame, scene_frame) = seen_from(&scene, first);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("views settling"),
        });
        // Destructured, so the scene can be changed while the splats are
        // lent to it.
        let ShownScene {
            renderer,
            splats,
            scene: scene_renderer,
            ..
        } = &mut scene;
        let on = &scene_frame;
        scene_renderer.update_sun_shadows(
            device,
            queue,
            &mut encoder,
            on,
            splats.as_deref_mut().map(|g| (*renderer, g)),
            &frame,
        );
        let mut busy = scene_renderer.update_contact_shadows(
            device,
            queue,
            &mut encoder,
            on,
            splats.as_deref_mut().map(|g| (*renderer, g)),
            &frame,
        );
        busy |= scene_renderer.update_sky_light(
            device,
            queue,
            &mut encoder,
            on,
            splats.as_deref_mut().map(|g| (*renderer, g)),
            &frame,
        );
        queue.submit([encoder.finish()]);
        if busy && *settling < MOST_SETTLING_STEPS {
            *settling += 1;
            return false;
        }
        while let Some((view, slot)) = self.next_free() {
            let row = self.draw_shown(device, queue, &mut scene, view, slot);
            self.slots[slot].reading = Some((view, row));
        }
        self.finished == self.cameras.len()
    }

    /// Collects the views read back since the last call.
    fn collect(&mut self, device: &wgpu::Device) {
        for s in 0..self.slots.len() {
            let slot = &mut self.slots[s];
            if let Some((view, row)) = slot.reading
                && let Some(bytes) = slot.readback.poll(device)
            {
                slot.reading = None;
                let image = self.decode(view, row, &bytes);
                self.images[view] = Some(image);
                self.finished += 1;
            }
        }
    }

    /// The next view to draw and a readback slot that's free for it, if
    /// there are both; the view counts as drawn from then on.
    fn next_free(&mut self) -> Option<(usize, usize)> {
        if self.next == self.cameras.len() {
            return None;
        }
        let slot = self.slots.iter().position(|s| !s.readback.busy())?;
        self.next += 1;
        Some((self.next - 1, slot))
    }

    /// Draws view `view` and starts reading it back into slot `slot`;
    /// returns the copied rows' length in texels.
    #[expect(
        clippy::too_many_arguments,
        reason = "the GPU handles, the splats and their frame, then the view and its slot"
    )]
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
        let Drawing::Splats { target, pipeline } = &self.drawing else {
            unreachable!("only splats are drawn here");
        };
        let camera = self.cameras[view];
        let (w, h) = (camera.width, camera.height);
        let params = FrameParams {
            view: camera.view,
            proj: camera.proj,
            viewport_px: [w as f32, h as f32],
            ..frame.clone()
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("views"),
        });
        renderer.prepare(device, queue, &mut encoder, splats, &params);
        {
            let target = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("views"),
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
            match pipeline {
                Some(depth) => renderer.paint_with(&mut pass, splats, depth),
                None => renderer.paint(&mut pass, splats, None),
            }
        }
        let texel = texel_bytes(self.format);
        let row_texels = ROW_BYTES / texel;
        let row = (w.div_ceil(row_texels) * row_texels).min(target.width());
        let readback = &mut self.slots[slot].readback;
        readback.copy_texture_corner(&mut encoder, target, [row, h], texel);
        queue.submit([encoder.finish()]);
        readback.start();
        row
    }

    /// [`ViewRenders::draw`] for the scene as shown.
    fn draw_shown(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &mut ShownScene<'_>,
        view: usize,
        slot: usize,
    ) -> u32 {
        let Drawing::Shown { target, .. } = &mut self.drawing else {
            unreachable!("only the scene as shown is drawn here");
        };
        let camera = self.cameras[view];
        let (frame, scene_frame) = seen_from(scene, camera);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("shown view"),
        });
        let ShownScene {
            renderer,
            splats,
            scene,
            ..
        } = scene;
        scene.prepare(
            device,
            queue,
            &mut encoder,
            &scene_frame,
            renderer.occluder_layout(),
        );
        if let Some(splats) = splats.as_deref_mut() {
            renderer.prepare(device, queue, &mut encoder, splats, &frame);
        }
        target.start(device, [camera.width, camera.height]);
        let draw = ViewportDraw {
            renderer,
            splats: splats.as_deref(),
            scene,
            grid: None,
        };
        draw.paint(&mut encoder, target);
        let texture = target.texture().expect("started above");
        let texel = texel_bytes(self.format);
        let readback = &mut self.slots[slot].readback;
        readback.copy_texture_rows(&mut encoder, texture, [camera.width, camera.height], texel);
        queue.submit([encoder.finish()]);
        readback.start();
        padded_row(camera.width, texel) / texel
    }

    /// A read-back view, decoded.
    fn decode(&self, view: usize, row: u32, bytes: &[u8]) -> ViewImage {
        let camera = &self.cameras[view];
        let (w, h) = (camera.width, camera.height);
        let texel = texel_bytes(self.format) as usize;
        let at = |x: u32, y: u32| {
            let i = (y * row + x) as usize * texel;
            &bytes[i..i + texel]
        };
        match self.output {
            ViewOutput::Depth => {
                let n = (w * h) as usize;
                let mut map = ViewDepth {
                    width: w,
                    height: h,
                    weighted: Vec::with_capacity(n),
                    alpha: Vec::with_capacity(n),
                };
                for y in 0..h {
                    for x in 0..w {
                        let (weighted, alpha) = depth_texel(self.format, at(x, y));
                        map.weighted.push(weighted);
                        map.alpha.push(alpha);
                    }
                }
                ViewImage::Depth(map)
            }
            ViewOutput::Color => {
                let mut pixels = Vec::with_capacity((w * h) as usize);
                for y in 0..h {
                    for x in 0..w {
                        pixels.push(linear_color(self.format, at(x, y)));
                    }
                }
                ViewImage::Color(ColorView {
                    width: w,
                    height: h,
                    pixels,
                })
            }
            ViewOutput::Shown { .. } => {
                let background = match &self.drawing {
                    Drawing::Shown { background, .. } => *background,
                    Drawing::Splats { .. } => None,
                };
                let mut pixels = Vec::with_capacity((w * h) as usize);
                for y in 0..h {
                    // The gradient's color at the row's middle.
                    let under = background.map(|[bottom, top]| {
                        let t = (y as f32 + 0.5) / h as f32;
                        std::array::from_fn(|k| top[k] + (bottom[k] - top[k]) * t)
                    });
                    for x in 0..w {
                        pixels.push(shown_texel(at(x, y), under));
                    }
                }
                ViewImage::Shown(ShownView {
                    width: w,
                    height: h,
                    pixels,
                })
            }
        }
    }

    /// The views read back since the last call, with their camera's index
    /// (so they needn't all be held at once).
    pub fn take_finished(&mut self) -> Vec<(usize, ViewImage)> {
        self.images
            .iter_mut()
            .enumerate()
            .filter_map(|(i, m)| m.take().map(|m| (i, m)))
            .collect()
    }
}

/// The splats' and the scene's frames of `scene` seen from `camera`.
fn seen_from(scene: &ShownScene<'_>, camera: ViewCamera) -> (FrameParams, SceneFrame) {
    let viewport_px = [camera.width as f32, camera.height as f32];
    let frame = FrameParams {
        view: camera.view,
        proj: camera.proj,
        viewport_px,
        ..scene.frame.clone()
    };
    let scene_frame = SceneFrame {
        view: camera.view,
        proj: camera.proj,
        viewport_px,
        ..scene.scene_frame.clone()
    };
    (frame, scene_frame)
}

/// Bytes per texel of the formats views are drawn into.
fn texel_bytes(format: wgpu::TextureFormat) -> u32 {
    match format {
        wgpu::TextureFormat::Rg32Float | wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    }
}

/// A texel of an `Rg32Float` or `Rgba16Float` depth target: the
/// coverage-weighted depth and the coverage (its first two channels).
fn depth_texel(format: wgpu::TextureFormat, texel: &[u8]) -> (f32, f32) {
    if format == wgpu::TextureFormat::Rg32Float {
        let f = |k: usize| f32::from_le_bytes(texel[k..k + 4].try_into().unwrap());
        (f(0), f(4))
    } else {
        let f = |k: usize| half::f16::from_le_bytes(texel[k..k + 2].try_into().unwrap()).to_f32();
        (f(0), f(2))
    }
}

/// A texel of an 8-bit RGBA or BGRA target, or an `Rgba16Float` one, as
/// linear color premultiplied by coverage, and the coverage.
fn linear_color(format: wgpu::TextureFormat, b: &[u8]) -> [f32; 4] {
    use wgpu::TextureFormat as F;
    let byte = |k: usize| f32::from(b[k]) / 255.0;
    let half = |k: usize| half::f16::from_le_bytes([b[2 * k], b[2 * k + 1]]).to_f32();
    let [r, g, bl, alpha] = match format {
        F::Rgba16Float => [half(0), half(1), half(2), half(3).clamp(0.0, 1.0)],
        F::Bgra8Unorm | F::Bgra8UnormSrgb => [byte(2), byte(1), byte(0), byte(3)],
        _ => [byte(0), byte(1), byte(2), byte(3)],
    };
    let encoded = [r, g, bl];
    let [r, g, b] = if format.is_srgb() {
        // The shader blended linear colors; the target stored them encoded.
        encoded.map(srgb_to_linear)
    } else if alpha > 0.0 {
        // The shader blended the splats' sRGB-encoded colors as they are
        // (clamped as an 8-bit target does: exposure can pass 1).
        encoded.map(|c| (c / alpha).clamp(0.0, 1.0).powf(2.2) * alpha)
    } else {
        [0.0; 3]
    };
    [r, g, b, alpha]
}

/// A texel of the viewport's `Rgba16Float` target (colors sRGB-encoded,
/// premultiplied by coverage, [`ViewportTarget::texture`]) as 8-bit sRGB
/// with straight alpha: over `under` (the background's color there,
/// opaque) if given, else with the coverage as its alpha. As
/// `target.wgsl` puts it on the window, colors are clamped to 0–1, and the
/// background is blended under them encoded.
fn shown_texel(texel: &[u8], under: Option<[f32; 3]>) -> [u8; 4] {
    let half = |k: usize| half::f16::from_le_bytes([texel[2 * k], texel[2 * k + 1]]).to_f32();
    let alpha = half(3).clamp(0.0, 1.0);
    let color = |k: usize| {
        if alpha > 0.0 {
            (half(k) / alpha).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let byte = |v: f32| (v * 255.0).round() as u8;
    match under {
        Some(under) => {
            let rgb: [u8; 3] =
                std::array::from_fn(|k| byte(color(k) * alpha + under[k] * (1.0 - alpha)));
            [rgb[0], rgb[1], rgb[2], 255]
        }
        None => [byte(color(0)), byte(color(1)), byte(color(2)), byte(alpha)],
    }
}

#[cfg(test)]
mod tests {
    use glam::{DQuat, DVec2, DVec3, Mat4, Quat, Vec3};
    use gw_core::capture::depth::{self, RenderCamera, ViewRender};
    use gw_core::capture::{Capture, Distortion, Lens, LensModel, Pose, View};
    use gw_core::transform::Trs;
    use gw_core::{SplatCloud, SplatState};

    use super::*;
    use crate::LayerParams;
    use crate::radix_sort::tests::device;

    /// Steps `job` until every view is in; the views in the cameras' order.
    fn run(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        mut job: ViewRenders,
    ) -> Vec<ViewImage> {
        let mut images = Vec::new();
        loop {
            let done = job.step(device, queue, renderer, splats, frame);
            images.extend(job.take_finished());
            if done {
                break;
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        images.sort_by_key(|(i, _)| *i);
        images.into_iter().map(|(_, image)| image).collect()
    }

    fn depth_of(image: ViewImage) -> ViewDepth {
        image.into_depth().expect("a depth view")
    }

    /// An opaque red wall 2 units along +X, much wider than it is far.
    fn red_wall() -> SplatCloud {
        let mut wall = SplatCloud::with_capacity(0, 0);
        for i in 0..=60 {
            for j in 0..=60 {
                let (y, z) = (i as f32 * 0.2 - 6.0, j as f32 * 0.2 - 6.0);
                wall.positions.push([2.0, y, z]);
                wall.scales.push([0.01f32.ln(), 0.2f32.ln(), 0.2f32.ln()]);
                wall.rotations.push([1.0, 0.0, 0.0, 0.0]);
                wall.opacities.push(8.0);
                // 0.5 + C0 × dc = (1, 0, 0).
                let c = 0.5 / gw_core::encoding::SH_C0;
                wall.sh_dc.push([c, -c, -c]);
            }
        }
        wall
    }

    #[test]
    fn color_views_see_the_wall_they_face_in_linear_color() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let wall = red_wall();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            crate::ViewportTarget::FORMAT,
        ] {
            let renderer = SplatRenderer::new(&device, format);
            let mut splats = renderer.upload(&device, &queue, &wall).unwrap();
            let n = wall.len();
            splats.write_state(
                &queue,
                &vec![SplatState::default(); n],
                &vec![0; n],
                &[0..n],
            );
            // Toward the wall and away from it, of two sizes (one not a
            // whole row of texels wide).
            let cameras = vec![
                ViewCamera::look_to(Vec3::ZERO, Vec3::X, Vec3::Y, 1.5, 64, 48),
                ViewCamera::look_to(Vec3::ZERO, Vec3::NEG_X, Vec3::Y, 1.5, 70, 30),
            ];
            let job = ViewRenders::new(&device, &renderer, cameras, ViewOutput::Color, 1).unwrap();
            let views: Vec<ColorView> = run(&device, &queue, &renderer, &mut splats, &frame(), job)
                .into_iter()
                .map(|v| v.into_color().unwrap())
                .collect();
            assert_eq!([views[0].width, views[0].height], [64, 48]);
            assert_eq!([views[1].width, views[1].height], [70, 30]);
            let [r, g, b, a] = views[0].pixel(32, 24);
            assert!(
                (r - 1.0).abs() < 0.05 && g < 0.02 && b < 0.02 && a > 0.98,
                "{format:?}: {:?}",
                views[0].pixel(32, 24)
            );
            assert!(views[1].pixels.iter().all(|p| p[3] == 0.0), "{format:?}");
        }
    }

    #[test]
    fn views_too_large_or_empty_are_refused() {
        let Some((device, _queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let largest = device.limits().max_texture_dimension_2d;
        for size in [[0, 10], [largest + 1, 10]] {
            let camera = ViewCamera::look_to(Vec3::ZERO, Vec3::X, Vec3::Y, 1.0, size[0], size[1]);
            let job = ViewRenders::new(&device, &renderer, vec![camera], ViewOutput::Depth, 1);
            assert!(job.is_err(), "{size:?}");
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgb10a2Unorm);
        let camera = ViewCamera::look_to(Vec3::ZERO, Vec3::X, Vec3::Y, 1.0, 8, 8);
        assert!(ViewRenders::new(&device, &renderer, vec![camera], ViewOutput::Color, 1).is_err());
    }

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

    /// The scene as shown: the red wall where it's seen, and where it
    /// isn't, the background's gradient, or nothing where that's left out.
    #[test]
    fn shown_views_draw_the_scene_over_its_background() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let wall = red_wall();
        let renderer = SplatRenderer::new(&device, ViewportTarget::FORMAT);
        let mut splats = renderer.upload(&device, &queue, &wall).unwrap();
        let n = wall.len();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        let mut scene = SceneRenderer::new(&device, &queue, ViewportTarget::FORMAT);
        let scene_frame = SceneFrame {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            draws: Vec::new(),
            lighting: crate::Lighting {
                background_color: [0.2; 3],
                background_top: [0.6; 3],
                ..Default::default()
            },
            pick: None,
            highlights: Vec::new(),
            selection_color: crate::DEFAULT_SELECTION_COLOR,
            depth_range: None,
            geometry: Default::default(),
        };
        let cameras = vec![
            ViewCamera::look_to(Vec3::ZERO, Vec3::X, Vec3::Y, 1.5, 64, 48),
            ViewCamera::look_to(Vec3::ZERO, Vec3::NEG_X, Vec3::Y, 1.5, 70, 30),
        ];
        for transparent in [false, true] {
            let output = ViewOutput::Shown { transparent };
            let mut job = ViewRenders::new(&device, &renderer, cameras.clone(), output, 2).unwrap();
            let mut views = Vec::new();
            loop {
                let shown = ShownScene {
                    renderer: &renderer,
                    splats: Some(&mut splats),
                    scene: &mut scene,
                    frame: &frame(),
                    scene_frame: &scene_frame,
                };
                let done = job.step_shown(&device, &queue, shown);
                views.extend(job.take_finished());
                if done {
                    break;
                }
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
            views.sort_by_key(|(i, _)| *i);
            let views: Vec<ShownView> = views
                .into_iter()
                .map(|(_, v)| v.into_shown().unwrap())
                .collect();
            assert_eq!([views[0].width, views[0].height], [64, 48]);
            assert_eq!([views[1].width, views[1].height], [70, 30]);
            let [r, g, b, a] = views[0].pixel(32, 24);
            assert!(r > 250 && g < 5 && b < 5 && a > 250, "{:?}", [r, g, b, a]);
            let (top, bottom) = (views[1].pixel(35, 0), views[1].pixel(35, 29));
            if transparent {
                assert!(views[1].pixels.iter().all(|p| p[3] == 0));
            } else {
                // At the rows' middles: 0.6 + (0.2 − 0.6) × 0.5/30, and
                // 0.6 + (0.2 − 0.6) × 29.5/30.
                assert!(top[0].abs_diff(151) <= 1 && top[3] == 255, "{top:?}");
                assert!(
                    bottom[0].abs_diff(53) <= 1 && bottom[3] == 255,
                    "{bottom:?}"
                );
            }
        }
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
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: false,
            selection_color: crate::DEFAULT_SELECTION_COLOR,
            only_selected: false,
            rings: false,
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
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
            // Half floats round each blend, and GPUs round them differently:
            // AMD's RADV comes out up to 0.35 % off across the wall.
            let tolerance = if format == wgpu::TextureFormat::Rgba16Float {
                0.005
            } else {
                0.003
            };
            let (capture, view) = capture(lens.clone());
            let render: ViewRender = depth::view_render(&capture, &view, 200);
            let job = ViewRenders::with_format(
                &device,
                &renderer,
                vec![render.camera.view_camera(trs.matrix())],
                ViewOutput::Depth,
                2,
                format,
            )
            .unwrap();
            let rendered = run(&device, &queue, &renderer, &mut splats, &frame, job);
            let map = render.finish(depth_of(rendered.into_iter().next().unwrap()));
            let (mut checked, mut holes) = (0, 0);
            // Every third pixel, away from the edges.
            let every_third = |n: u32| (2..n - 2).step_by(3);
            let pixels =
                every_third(map.height).flat_map(|y| every_third(map.width).map(move |x| (x, y)));
            for (x, y) in pixels {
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
                        (got - z).abs() < tolerance * z,
                        "{format:?} {:?} at {x}, {y}: {got} vs {z}",
                        lens.model
                    );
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
        let capture = gw_io::capture::read_capture(capture_path.as_ref(), progress.span(0.0, 1.0))
            .unwrap()
            .0;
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
        let cameras = renders
            .iter()
            .map(|r| r.camera.view_camera(Mat4::IDENTITY))
            .collect();
        let start = std::time::Instant::now();
        let job = ViewRenders::new(&device, &renderer, cameras, ViewOutput::Depth, 4).unwrap();
        let maps: Vec<ViewDepth> = run(&device, &queue, &renderer, &mut splats, &frame(), job)
            .into_iter()
            .map(depth_of)
            .collect();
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

    /// Meshes a real scene with and without its capture's views and compares
    /// both with a reference mesh (e.g. photogrammetry from the same photos):
    /// `GAUSSWERK_TEST_PROJECT=<.gwproj> [GAUSSWERK_TEST_LAYER=house]` (or
    /// `GAUSSWERK_TEST_SPLATS=<file>`) `GAUSSWERK_TEST_CAPTURE=<dataset>
    /// [GAUSSWERK_TEST_REFERENCE=<mesh>] [GAUSSWERK_TEST_CELLS=512]
    /// [GAUSSWERK_TEST_OUT=<dir>] cargo test --release -p gw-render --
    /// --ignored --nocapture real_mesh_with_views`. Distances are from each
    /// mesh's vertices to the nearest reference vertex, and back (reference
    /// vertices within the mesh's bounds), cut off at 0.5 scene units.
    #[test]
    #[ignore = "needs GAUSSWERK_TEST_PROJECT or _SPLATS, and GAUSSWERK_TEST_CAPTURE"]
    #[expect(
        clippy::too_many_lines,
        reason = "a real-scene test, its steps in order"
    )]
    fn real_mesh_with_views() {
        use gw_core::Document;
        use gw_core::capture::depth::{ViewMap, ViewMaps};
        use gw_core::progress::Progress;
        use gw_op_meshing::{Cells, EmptySpace, MeshSettings, MeshSource, SplatMesh};

        let var = |name: &str| std::env::var(name).ok();
        let capture_path = var("GAUSSWERK_TEST_CAPTURE").expect("set GAUSSWERK_TEST_CAPTURE");
        let cells: usize = var("GAUSSWERK_TEST_CELLS").map_or(512, |v| v.parse().unwrap());
        let Some((device, queue)) = device() else {
            panic!("no GPU adapter");
        };
        let start = std::time::Instant::now();
        let (mut doc, layer) = if let Some(path) = var("GAUSSWERK_TEST_PROJECT") {
            let data = std::fs::read(&path).unwrap();
            let project = gw_io::project::read_project(&data).unwrap();
            let mut doc = project.document;
            let name = var("GAUSSWERK_TEST_LAYER").unwrap_or_else(|| "house".into());
            let layer = doc
                .layers()
                .iter()
                .position(|l| l.name == name && !l.removed)
                .unwrap_or_else(|| panic!("no layer {name}"));
            for i in 0..doc.layers().len() {
                doc.layer_mut(i).visible = i == layer;
            }
            (doc, layer)
        } else {
            let path = var("GAUSSWERK_TEST_SPLATS").expect("set _PROJECT or _SPLATS");
            let data = std::fs::read(&path).unwrap();
            let cloud = match gw_io::read_file(&path, &data, &|_| None).unwrap() {
                gw_io::Content::Splats(s) => s.cloud,
                _ => panic!("not a splat file"),
            };
            (Document::new(cloud, "splats"), 0)
        };
        let progress = Progress::default();
        let capture = gw_io::capture::read_capture(capture_path.as_ref(), progress.span(0.0, 1.0))
            .unwrap()
            .0;
        let centers = gw_core::capture::layer_centers(&doc, layer, 4_000_000);
        eprintln!(
            "layer {:?}: {} splats; capture {} views, alignment {:?}; read in {:.1?}",
            doc.layers()[layer].name,
            doc.layer_of()
                .iter()
                .filter(|&&l| l as usize == layer)
                .count(),
            capture.views.len(),
            capture.alignment(&centers),
            start.elapsed()
        );
        drop(centers);
        doc.layer_mut(layer).capture = Some(gw_core::capture::CaptureRef::new(capture));
        let capture = doc.layers()[layer].capture.clone().unwrap();

        let settings = MeshSettings {
            cells: Cells::Count(cells),
            ..MeshSettings::default()
        };
        let mut source = MeshSource::gather(&doc).unwrap();
        let cell = source.cell(&settings).unwrap();
        let mesh = |source: &MeshSource| -> (SplatMesh, std::time::Duration) {
            let start = std::time::Instant::now();
            let m = source
                .mesh(
                    &settings,
                    EmptySpace::Outside,
                    Progress::default().span(0.0, 1.0),
                )
                .unwrap()
                .unwrap();
            (m, start.elapsed())
        };
        let (plain, plain_time) = mesh(&source);
        eprintln!(
            "opacity field: {} triangles in {plain_time:.1?} (cell {cell:.4})",
            plain.indices.len() / 3
        );

        // The views, as the app renders them for meshing.
        let start = std::time::Instant::now();
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, doc.splats()).unwrap();
        let n = doc.splats().len();
        splats.write_state(&queue, doc.states(), doc.layer_of(), &[0..n]);
        // No Mip filter, as the app renders views for meshing.
        let mut frame = frame();
        frame.layers = doc
            .layers()
            .iter()
            .map(|l| LayerParams {
                model: l.transform.matrix(),
                visible: l.is_shown(),
                crop: l.crop.clone(),
                ..Default::default()
            })
            .collect();
        let world_from_layer = doc.layers()[layer].transform.matrix();
        let scale = doc.layers()[layer].transform.scale.abs().element_sum() / 3.0;
        let sizes = depth::map_sizes(&capture, cell / scale);
        let renders: Vec<ViewRender> = capture
            .views
            .iter()
            .zip(&sizes)
            .map(|(v, &s)| depth::view_render(&capture, v, s))
            .collect();
        let cameras = renders
            .iter()
            .map(|r| r.camera.view_camera(world_from_layer))
            .collect();
        let mut job = ViewRenders::new(&device, &renderer, cameras, ViewOutput::Depth, 8).unwrap();
        let mut maps: Vec<Option<ViewMap>> = vec![None; renders.len()];
        loop {
            let done = job.step(&device, &queue, &renderer, &mut splats, &frame);
            for (i, rendered) in job.take_finished() {
                let rendered = depth_of(rendered);
                maps[i] = Some(ViewMap::new(&renders[i], capture.views[i].pose, rendered));
            }
            if done {
                break;
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        drop(splats);
        assert!(maps.iter().all(Option::is_some), "every view rendered");
        let maps = ViewMaps {
            world_from_layer,
            views: maps.into_iter().flatten().collect(),
            priors_dropped: 0,
            normals_dropped: 0,
            view_indices: Vec::new(),
        };
        let pixels: usize = maps.views.iter().map(|m| m.depth.len()).sum();
        let solid: usize = maps.views.iter().map(|m| m.solid_pixels()).sum();
        let mut sorted = sizes.clone();
        sorted.sort_unstable();
        eprintln!(
            "rendered {} views ({} px median side, {pixels} px, {solid} surface) in {:.1?}",
            maps.views.len(),
            sorted[sorted.len() / 2],
            start.elapsed()
        );
        source.views = Some(maps);
        let (seen, seen_time) = mesh(&source);
        eprintln!(
            "with views: {} triangles in {seen_time:.1?}, {} floater cells carved",
            seen.indices.len() / 3,
            seen.floaters
        );

        // And with the depth priors where the splats are thin.
        let mut maps: Vec<Option<ViewMap>> = source
            .views
            .take()
            .unwrap()
            .views
            .into_iter()
            .map(Some)
            .collect();
        let start = std::time::Instant::now();
        let kinds = |depth, normals| gw_io::capture::PriorKinds { depth, normals };
        let dropped = gw_io::capture::add_priors(
            &capture,
            &mut maps,
            kinds(true, false),
            Progress::default().span(0.0, 1.0),
        )
        .unwrap()
        .depth;
        let maps = ViewMaps {
            world_from_layer,
            views: maps.into_iter().flatten().collect(),
            priors_dropped: dropped,
            normals_dropped: 0,
            view_indices: Vec::new(),
        };
        let prior_pixels: usize = maps.views.iter().map(|m| m.prior.len()).sum();
        let mut errors: Vec<f32> = maps
            .views
            .iter()
            .filter(|m| !m.prior.is_empty())
            .map(|m| m.prior_error)
            .collect();
        errors.sort_by(f32::total_cmp);
        eprintln!(
            "priors: {prior_pixels} px from {} views ({dropped} dropped), refit error median \
             {:.2} %, 90th percentile {:.2} %, in {:.1?}",
            errors.len(),
            100.0 * errors.get(errors.len() / 2).copied().unwrap_or(0.0),
            100.0 * errors.get(errors.len() * 9 / 10).copied().unwrap_or(0.0),
            start.elapsed()
        );
        source.views = Some(maps);
        let (prior, prior_time) = mesh(&source);
        eprintln!(
            "with views and priors: {} triangles in {prior_time:.1?}, {} floater cells carved",
            prior.indices.len() / 3,
            prior.floaters
        );

        // And with the normal priors too.
        let mut views = source.views.take().unwrap();
        let mut maps: Vec<Option<ViewMap>> = views.views.drain(..).map(Some).collect();
        let start = std::time::Instant::now();
        views.normals_dropped = gw_io::capture::add_priors(
            &capture,
            &mut maps,
            kinds(false, true),
            Progress::default().span(0.0, 1.0),
        )
        .unwrap()
        .normals;
        views.views = maps.into_iter().flatten().collect();
        let with_normals = views.views.iter().filter(|m| !m.normals.is_empty()).count();
        eprintln!(
            "normal priors: {with_normals} views ({} dropped) in {:.1?}",
            views.normals_dropped,
            start.elapsed()
        );
        source.views = Some(views);
        let (normals, normals_time) = mesh(&source);
        eprintln!(
            "with views, priors and normals: {} triangles in {normals_time:.1?}",
            normals.indices.len() / 3,
        );
        drop(source);
        let results = [
            ("opacity field", "opacity", plain),
            ("with views", "views", seen),
            ("views + priors", "priors", prior),
            ("+ normals", "normals", normals),
        ];

        if let Some(path) = var("GAUSSWERK_TEST_REFERENCE") {
            let data = std::fs::read(&path).unwrap();
            let scene = match gw_io::read_file(&path, &data, &|_| None).unwrap() {
                gw_io::Content::Mesh(scene) => scene,
                _ => panic!("not a mesh"),
            };
            drop(data);
            let flat = gw_core::layer::flatten_meshes(&Document::with_layer(gw_core::Layer::mesh(
                "reference",
                scene,
            )));
            let mut reference: Vec<Vec3> = flat.positions.iter().map(|&p| Vec3::from(p)).collect();
            drop(flat);
            // Photogrammetry exports often have other axes (Z up vs the
            // capture's Y down): turn the reference by whichever of the 24
            // axis rotations fits the mesh best.
            {
                let points: Vec<Vec3> = results[1]
                    .2
                    .positions
                    .iter()
                    .map(|&p| Vec3::from(p))
                    .collect();
                let index = PointIndex::new(&points, 0.5);
                let stride = (reference.len() / 20_000).max(1);
                let sample: Vec<Vec3> = reference.iter().step_by(stride).copied().collect();
                let best = axis_rotations()
                    .into_iter()
                    .map(|r| {
                        let turned: Vec<Vec3> = sample.iter().map(|&p| r * p).collect();
                        let mut d = index.distances(&turned);
                        d.sort_by(f32::total_cmp);
                        (d[d.len() / 2], r)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap();
                eprintln!("reference turned by {:?} (median {:.4})", best.1, best.0);
                for p in &mut reference {
                    *p = best.1 * *p;
                }
            }
            let index = PointIndex::new(&reference, 0.5);
            for (name, _, m) in &results {
                // Points on the triangles (simplified meshes have big flat
                // ones), every ~2 cm.
                let points = surface_points(&m.positions, &m.indices, 0.02);
                let to_ref = index.distances(&points);
                // Where the reference has nothing near, the mesh isn't judged.
                let near: Vec<f32> = to_ref.iter().copied().filter(|&d| d < 0.5).collect();
                let back = PointIndex::new(&points, 0.5).distances(&reference);
                eprintln!(
                    "{name}: mesh → reference {} ({:.0} % of the mesh is near it)",
                    stats(near),
                    100.0 * to_ref.iter().filter(|&&d| d < 0.5).count() as f32
                        / to_ref.len() as f32
                );
                eprintln!("{name}: reference → mesh {}", stats(back));
            }
        }
        if let Some(dir) = var("GAUSSWERK_TEST_OUT") {
            std::fs::create_dir_all(&dir).unwrap();
            for (_, name, m) in results {
                let mut primitive = gw_core::mesh::Primitive::new(
                    m.positions,
                    None,
                    m.indices,
                    gw_core::mesh::Material::default().into(),
                );
                primitive.colors = Some(m.colors);
                let scene = gw_core::mesh::MeshScene::single(gw_core::mesh::Mesh::new(
                    name,
                    vec![primitive],
                ));
                let flat = gw_core::layer::flatten_meshes(&Document::with_layer(
                    gw_core::Layer::mesh(name, scene),
                ));
                let path = std::path::Path::new(&dir).join(format!("mesh_{name}_{cells}.ply"));
                let mut out = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
                gw_io::mesh::write_mesh(gw_io::mesh::MeshFormat::Ply, &flat, &mut out).unwrap();
                eprintln!("wrote {}", path.display());
            }
        }
    }

    /// Draws meshes (e.g. `real_mesh_with_views`'s) as a capture photo's
    /// camera sees them, moved back: `GAUSSWERK_TEST_MESHES=<a.ply;b.ply>
    /// GAUSSWERK_TEST_CAPTURE=<dataset> GAUSSWERK_TEST_VIEW=<image name>
    /// [GAUSSWERK_TEST_BACK=0] [GAUSSWERK_TEST_PROJECT=<gwproj>
    /// GAUSSWERK_TEST_LAYER=house] GAUSSWERK_TEST_OUT=<dir>`. The project's
    /// layer gives the capture's transform.
    #[test]
    #[ignore = "needs GAUSSWERK_TEST_MESHES, _CAPTURE, _VIEW and _OUT"]
    fn real_mesh_shots() {
        let var = |name: &str| std::env::var(name).ok();
        let meshes = var("GAUSSWERK_TEST_MESHES").expect("set GAUSSWERK_TEST_MESHES");
        let capture_path = var("GAUSSWERK_TEST_CAPTURE").expect("set GAUSSWERK_TEST_CAPTURE");
        let name = var("GAUSSWERK_TEST_VIEW").expect("set GAUSSWERK_TEST_VIEW");
        let dir = var("GAUSSWERK_TEST_OUT").expect("set GAUSSWERK_TEST_OUT");
        let back: f64 = var("GAUSSWERK_TEST_BACK").map_or(0.0, |v| v.parse().unwrap());
        let world_from_layer = test_layer_transform();
        let progress = gw_core::progress::Progress::default();
        let capture = gw_io::capture::read_capture(capture_path.as_ref(), progress.span(0.0, 1.0))
            .unwrap()
            .0;
        let view = capture
            .views
            .iter()
            .find(|v| v.name.ends_with(&name))
            .unwrap_or_else(|| panic!("no view {name}"));
        let camera = depth::view_render(&capture, view, 960).camera;
        std::fs::create_dir_all(&dir).unwrap();
        for path in meshes.split(';') {
            let flat = read_flat_mesh(path);
            let image = shade_mesh(&flat, &camera, world_from_layer.inverse(), back);
            // Named after the mesh's folder and file.
            let path = std::path::Path::new(path);
            let folder = path
                .parent()
                .and_then(|p| p.file_name())
                .unwrap_or_default();
            let stem = path.file_stem().unwrap();
            let out = std::path::Path::new(&dir).join(format!(
                "{}_{}_{name}_{back}.png",
                folder.to_string_lossy(),
                stem.to_string_lossy()
            ));
            image.save(&out).unwrap();
            eprintln!("wrote {}", out.display());
        }
    }

    /// Where mesh `b` has surface that mesh `a` lacks:
    /// `GAUSSWERK_TEST_MESHES=<a.ply;b.ply> GAUSSWERK_TEST_CAPTURE=<dataset>
    /// [GAUSSWERK_TEST_PROJECT=<gwproj> GAUSSWERK_TEST_LAYER=house]
    /// [GAUSSWERK_TEST_DIFF=0.15]`. Points on `b` further than the
    /// threshold (world units) from `a`, in 0.5-unit clusters, the largest
    /// first, each with the capture view that sees it best (for
    /// `real_mesh_shots`).
    #[test]
    #[ignore = "needs GAUSSWERK_TEST_MESHES and _CAPTURE"]
    fn real_mesh_diff() {
        let var = |name: &str| std::env::var(name).ok();
        let meshes = var("GAUSSWERK_TEST_MESHES").expect("set GAUSSWERK_TEST_MESHES");
        let capture_path = var("GAUSSWERK_TEST_CAPTURE").expect("set GAUSSWERK_TEST_CAPTURE");
        let threshold: f32 = var("GAUSSWERK_TEST_DIFF").map_or(0.15, |v| v.parse().unwrap());
        let (a, b) = meshes.split_once(';').expect("two meshes");
        let (a, b) = (read_flat_mesh(a), read_flat_mesh(b));
        let spacing = 0.02;
        let on_a = surface_points(&a.positions, &a.indices, spacing);
        let on_b = surface_points(&b.positions, &b.indices, spacing);
        // Distances are capped at the index's reach.
        let d = PointIndex::new(&on_a, 2.0 * threshold).distances(&on_b);
        let extra: Vec<Vec3> = on_b
            .iter()
            .zip(&d)
            .filter(|&(_, &d)| d > threshold)
            .map(|(&p, _)| p)
            .collect();
        eprintln!(
            "{} of {} points on b ({:.1} %, ~{:.1} square units) are over {threshold} from a",
            extra.len(),
            on_b.len(),
            100.0 * extra.len() as f32 / on_b.len().max(1) as f32,
            extra.len() as f32 * spacing * spacing
        );
        let mut clusters: std::collections::HashMap<glam::IVec3, (usize, Vec3)> =
            Default::default();
        for &p in &extra {
            let c = clusters
                .entry((p / 0.5).floor().as_ivec3())
                .or_insert((0, Vec3::ZERO));
            c.0 += 1;
            c.1 += p;
        }
        let mut clusters: Vec<(usize, Vec3)> = clusters
            .into_values()
            .map(|(n, sum)| (n, sum / n as f32))
            .collect();
        clusters.sort_by_key(|c| std::cmp::Reverse(c.0));
        let progress = gw_core::progress::Progress::default();
        let capture = gw_io::capture::read_capture(capture_path.as_ref(), progress.span(0.0, 1.0))
            .unwrap()
            .0;
        let layer_from_world = test_layer_transform().inverse();
        for &(n, center) in clusters.iter().take(12) {
            // The nearest view that has the cluster well inside its frame.
            let p = layer_from_world.transform_point3(center).as_dvec3();
            let best = capture
                .views
                .iter()
                .filter_map(|v| {
                    let c = v.pose.to_camera(p);
                    let lens = capture.lens(v);
                    let px = lens.project(c).filter(|_| c.z > 0.0)?;
                    let size = glam::DVec2::new(lens.width as f64, lens.height as f64);
                    let off = ((px / size) - 0.5).abs().max_element();
                    (off < 0.35).then_some((c.z * (1.0 + 2.0 * off), &v.name))
                })
                .min_by(|x, y| x.0.total_cmp(&y.0));
            eprintln!(
                "{n:>8} points (~{:.2} sq) around {center:.2}: {}",
                n as f32 * spacing * spacing,
                best.map_or("no view".into(), |(z, name)| format!("{name} at {z:.2}"))
            );
        }
    }

    /// The transform of the project's layer (`GAUSSWERK_TEST_PROJECT`,
    /// `GAUSSWERK_TEST_LAYER`, default "house"), or the identity.
    fn test_layer_transform() -> Mat4 {
        let var = |name: &str| std::env::var(name).ok();
        let Some(path) = var("GAUSSWERK_TEST_PROJECT") else {
            return Mat4::IDENTITY;
        };
        let project = gw_io::project::read_project(&std::fs::read(&path).unwrap()).unwrap();
        let layer = var("GAUSSWERK_TEST_LAYER").unwrap_or_else(|| "house".into());
        project
            .document
            .layers()
            .iter()
            .find(|l| l.name == layer && !l.removed)
            .unwrap_or_else(|| panic!("no layer {layer}"))
            .transform
            .matrix()
    }

    fn read_flat_mesh(path: &str) -> gw_core::mesh::FlatMesh {
        let data = std::fs::read(path).unwrap();
        let gw_io::Content::Mesh(scene) = gw_io::read_file(path, &data, &|_| None).unwrap() else {
            panic!("not a mesh: {path}");
        };
        gw_core::layer::flatten_meshes(&gw_core::Document::with_layer(gw_core::Layer::mesh(
            "mesh", scene,
        )))
    }

    /// A mesh drawn from `camera` on the CPU: vertex colors (sRGB), shaded by
    /// how squarely each triangle faces the camera, which is moved `back`
    /// (layer units) behind where it is.
    fn shade_mesh(
        m: &gw_core::mesh::FlatMesh,
        camera: &RenderCamera,
        layer_from_world: Mat4,
        back: f64,
    ) -> image::RgbImage {
        let (w, h) = (camera.width as usize, camera.height as usize);
        let to_camera = |p: [f32; 3]| {
            let layer = layer_from_world.transform_point3(Vec3::from(p)).as_dvec3();
            camera.pose.to_camera(layer) + DVec3::new(0.0, 0.0, back)
        };
        let projected: Vec<DVec3> = m
            .positions
            .iter()
            .map(|&p| {
                let c = to_camera(p);
                let xy = camera.focal * c.truncate() / c.z + camera.center;
                DVec3::new(xy.x, xy.y, c.z)
            })
            .collect();
        let mut depth = vec![f64::INFINITY; w * h];
        let mut image = image::RgbImage::from_pixel(w as u32, h as u32, image::Rgb([40, 40, 48]));
        let to_srgb = |v: f32| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
        for t in m.indices.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| projected[i as usize]);
            if a.z < 0.05 || b.z < 0.05 || c.z < 0.05 {
                continue;
            }
            let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            if area.abs() < 1e-12 {
                continue;
            }
            // Facing from the camera-space normal.
            let world = t.map(|i| to_camera(m.positions[i as usize]));
            let n = (world[1] - world[0])
                .cross(world[2] - world[0])
                .normalize_or_zero();
            let facing = n.dot(world[0].normalize_or_zero()).abs() as f32;
            let color = m.colors[t[0] as usize];
            let shade = 0.35 + 0.65 * facing;
            let rgb = image::Rgb([0, 1, 2].map(|k| to_srgb(color[k] * shade)));
            let x0 = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
            let y0 = a.y.min(b.y).min(c.y).floor().max(0.0) as usize;
            let x1 = (a.x.max(b.x).max(c.x).ceil() as i64).clamp(0, w as i64) as usize;
            let y1 = (a.y.max(b.y).max(c.y).ceil() as i64).clamp(0, h as i64) as usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    let wa = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) / area;
                    let wb = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) / area;
                    let wc = 1.0 - wa - wb;
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                        continue;
                    }
                    let z = wa * a.z + wb * b.z + wc * c.z;
                    let i = y * w + x;
                    if z < depth[i] {
                        depth[i] = z;
                        image.put_pixel(x as u32, y as u32, rgb);
                    }
                }
            }
        }
        image
    }

    /// Points spread over a mesh's triangles, about `spacing` apart.
    fn surface_points(positions: &[[f32; 3]], indices: &[u32], spacing: f32) -> Vec<Vec3> {
        let p = |i: u32| Vec3::from(positions[i as usize]);
        let mut out = Vec::new();
        let mut seed = 0x9e37_79b9_u32;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        for t in indices.as_chunks::<3>().0 {
            let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
            let area = 0.5 * (b - a).cross(c - a).length();
            let n = (area / (spacing * spacing)).ceil().max(1.0) as usize;
            for _ in 0..n {
                let (mut u, mut v) = (random(), random());
                if u + v > 1.0 {
                    (u, v) = (1.0 - u, 1.0 - v);
                }
                out.push(a + (b - a) * u + (c - a) * v);
            }
        }
        out
    }
    /// The 24 rotations that map axes onto (signed) axes.
    fn axis_rotations() -> Vec<glam::Mat3> {
        let mut out = Vec::new();
        for perm in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            for signs in 0..8 {
                let col = |k: usize| {
                    let mut v = Vec3::ZERO;
                    v[perm[k]] = if signs & (1 << k) == 0 { 1.0 } else { -1.0 };
                    v
                };
                let m = glam::Mat3::from_cols(col(0), col(1), col(2));
                if m.determinant() > 0.0 {
                    out.push(m);
                }
            }
        }
        out
    }

    /// Mean, median, 95th percentile and share over 0.1 of distances.
    fn stats(mut d: Vec<f32>) -> String {
        if d.is_empty() {
            return "(none)".into();
        }
        d.sort_by(f32::total_cmp);
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        let far = d.iter().filter(|&&v| v > 0.1).count() as f32 / d.len() as f32;
        format!(
            "mean {mean:.4}, median {:.4}, 95 % {:.4}, over 0.1: {:.1} % ({} points)",
            d[d.len() / 2],
            d[d.len() * 95 / 100],
            far * 100.0,
            d.len()
        )
    }

    /// Points sorted by grid cell, for nearest-point queries within `reach`.
    struct PointIndex<'a> {
        points: &'a [Vec3],
        cell: f32,
        /// (cell key, point index), sorted.
        keys: Vec<(u64, u32)>,
    }

    impl<'a> PointIndex<'a> {
        fn key(c: glam::IVec3) -> u64 {
            let k = |v: i32| (v + (1 << 20)) as u64 & 0x1f_ffff;
            k(c.x) | k(c.y) << 21 | k(c.z) << 42
        }

        fn new(points: &'a [Vec3], reach: f32) -> Self {
            let mut keys: Vec<(u64, u32)> = points
                .iter()
                .enumerate()
                .map(|(i, &p)| (Self::key((p / reach).floor().as_ivec3()), i as u32))
                .collect();
            keys.sort_unstable();
            Self {
                points,
                cell: reach,
                keys,
            }
        }

        /// Each query's distance to the nearest point, at most the reach.
        #[expect(clippy::disallowed_methods, reason = "a native test")]
        fn distances(&self, queries: &[Vec3]) -> Vec<f32> {
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            let chunk = queries.len().div_ceil(threads).max(1);
            std::thread::scope(|scope| {
                let handles: Vec<_> = queries
                    .chunks(chunk)
                    .map(|part| {
                        scope.spawn(move || {
                            part.iter().map(|&q| self.nearest(q)).collect::<Vec<f32>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap())
                    .collect()
            })
        }

        fn nearest(&self, q: Vec3) -> f32 {
            let c = (q / self.cell).floor().as_ivec3();
            let mut best = self.cell;
            for d in gw_core::cells::AROUND {
                let key = Self::key(c + d);
                let from = self.keys.partition_point(|&(k, _)| k < key);
                for &(k, i) in &self.keys[from..] {
                    if k != key {
                        break;
                    }
                    best = best.min(self.points[i as usize].distance(q));
                }
            }
            best
        }
    }
}
