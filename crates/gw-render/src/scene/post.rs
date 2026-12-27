//! The offscreen targets meshes are drawn into, and the full-screen passes
//! over them (`post.wgsl`): resolving the mesh pass's depth to linear view
//! depth, and compositing the meshes into the viewport.

use glam::Mat4;

use super::{
    Background, COLOR_FORMAT, DEPTH_FORMAT, LINEAR_DEPTH_FORMAT, Lighting, SAMPLES, ToneMapping,
};

/// The WGSL of the post passes.
pub(crate) const POST_SOURCE: &str =
    concat!(include_str!("tonemap.wgsl"), include_str!("post.wgsl"));

/// Mirrors `Post` in `post.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PostUniform {
    inv_proj: [[f32; 4]; 4],
    background: [f32; 4],
    background_top: [f32; 4],
    params: [f32; 4],
}

/// Offscreen render targets at the viewport's size.
pub(super) struct Targets {
    pub(super) size: [u32; 2],
    pub(super) color_ms: wgpu::TextureView,
    pub(super) color: wgpu::TextureView,
    pub(super) depth_ms: wgpu::TextureView,
    pub(super) linear_depth: wgpu::Texture,
    pub(super) linear_view: wgpu::TextureView,
    resolve_bind_group: wgpu::BindGroup,
    pub(super) composite_bind_group: wgpu::BindGroup,
    /// The linear depth, bound for the splat shader.
    pub(super) occluder: wgpu::BindGroup,
    /// See-through meshes, drawn on their own over a transparent clear.
    pub(super) glass_ms: wgpu::TextureView,
    pub(super) glass: wgpu::TextureView,
    pub(super) glass_composite_bind_group: wgpu::BindGroup,
    /// The linear depth of the nearest surface, see-through or not.
    pub(super) glass_depth: wgpu::TextureView,
    /// Bound for the splat shader with see-through meshes: the splats
    /// between them and the opaque surfaces, and those in front of them.
    pub(super) behind_glass: wgpu::BindGroup,
    pub(super) before_glass: wgpu::BindGroup,
}

impl Targets {
    /// Targets `size` pixels big, bound for `post`'s passes and, with
    /// `occluder_layout`, for the splat shader.
    pub(super) fn new(
        device: &wgpu::Device,
        size: [u32; 2],
        occluder_layout: &wgpu::BindGroupLayout,
        post: &PostPasses,
    ) -> Self {
        use wgpu::TextureUsages as U;
        let texture =
            |label, format, samples, usage| texture_2d(device, label, size, format, samples, usage);
        let view = |label, format, samples, usage| {
            texture(label, format, samples, usage).create_view(&Default::default())
        };
        let (attach, sampled) = (
            U::RENDER_ATTACHMENT,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
        );
        let color_ms = view("scene color (MSAA)", COLOR_FORMAT, SAMPLES, attach);
        let color = view("scene color", COLOR_FORMAT, 1, sampled);
        let depth_ms = view("scene depth (MSAA)", DEPTH_FORMAT, SAMPLES, sampled);
        let linear_depth = texture(
            "scene linear depth",
            LINEAR_DEPTH_FORMAT,
            1,
            sampled | U::COPY_SRC,
        );
        let linear_view = linear_depth.create_view(&Default::default());
        let glass_ms = view("see-through meshes (MSAA)", COLOR_FORMAT, SAMPLES, attach);
        let glass = view("see-through meshes", COLOR_FORMAT, 1, sampled);
        let glass_depth = view(
            "see-through mesh linear depth",
            LINEAR_DEPTH_FORMAT,
            1,
            sampled,
        );
        // Zero: no splats are hidden for being too near.
        let no_near = texture_2d(
            device,
            "no near depth",
            [1, 1],
            LINEAR_DEPTH_FORMAT,
            1,
            U::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let bind = |pipeline: &wgpu::RenderPipeline, label, view: &wgpu::TextureView, binding| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: post.buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                ],
            })
        };
        let resolve_bind_group = bind(&post.resolve, "depth resolve", &depth_ms, 1);
        let composite_bind_group = bind(&post.composite, "scene composite", &color, 2);
        let glass_composite_bind_group = bind(&post.glass_composite, "glass composite", &glass, 2);
        let occluder = |label, far: &wgpu::TextureView, near: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: occluder_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(far),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(near),
                    },
                ],
            })
        };
        Self {
            size,
            color_ms,
            color,
            depth_ms,
            occluder: occluder("splat occluder", &linear_view, &no_near),
            behind_glass: occluder(
                "splats behind see-through meshes",
                &linear_view,
                &glass_depth,
            ),
            before_glass: occluder(
                "splats in front of see-through meshes",
                &glass_depth,
                &no_near,
            ),
            linear_depth,
            linear_view,
            resolve_bind_group,
            composite_bind_group,
            glass_ms,
            glass,
            glass_composite_bind_group,
            glass_depth,
        }
    }

    /// Frees the images, before they're replaced ([`crate::target::free_images`]).
    pub(super) fn free(&self) {
        crate::target::free_images([
            &self.color_ms,
            &self.color,
            &self.depth_ms,
            &self.linear_view,
            &self.glass_ms,
            &self.glass,
            &self.glass_depth,
        ]);
    }
}

/// A 2D texture `size` pixels big, without mips.
fn texture_2d(
    device: &wgpu::Device,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// The full-screen passes of `post.wgsl`: resolving the mesh pass's depth
/// to linear depth, and compositing the meshes into the viewport.
pub(super) struct PostPasses {
    /// Their uniform ([`PostUniform`]).
    buffer: wgpu::Buffer,
    resolve: wgpu::RenderPipeline,
    pub(super) composite: wgpu::RenderPipeline,
    /// [`super::SceneRenderer::paint_glass`].
    pub(super) glass_composite: wgpu::RenderPipeline,
    /// The viewport's format is sRGB, which the composite has to know.
    srgb_target: bool,
}

impl PostPasses {
    /// `target_format` is the viewport's.
    pub(super) fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post.wgsl"),
            source: wgpu::ShaderSource::Wgsl(POST_SOURCE.into()),
        });
        let pipeline = |label, entry, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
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
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene post"),
                size: size_of::<PostUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            resolve: pipeline(
                "depth resolve",
                "fs_resolve_depth",
                LINEAR_DEPTH_FORMAT,
                None,
            ),
            composite: pipeline(
                "scene composite",
                "fs_composite",
                target_format,
                Some(crate::target::UNDER),
            ),
            glass_composite: pipeline(
                "glass composite",
                "fs_composite_glass",
                target_format,
                Some(crate::target::UNDER),
            ),
            srgb_target: target_format.is_srgb(),
        }
    }

    /// Writes the post-processing pass's uniform: `proj`'s inverse, the
    /// background (or that there's none), exposure and tone mapping of
    /// `lighting`.
    pub(super) fn write(&self, queue: &wgpu::Queue, lighting: &Lighting, proj: Mat4) {
        let post = PostUniform {
            inv_proj: proj.inverse().to_cols_array_2d(),
            background: [
                lighting.background_color[0],
                lighting.background_color[1],
                lighting.background_color[2],
                1.0,
            ],
            background_top: [
                lighting.background_top[0],
                lighting.background_top[1],
                lighting.background_top[2],
                1.0,
            ],
            params: [
                lighting.exposure.exp2(),
                tone_mapping_mode(lighting.tone_mapping) as f32,
                self.srgb_target as u32 as f32,
                (lighting.background == Background::None) as u32 as f32,
            ],
        };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&post));
    }

    /// Resolves the mesh pass's depth to linear view depth in `into` (only
    /// at the pixel `only`, if given).
    pub(super) fn resolve_depth(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets,
        into: &wgpu::TextureView,
        only: Option<[u32; 2]>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh depth resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: into,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some([x, y]) = only {
            pass.set_scissor_rect(x, y, 1, 1);
        }
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &targets.resolve_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The `mode` of `display_color` in `tonemap.wgsl`.
pub fn tone_mapping_mode(tone_mapping: ToneMapping) -> u32 {
    match tone_mapping {
        ToneMapping::Neutral => 0,
        ToneMapping::Aces => 1,
        ToneMapping::None => 2,
    }
}
