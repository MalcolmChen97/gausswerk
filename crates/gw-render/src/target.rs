//! The viewport's offscreen color target: the meshes, splats and grid are
//! drawn into it ([`ViewportTarget::begin`]), then it's drawn onto the
//! window's surface ([`ViewportTarget::paint`]).
//!
//! Drawing straight into the surface (8 bits per channel) banded splat
//! scenes: splats are blended back to front, often tens of faint ones a
//! pixel (a sky dome is trained as layers that partly cancel out), and each
//! blend rounded to 1/255. Where a faint splat would change a pixel by less
//! than half a step, it changed nothing, so the errors followed the splats'
//! outlines and showed as swirls over smooth skies. In 16-bit floats, they
//! round once, onto the surface, as SuperSplat's are.

/// The viewport's offscreen color target, made at the viewport's size.
pub struct ViewportTarget {
    pipeline: wgpu::RenderPipeline,
    target: Option<Target>,
}

struct Target {
    size: [u32; 2],
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

impl ViewportTarget {
    /// The target's format, which the renderers that draw into it are made
    /// for.
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

    /// `surface_format` is the format of the pass [`ViewportTarget::paint`]
    /// draws into.
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport target"),
            source: wgpu::ShaderSource::Wgsl(include_str!("target.wgsl").into()),
        });
        let srgb = [("SRGB_TARGET", f64::from(u8::from(surface_format.is_srgb())))];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport target"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &srgb,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            target: None,
        }
    }

    /// Starts a pass drawing into the target, cleared to transparent, of
    /// `size` pixels (made anew when that changes).
    pub fn begin<'e>(
        &mut self,
        device: &wgpu::Device,
        encoder: &'e mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) -> wgpu::RenderPass<'e> {
        let size = size.map(|s| s.max(1));
        if self.target.as_ref().is_none_or(|t| t.size != size) {
            self.target = Some(self.create_target(device, size));
        }
        // Just made if it wasn't there.
        let view = &self.target.as_ref().unwrap().view;
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport target"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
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
        })
    }

    /// Draws what the last [`ViewportTarget::begin`]'s pass drew over the
    /// viewport (whose area the pass's viewport must cover).
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(target) = &self.target else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn create_target(&self, device: &wgpu::Device, size: [u32; 2]) -> Target {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport target"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport target"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        Target {
            size,
            view,
            bind_group,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radix_sort::tests::device;
    use crate::{FrameParams, LayerParams, SplatRenderer};
    use glam::Mat4;
    use gw_core::SplatCloud;

    const SIZE: u32 = 64;
    const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
    /// The faint layers: how many, their opacity and color.
    const LAYERS: usize = 25;
    const OPACITY: f32 = 0.02;
    const TOP: [f32; 3] = [0.6, 0.65, 0.7];
    const BASE: [f32; 3] = [0.5; 3];

    /// An opaque gray splat with many faint ones in front of it, all facing
    /// the camera at the image's center.
    fn layered() -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(LAYERS + 1, 0);
        let mut push = |z: f32, opacity: f32, color: [f32; 3]| {
            cloud.positions.push([0.0, 0.0, z]);
            cloud.scales.push([2.0f32.ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push((opacity / (1.0 - opacity)).ln());
            cloud.sh_dc.push(color.map(|c| (c - 0.5) / 0.282_094_8));
        };
        push(-12.0, 0.9999, BASE);
        for i in 0..LAYERS {
            push(-10.0 - i as f32 * 0.001, OPACITY, TOP);
        }
        cloud
    }

    /// The center pixel of [`layered`] blended in floats (0–255): the base
    /// (its opacity capped at 0.99, as the shader does), then the layers.
    fn blended_in_floats() -> [f32; 3] {
        let mut c = BASE.map(|b| b * 0.99);
        for _ in 0..LAYERS {
            c = std::array::from_fn(|k| TOP[k] * OPACITY + c[k] * (1.0 - OPACITY));
        }
        c.map(|v| v * 255.0)
    }

    /// The center pixel of [`layered`] on an 8-bit surface: drawn into it
    /// directly, or into a [`ViewportTarget`] that is then drawn onto it.
    fn center(device: &wgpu::Device, queue: &wgpu::Queue, via_target: bool) -> [u8; 4] {
        let format = if via_target {
            ViewportTarget::FORMAT
        } else {
            SURFACE
        };
        let renderer = SplatRenderer::new(device, format);
        let mut splats = renderer.upload(device, queue, &layered()).unwrap();
        let surface = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SURFACE,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let surface_view = surface.create_view(&Default::default());
        let frame = FrameParams {
            view: Mat4::IDENTITY,
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
            viewport_px: [SIZE as f32; 2],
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
        let mut target = ViewportTarget::new(device, SURFACE);
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(device, queue, &mut encoder, &mut splats, &frame);
        if via_target {
            let mut pass = target.begin(device, &mut encoder, [SIZE; 2]);
            renderer.paint(&mut pass, &splats, None);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if via_target {
                target.paint(&mut pass);
            } else {
                renderer.paint(&mut pass, &splats, None);
            }
        }
        // 64 px × 4 bytes: rows are already 256-byte aligned.
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            surface.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: None,
                },
            },
            surface.size(),
        );
        queue.submit([encoder.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pixels = readback.get_mapped_range(..).unwrap().to_vec();
        let i = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
        pixels[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn faint_layers_add_up_as_in_floats() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let expected = blended_in_floats();
        let error = |pixel: [u8; 4]| {
            (0..3)
                .map(|k| (f32::from(pixel[k]) - expected[k]).abs())
                .fold(0.0, f32::max)
        };
        // Each layer changes the pixel by under half a step of 8 bits, so
        // blended straight into them, the layers barely show. By how much
        // depends on how the GPU rounds 8-bit blends (AMD's RADV: 9 steps
        // short in red, of the 11 the layers add), so this asks for half.
        let direct = center(&device, &queue, false);
        assert!(error(direct) > 5.0, "{direct:?} vs {expected:?}");
        // 16-bit floats aren't exact either: WARP's blends lose a little
        // each, so these come out up to 2 steps low there.
        let via_target = center(&device, &queue, true);
        assert!(error(via_target) < 3.0, "{via_target:?} vs {expected:?}");
    }
}
