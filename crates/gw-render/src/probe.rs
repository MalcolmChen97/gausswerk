//! Capturing an environment map from the splats: what the captured scene
//! looks like from a point (say, where a modeled porch goes), to light meshes
//! there with. The six faces of a cube are drawn with the normal splat
//! pipeline, one per frame (each needs its own depth sort), and read back
//! without waiting; then they're resampled into an equirectangular
//! [`HdrImage`], with a base environment (an HDRI or the default sky) where
//! the splats don't cover the view, usually the sky.

use glam::{Mat3, Vec2, Vec3};
use gw_core::environment::HdrImage;

use crate::readback::Readback;
use crate::splat::{FrameParams, GpuSplats, SplatRenderer};

/// The cube's faces: the direction each looks in, and its up.
const FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::NEG_Z),
    (Vec3::Z, Vec3::Y),
    (Vec3::NEG_Z, Vec3::Y),
];

/// An environment capture in progress; see [`ProbeCapture::step`].
pub struct ProbeCapture {
    center: Vec3,
    size: u32,
    format: wgpu::TextureFormat,
    target: wgpu::Texture,
    readback: Readback,
    /// The faces read back so far (RGBA8 or BGRA8 rows, as `format`).
    faces: Vec<Vec<u8>>,
}

impl ProbeCapture {
    /// A capture of `size` × `size` faces seen from `center` (world
    /// space). `size` × 4 must be a multiple of 256. Fails if the splat
    /// renderer's target format isn't 8-bit RGBA or BGRA.
    pub fn new(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        center: Vec3,
        size: u32,
    ) -> Result<Self, String> {
        use wgpu::TextureFormat as F;
        let format = renderer.target_format();
        if !matches!(
            format,
            F::Rgba8Unorm | F::Rgba8UnormSrgb | F::Bgra8Unorm | F::Bgra8UnormSrgb
        ) {
            return Err(format!("can't capture with the {format:?} viewport format"));
        }
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("environment probe"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Ok(Self {
            center,
            size,
            format,
            target,
            readback: Readback::new(
                device,
                "environment probe readback",
                u64::from(size * size * 4),
            ),
            faces: Vec::new(),
        })
    }

    /// Fraction done (0–1).
    pub fn progress(&self) -> f32 {
        self.faces.len() as f32 / FACES.len() as f32
    }

    /// Call once a frame: draws the next face of `splats` (placed and drawn
    /// as `frame` says, its camera ignored) and submits it, or collects one
    /// that was read back. Returns whether all faces are in.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        if self.readback.busy() {
            if let Some(bytes) = self.readback.poll(device) {
                self.faces.push(bytes);
            }
            return self.faces.len() == FACES.len();
        }
        if self.faces.len() == FACES.len() {
            return true;
        }
        let (dir, up) = FACES[self.faces.len()];
        let face = FrameParams {
            view: glam::camera::rh::view::look_to_mat4(self.center, dir, up),
            proj: glam::camera::rh::proj::directx::perspective(
                std::f32::consts::FRAC_PI_2,
                1.0,
                0.01,
                1000.0,
            ),
            viewport_px: [self.size as f32; 2],
            ..frame.clone()
        };
        // The splats as captured: without contact shadows from the meshes.
        let strength = std::mem::replace(&mut splats.sky_strength, 0.0);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("environment probe"),
        });
        renderer.prepare(device, queue, &mut encoder, splats, &face);
        {
            let view = self.target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("environment probe"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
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
            renderer.paint(&mut pass, splats, None);
        }
        self.readback.copy_texture(&mut encoder, &self.target);
        // Submitted now (not with the frame), so the uniforms written for
        // this face aren't overwritten by the viewport's before they're used.
        queue.submit([encoder.finish()]);
        self.readback.start();
        splats.sky_strength = strength;
        false
    }

    /// The finished capture as an equirectangular image `width` × `width / 2`
    /// in environment directions: `world_to_env` turns world directions into
    /// them (the scene's up axis to +Y). Where the splats don't cover the
    /// view, `base` shows through, turned by `base_world_to_env`.
    pub fn into_image(
        self,
        name: impl Into<String>,
        width: u32,
        world_to_env: Mat3,
        base: &HdrImage,
        base_world_to_env: Mat3,
    ) -> HdrImage {
        let height = (width / 2).max(1);
        let views: Vec<Mat3> = FACES
            .iter()
            .map(|&(dir, up)| {
                Mat3::from_mat4(glam::camera::rh::view::look_to_mat4(Vec3::ZERO, dir, up))
            })
            .collect();
        let env_to_world = world_to_env.transpose();
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let theta = std::f32::consts::PI * (y as f32 + 0.5) / height as f32;
            for x in 0..width {
                let phi = std::f32::consts::TAU * ((x as f32 + 0.5) / width as f32 - 0.5);
                // The inverse of `equirect_uv` in `frame.wgsl`.
                let env = Vec3::new(
                    theta.sin() * phi.sin(),
                    theta.cos(),
                    -theta.sin() * phi.cos(),
                );
                let world = env_to_world * env;
                let (color, alpha) = self.sample(&views, world);
                let behind = base.sample(base_world_to_env * world);
                pixels.push((color + behind * (1.0 - alpha)).to_array());
            }
        }
        HdrImage::new(name, width, height, pixels)
    }

    /// The faces' linear color (premultiplied by coverage) and coverage
    /// towards world direction `dir`.
    fn sample(&self, views: &[Mat3], dir: Vec3) -> (Vec3, f32) {
        // The face looking most nearly that way.
        let (face, p) = views
            .iter()
            .map(|v| *v * dir)
            .enumerate()
            .max_by(|(_, a), (_, b)| (-a.z).total_cmp(&-b.z))
            .expect("six faces");
        let ndc = Vec2::new(p.x, p.y) / -p.z;
        let size = self.size as f32;
        let px = ((ndc.x * 0.5 + 0.5) * size - 0.5).clamp(0.0, size - 1.0);
        let py = ((0.5 - ndc.y * 0.5) * size - 0.5).clamp(0.0, size - 1.0);
        // Bilinear, between the four nearest texels.
        let (x0, y0) = (px.floor() as u32, py.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.size - 1), (y0 + 1).min(self.size - 1));
        let (fx, fy) = (px.fract(), py.fract());
        let mut color = Vec3::ZERO;
        let mut alpha = 0.0;
        for (x, y, w) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let (c, a) = self.texel(face, x, y);
            color += c * w;
            alpha += a * w;
        }
        (color, alpha)
    }

    /// Linear premultiplied color and coverage of a face's texel.
    fn texel(&self, face: usize, x: u32, y: u32) -> (Vec3, f32) {
        use wgpu::TextureFormat as F;
        let i = ((y * self.size + x) * 4) as usize;
        let b = &self.faces[face][i..i + 4];
        let [r, g, bl] = match self.format {
            F::Bgra8Unorm | F::Bgra8UnormSrgb => [b[2], b[1], b[0]],
            _ => [b[0], b[1], b[2]],
        };
        let alpha = f32::from(b[3]) / 255.0;
        let encoded = Vec3::new(f32::from(r), f32::from(g), f32::from(bl)) / 255.0;
        let linear = if self.format.is_srgb() {
            // The shader blended linear colors; the target stored them encoded.
            encoded.to_array().map(srgb_to_linear).into()
        } else if alpha > 0.0 {
            // The shader blended the splats' sRGB-encoded colors as they are.
            (encoded / alpha).powf(2.2) * alpha
        } else {
            Vec3::ZERO
        };
        (linear, alpha)
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayerParams;
    use crate::radix_sort::tests::device;
    use gw_core::{SplatCloud, SplatState};

    #[test]
    fn captures_the_splats_around_a_point_over_a_base() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // An opaque red wall 2 units along +X, much wider than it is far.
        let mut wall = SplatCloud::with_capacity(0, 0);
        for i in 0..=60 {
            for j in 0..=60 {
                let (y, z) = (i as f32 * 0.2 - 6.0, j as f32 * 0.2 - 6.0);
                wall.positions.push([2.0, y, z]);
                wall.scales.push([0.01f32.ln(), 0.2f32.ln(), 0.2f32.ln()]);
                wall.rotations.push([1.0, 0.0, 0.0, 0.0]);
                wall.opacities.push(8.0);
                // 0.5 + C0 × dc = (1, 0, 0).
                let c = 0.5 / 0.282_094_8;
                wall.sh_dc.push([c, -c, -c]);
            }
        }
        let base = HdrImage::new("blue", 8, 4, vec![[0.0, 0.0, 1.0]; 32]);
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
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
            let frame = FrameParams {
                view: glam::Mat4::IDENTITY,
                proj: glam::Mat4::IDENTITY,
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
                only_selected: false,
                rings: false,
                mesh_occlusion: false,
                exposure: 1.0,
                relight: None,
                split_plane: None,
                colors: None,
            };
            let mut capture = ProbeCapture::new(&device, &renderer, Vec3::ZERO, 64).unwrap();
            while !capture.step(&device, &queue, &renderer, &mut splats, &frame) {
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
            let image = capture.into_image("probe", 64, Mat3::IDENTITY, &base, Mat3::IDENTITY);
            let toward = image.sample(Vec3::X);
            let away = image.sample(Vec3::NEG_X);
            assert!(toward.abs_diff_eq(Vec3::X, 0.05), "{format:?}: {toward}");
            assert!(away.abs_diff_eq(Vec3::Z, 0.01), "{format:?}: {away}");
        }
    }

    #[test]
    fn equirect_sampling_matches_the_shader_layout() {
        // An image whose top half is red and bottom half blue: up is red,
        // down is blue, whichever way you turn.
        let (w, h) = (16u32, 8u32);
        let pixels = (0..w * h)
            .map(|i| {
                if i / w < h / 2 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        let image = HdrImage::new("halves", w, h, pixels);
        assert_eq!(image.sample(Vec3::Y), Vec3::X);
        assert_eq!(image.sample(Vec3::NEG_Y), Vec3::Z);
        // The center column looks down -Z.
        let mut pixels = vec![[0.0; 3]; (w * h) as usize];
        for y in 0..h {
            pixels[(y * w + w / 2) as usize] = [1.0; 3];
            pixels[(y * w + w / 2 - 1) as usize] = [1.0; 3];
        }
        let image = HdrImage::new("stripe", w, h, pixels);
        assert!(image.sample(Vec3::NEG_Z).x > 0.99);
        assert!(image.sample(Vec3::Z).x < 0.01);
    }
}
