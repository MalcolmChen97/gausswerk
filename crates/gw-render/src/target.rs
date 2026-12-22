//! The viewport's offscreen color target: the splats, grid, meshes and
//! background are drawn into it front to back, each blended under what's
//! there already ([`UNDER`], passes from [`ViewportTarget::pass`]), then
//! it's drawn onto the window's surface ([`ViewportTarget::paint`]).
//!
//! Drawn straight into the surface (8 bits per channel), splat scenes band:
//! often tens of faint splats cover a pixel (a sky dome is trained as layers
//! that partly cancel out), and each blend rounds to 1/255. Where a faint
//! splat would change a pixel by less than half a step, it changes nothing,
//! so the errors follow the splats' outlines and show as swirls over smooth
//! skies. In 16-bit floats, they round once, onto the surface, as
//! SuperSplat's do. GPUs often blend 16-bit floats at half the rate of 8
//! bits, and the splats' draw is mostly blending: tens of fragments a pixel.
//! The 32-bit formats between don't pay: `Rgb10a2Unorm` still rounds each
//! blend (to 1/1023) and blends slower than 8 bits on NVIDIA GPUs, and
//! `Rg11b10Ufloat`'s steps near white are coarser than 8 bits'.
//!
//! Front to back, the splats behind a pixel that those in front have made
//! opaque add nothing to it, and the target can say which pixels those are:
//! [`SplatRenderer::paint_chunked`] draws the splats in chunks, and between
//! them [`ViewportTarget::mark`] marks the opaque pixels in a depth buffer
//! the chunks are drawn with, so the GPU's early depth test drops their
//! fragments there before shading or blending them. Back to front, every
//! fragment would change the pixel, with nothing to drop.
//!
//! [`ViewportDraw`] draws what the viewport shows into it, front to back.

use crate::{GpuSplats, GridRenderer, SceneRenderer, SplatRenderer, SplitPart};

/// Blends what's drawn under what the target holds, colors premultiplied by
/// alpha: drawing in the opposite order, it gives what
/// [`wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING`] does.
pub(crate) const UNDER: wgpu::BlendState = wgpu::BlendState {
    color: UNDER_COMPONENT,
    alpha: UNDER_COMPONENT,
};

const UNDER_COMPONENT: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};

/// The viewport's offscreen color target, made at the viewport's size.
pub struct ViewportTarget {
    pipeline: wgpu::RenderPipeline,
    mark_pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    target: Option<Target>,
    /// Whether this frame's passes have cleared the color, and the marks.
    cleared: bool,
    marks_cleared: bool,
}

struct Target {
    size: [u32; 2],
    /// The color, read back by [`crate::views`] for stills.
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// The pixels already opaque ([`ViewportTarget::mark`]): depth 0 there,
    /// else 1.
    marks: wgpu::TextureView,
    /// The color, for [`ViewportTarget::paint`] and the marks.
    bind_group: wgpu::BindGroup,
}

impl ViewportTarget {
    /// The target's format, which the renderers that draw into it are made
    /// for.
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

    /// The format of the depth buffer the marks are kept in, which the
    /// pipelines drawing in [`ViewportTarget::marked_pass`]es are made for.
    pub(crate) const MARKS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;

    /// `surface_format` is the format of the pass [`ViewportTarget::paint`]
    /// draws into.
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport target"),
            source: wgpu::ShaderSource::Wgsl(include_str!("target.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewport target"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport target"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let vertex = wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        };
        let srgb = [("SRGB_TARGET", f64::from(u8::from(surface_format.is_srgb())))];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport target"),
            layout: Some(&pipeline_layout),
            vertex: vertex.clone(),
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
        let mark_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport target marks"),
            layout: Some(&pipeline_layout),
            vertex,
            primitive: Default::default(),
            // At depth 0 (`vs_main`), where the marked draws are at 0.5.
            depth_stencil: Some(Self::marks_test(true)),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_mark"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            mark_pipeline,
            layout,
            target: None,
            cleared: false,
            marks_cleared: false,
        }
    }

    /// The depth test of the pipelines drawn in a
    /// [`ViewportTarget::marked_pass`] (`write` false): what's nearer than
    /// the marks is drawn, which leaves out the marked pixels.
    pub(crate) fn marks_test(write: bool) -> wgpu::DepthStencilState {
        wgpu::DepthStencilState {
            format: Self::MARKS_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        }
    }

    /// Starts a frame `size` pixels big (the target is made anew when that
    /// changes): its first pass clears the target to transparent.
    pub fn start(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        let size = size.map(|s| s.max(1));
        if self.target.as_ref().is_none_or(|t| t.size != size) {
            self.target = Some(self.create_target(device, size));
        }
        self.cleared = false;
        self.marks_cleared = false;
    }

    /// A pass drawing into the target, for pipelines blending [`UNDER`]
    /// (but for what's drawn over everything at the end). Call
    /// [`ViewportTarget::start`] first.
    pub fn pass<'e>(&mut self, encoder: &'e mut wgpu::CommandEncoder) -> wgpu::RenderPass<'e> {
        self.begin(encoder, false)
    }

    /// [`ViewportTarget::pass`] with the marks as its depth buffer, for
    /// pipelines made with [`ViewportTarget::marks_test`].
    pub(crate) fn marked_pass<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
    ) -> wgpu::RenderPass<'e> {
        self.begin(encoder, true)
    }

    fn begin<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        marked: bool,
    ) -> wgpu::RenderPass<'e> {
        let target = self.target.as_ref().expect("ViewportTarget::start first");
        let color_load = if self.cleared {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        };
        self.cleared = true;
        let depth_stencil_attachment = marked.then(|| {
            let load = if self.marks_cleared {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(1.0)
            };
            self.marks_cleared = true;
            wgpu::RenderPassDepthStencilAttachment {
                view: &target.marks,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }
        });
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport target"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: color_load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    /// Marks the pixels that what's drawn so far has made opaque (to within
    /// an 8-bit step, `fs_mark`), which the [`ViewportTarget::marked_pass`]es
    /// after it leave out.
    pub(crate) fn mark(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let target = self.target.as_ref().expect("ViewportTarget::start first");
        let load = if self.marks_cleared {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(1.0)
        };
        self.marks_cleared = true;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport target marks"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.marks,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.mark_pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// What the last frame's passes drew into: [`ViewportTarget::FORMAT`],
    /// colors premultiplied by coverage, as the surface gets them before
    /// [`ViewportTarget::paint`] clamps them. `None` before the first
    /// [`ViewportTarget::start`].
    pub(crate) fn texture(&self) -> Option<&wgpu::Texture> {
        self.target.as_ref().map(|t| &t.texture)
    }

    /// Draws what the last frame's passes drew over the viewport (whose
    /// area the pass's viewport must cover).
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(target) = &self.target else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn create_target(&self, device: &wgpu::Device, size: [u32; 2]) -> Target {
        let texture = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = texture(
            "viewport target",
            Self::FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let marks = texture(
            "viewport target marks",
            Self::MARKS_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let view = color.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport target"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        Target {
            size,
            texture: color,
            view,
            marks: marks.create_view(&Default::default()),
            bind_group,
        }
    }
}

/// What the viewport shows, drawn into a [`ViewportTarget`] by
/// [`ViewportDraw::paint`]. [`SceneRenderer::prepare`],
/// [`SplatRenderer::prepare`] and [`GridRenderer::prepare`] come first.
pub struct ViewportDraw<'a> {
    pub renderer: &'a SplatRenderer,
    pub splats: Option<&'a GpuSplats>,
    pub scene: &'a SceneRenderer,
    /// If it's shown.
    pub grid: Option<&'a GridRenderer>,
}

impl ViewportDraw<'_> {
    /// Draws the meshes, splats, grid and plugin geometry into `target`
    /// (after [`ViewportTarget::start`]), front to back, each blended under
    /// what's drawn before it, but for the see-through plugin geometry over
    /// everything at the end.
    pub fn paint(&self, encoder: &mut wgpu::CommandEncoder, target: &mut ViewportTarget) {
        let scene = self.scene;
        self.paint_splats(encoder, target, scene.occluder());
        // See-through meshes go between the splats (and grid) in front of
        // them and those behind them.
        if let Some(behind) = scene.behind_glass() {
            scene.paint_glass(&mut target.pass(encoder));
            self.paint_splats(encoder, target, Some(behind));
        }
        let mut pass = target.pass(encoder);
        scene.paint(&mut pass);
        scene.paint_over(&mut pass);
    }

    /// Paints the splats, and the grid between those in front of the ground
    /// and those beyond it ([`crate::FrameParams::split_plane`]), hidden by
    /// `occluder` as the splat shader does.
    fn paint_splats(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut ViewportTarget,
        occluder: Option<&wgpu::BindGroup>,
    ) {
        let grid_occluder = occluder.unwrap_or(self.renderer.no_occluder());
        let Some(splats) = self.splats else {
            if let Some(grid) = self.grid {
                grid.paint(&mut target.pass(encoder), grid_occluder);
            }
            return;
        };
        let Some(grid) = self.grid else {
            self.renderer
                .paint_chunked(encoder, target, splats, occluder, None);
            return;
        };
        let front = Some(SplitPart::Front);
        self.renderer
            .paint_chunked(encoder, target, splats, occluder, front);
        grid.paint(&mut target.pass(encoder), grid_occluder);
        let beyond = Some(SplitPart::Beyond);
        self.renderer
            .paint_chunked(encoder, target, splats, occluder, beyond);
    }
}

#[cfg(test)]
mod tests {
    use glam::Mat4;
    use gw_core::SplatCloud;

    use super::*;
    use crate::radix_sort::tests::device;
    use crate::{FrameParams, LayerParams, SplatRenderer};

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
            cloud
                .sh_dc
                .push(color.map(|c| (c - 0.5) / gw_core::encoding::SH_C0));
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

    /// How [`render`] draws the splats onto its 8-bit surface.
    #[derive(Clone, Copy, PartialEq)]
    enum Draw {
        /// Into the surface itself.
        Direct,
        /// Into a [`ViewportTarget`] that is then drawn onto it, in one pass.
        Target,
        /// As [`Draw::Target`], but chunked as the viewport draws them.
        Chunked,
    }

    /// The center pixel of [`layered`] on an 8-bit surface, drawn into it
    /// directly or through a [`ViewportTarget`].
    fn center(device: &wgpu::Device, queue: &wgpu::Queue, via_target: bool) -> [u8; 4] {
        let draw = if via_target {
            Draw::Target
        } else {
            Draw::Direct
        };
        render(device, queue, &layered(), draw)[(SIZE / 2 * SIZE + SIZE / 2) as usize]
    }

    /// `cloud` seen down -z from the origin on an 8-bit surface, drawn as
    /// `draw` says: its pixels, row by row.
    fn render(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cloud: &SplatCloud,
        draw: Draw,
    ) -> Vec<[u8; 4]> {
        let via_target = draw != Draw::Direct;
        let format = if via_target {
            ViewportTarget::FORMAT
        } else {
            SURFACE
        };
        let renderer = SplatRenderer::new(device, format);
        let mut splats = renderer.upload(device, queue, cloud).unwrap();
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
            selection_color: crate::DEFAULT_SELECTION_COLOR,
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
        target.start(device, [SIZE; 2]);
        match draw {
            Draw::Direct => {}
            Draw::Target => renderer.paint(&mut target.pass(&mut encoder), &splats, None),
            Draw::Chunked => renderer.paint_chunked(&mut encoder, &mut target, &splats, None, None),
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // Splats are blended under what's there: over
                        // transparent black, as over black.
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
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
        let bytes = readback.get_mapped_range(..).unwrap().to_vec();
        bytemuck::cast_slice(&bytes).to_vec()
    }

    /// The chunked draw leaves out only what pixels already opaque hide:
    /// a pile of splats of all opacities, in front of each other, comes out
    /// as drawn in one pass.
    #[test]
    fn chunked_draw_matches_one_pass() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut seed = 1u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let n = 4000;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for _ in 0..n {
            let z = -6.0 - 6.0 * random();
            cloud
                .positions
                .push([6.0 * random() - 3.0, 6.0 * random() - 3.0, z]);
            cloud.scales.push([(0.1 + 0.4 * random()).ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            let opacity = 0.02 + 0.97 * random();
            cloud.opacities.push((opacity / (1.0 - opacity)).ln());
            let color = [random(), random(), random()];
            cloud
                .sh_dc
                .push(color.map(|c| (c - 0.5) / gw_core::encoding::SH_C0));
        }
        let whole = render(&device, &queue, &cloud, Draw::Target);
        let chunked = render(&device, &queue, &cloud, Draw::Chunked);
        // Most pixels are opaque, so the chunks after the first leave them out.
        let opaque = whole.iter().filter(|p| p[3] == 255).count();
        assert!(
            opaque > whole.len() / 2,
            "{opaque} of {} opaque",
            whole.len()
        );
        for (i, (a, b)) in whole.iter().zip(&chunked).enumerate() {
            let off = (0..4).map(|k| a[k].abs_diff(b[k])).max().unwrap();
            assert!(off <= 1, "pixel {i}: {a:?} in one pass, {b:?} chunked");
        }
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
