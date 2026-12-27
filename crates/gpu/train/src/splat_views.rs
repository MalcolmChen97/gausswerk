//! [`SplatViews`]: training views of splats, for fitting other splats to
//! look like them (fewer, merged ones: Decimate's refine).
//!
//! Each view is drawn by a [`SplatRenderer`] of its own, made for the
//! training's color format, so the colors land in the targets as the
//! trainer reads them: the splats' sRGB-encoded colors blended as they are,
//! premultiplied by coverage. The depths are the nearest surface the splats
//! show ([`SplatRenderer::paint_surface`], the fragments at least `SURFACE_ALPHA` opaque), the
//! stand-in for a mesh's surface that the training's culling compares
//! splats against; a float target can't be written as the depths' bits, so
//! a pass turns one into the other (`splat_views.wgsl`).
//!
//! The renderer writes its uniforms and the splats' sort through the queue
//! as each view is drawn, so these views [`TrainViews::uses_queue`].

use gw_core::SplatCloud;
use gw_core::views::ViewCamera;
use gw_render::splat::{NO_SURFACE, SURFACE_DEPTH_FORMAT, SURFACE_FORMAT};
use gw_render::{FrameParams, GpuSplats, LayerParams, SplatRenderer};

use super::{COLOR_FORMAT, DEPTH_FORMAT, TrainViews, ViewTargets};

/// Views of a cloud of splats from a list of cameras, drawn as a
/// [`super::TrainJob`] needs them.
pub struct SplatViews {
    renderer: SplatRenderer,
    splats: GpuSplats,
    frame: FrameParams,
    cameras: Vec<ViewCamera>,
    depths: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// The surface pass's targets, as large as the training's.
    scratch: Option<Scratch>,
}

/// The surface's float target and its depth buffer, and the bind group
/// that reads the target.
struct Scratch {
    size: wgpu::Extent3d,
    surface: wgpu::TextureView,
    depth: wgpu::TextureView,
    reads: wgpu::BindGroup,
}

impl SplatViews {
    /// Views of `cloud` (as it is: no layer transform, color adjustment or
    /// relighting) from `cameras`, with its SH up to degree 3.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cloud: &SplatCloud,
        cameras: Vec<ViewCamera>,
    ) -> Result<Self, String> {
        let renderer = SplatRenderer::new(device, COLOR_FORMAT);
        let splats = renderer
            .upload(device, queue, cloud)
            .map_err(|e| e.to_string())?;
        let degree = match cloud.sh_rest_count() / 3 {
            0 => 0,
            1..=7 => 1,
            8..=14 => 2,
            _ => 3,
        };
        let frame = FrameParams::still(vec![LayerParams::default()], degree, false, false);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("splat train views"),
            source: wgpu::ShaderSource::Wgsl(include_str!("splat_views.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splat train views"),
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
            label: Some("splat train views"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let depths = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("splat train view depths"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(DEPTH_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Ok(Self {
            renderer,
            splats,
            frame,
            cameras,
            depths,
            layout,
            scratch: None,
        })
    }

    /// The cameras the views are drawn from, for the
    /// [`super::TrainJob`] that trains against them.
    pub fn cameras(&self) -> &[ViewCamera] {
        &self.cameras
    }

    /// The surface pass's targets, made (again) if they aren't `size`.
    fn scratch(&mut self, device: &wgpu::Device, size: wgpu::Extent3d) -> &Scratch {
        if self.scratch.as_ref().is_none_or(|s| s.size != size) {
            let texture = |label, format, usage| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let surface = texture(
                "splat train view surface",
                SURFACE_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let depth = texture(
                "splat train view surface depth",
                SURFACE_DEPTH_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            );
            let reads = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splat train view surface"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&surface),
                }],
            });
            self.scratch = Some(Scratch {
                size,
                surface,
                depth,
                reads,
            });
        }
        self.scratch.as_ref().expect("made above")
    }
}

impl TrainViews for SplatViews {
    fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        index: usize,
        targets: &ViewTargets<'_>,
    ) {
        let camera = self.cameras[index];
        let (w, h) = (camera.width as f32, camera.height as f32);
        let frame = FrameParams {
            view: camera.view,
            proj: camera.proj,
            viewport_px: [w, h],
            ..self.frame.clone()
        };
        self.renderer
            .prepare(device, queue, encoder, &mut self.splats, &frame);
        self.scratch(device, targets.colors.size());
        let Self {
            renderer,
            splats,
            depths,
            scratch,
            ..
        } = self;
        let scratch = scratch.as_ref().expect("made above");
        let attachment = |view, clear| wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(clear),
                store: wgpu::StoreOp::Store,
            },
        };
        let pass = |encoder: &mut wgpu::CommandEncoder,
                    label,
                    color: wgpu::RenderPassColorAttachment<'_>,
                    depth: Option<&wgpu::TextureView>,
                    draw: &mut dyn FnMut(&mut wgpu::RenderPass<'_>)| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(color)],
                depth_stencil_attachment: depth.map(|view| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, w, h, 0.0, 1.0);
            draw(&mut pass);
        };
        let colors = targets.colors.create_view(&Default::default());
        let none = wgpu::Color {
            r: NO_SURFACE,
            ..wgpu::Color::TRANSPARENT
        };
        pass(
            encoder,
            "splat train view",
            attachment(&colors, wgpu::Color::TRANSPARENT),
            None,
            &mut |p| renderer.paint(p, splats, None),
        );
        pass(
            encoder,
            "splat train view surface",
            attachment(&scratch.surface, none),
            Some(&scratch.depth),
            &mut |p| renderer.paint_surface(p, splats),
        );
        let target = targets.depths.create_view(&Default::default());
        pass(
            encoder,
            "splat train view depths",
            attachment(&target, wgpu::Color::TRANSPARENT),
            None,
            &mut |p| {
                p.set_pipeline(depths);
                p.set_bind_group(0, &scratch.reads, &[]);
                p.draw(0..3, 0..1);
            },
        );
    }

    fn uses_queue(&self) -> bool {
        true
    }
}
