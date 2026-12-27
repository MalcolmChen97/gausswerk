//! Drawing meshes' depth as a light sees them (`shadow.wgsl`,
//! `shadow_masked.wgsl`), and the sun's shadow map of meshes made so.

use glam::{Mat4, Vec3};
use gw_core::mesh::Id;

use super::cache::{MeshCache, Vertex};
use super::draws::Draws;
use super::{DEPTH_FORMAT, SceneRenderer, Sun, uniform_entry};

/// The WGSL of the shadow pass for alpha-masked materials.
pub(crate) const SHADOW_MASKED_SOURCE: &str = concat!(
    include_str!("material.wgsl"),
    include_str!("shadow_masked.wgsl")
);

pub(super) const SHADOW_SIZE: u32 = 2048;

/// Drawing meshes' depth as a light sees them (`shadow.wgsl`,
/// `shadow_masked.wgsl`), and the sun's shadow map of meshes made so. The
/// maps of splats and meshes the sun and the sky light relit splats by
/// (`sun.rs`, `sky_light.rs`), and the contact shadows (`contact_shadows.rs`),
/// draw with the same pipelines and are read with the same sampler.
pub(super) struct Shadows {
    /// Drawing into maps in [`DEPTH_FORMAT`].
    pub(super) pipelines: CasterPipelines,
    /// The opaque and masked pipelines' layouts and modules, for
    /// [`Shadows::pipelines_for`].
    layouts: [wgpu::PipelineLayout; 2],
    modules: [wgpu::ShaderModule; 2],
    /// The shadow shaders' group 0: the light matrix.
    pub(super) frame_layout: wgpu::BindGroupLayout,
    /// The sun's light matrix, for its map of meshes.
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// The sun's map of meshes.
    pub(super) view: wgpu::TextureView,
    /// Bound in place of the map by passes whose sun it isn't
    /// ([`super::shading`]).
    pub(super) none: wgpu::TextureView,
    /// Compares depths, filtered.
    pub(super) sampler: wgpu::Sampler,
}

impl Shadows {
    /// `draw_layout` lays out the meshes' per-draw uniforms,
    /// `material_layout` their materials.
    pub(super) fn new(
        device: &wgpu::Device,
        draw_layout: &wgpu::BindGroupLayout,
        material_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let modules = [
            ("shadow.wgsl", include_str!("shadow.wgsl").to_owned()),
            ("shadow_masked.wgsl", SHADOW_MASKED_SOURCE.to_owned()),
        ]
        .map(|(label, source)| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow frame"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX, false)],
        });
        let layouts = [
            ("shadow", vec![&frame_layout, draw_layout]),
            (
                "shadow masked",
                vec![&frame_layout, material_layout, draw_layout],
            ),
        ]
        .map(|(label, groups)| {
            let groups: Vec<_> = groups.into_iter().map(Some).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &groups,
                immediate_size: 0,
            })
        });
        let pipelines = caster_pipelines(device, &layouts, &modules, DEPTH_FORMAT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow frame"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow frame"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let view = shadow_map_view(device, "shadow map", SHADOW_SIZE);
        let none = shadow_map_view(device, "no shadow map", 1);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        Self {
            pipelines,
            layouts,
            modules,
            frame_layout,
            buffer,
            bind_group,
            view,
            none,
            sampler,
        }
    }

    /// The pipelines drawing casters into maps in `format`.
    pub(super) fn pipelines_for(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> CasterPipelines {
        caster_pipelines(device, &self.layouts, &self.modules, format)
    }
}

/// The pipelines that draw meshes' depth as a light sees them, into maps of
/// one format: [`draw_casters`] picks one per draw.
pub(super) struct CasterPipelines {
    /// Opaque meshes (`shadow.wgsl`), depth only: a shader that may discard
    /// would have the depth test wait for it.
    opaque: wgpu::RenderPipeline,
    /// Alpha-masked ones (`shadow_masked.wgsl`), cut out as the mesh pass
    /// cuts them.
    masked: wgpu::RenderPipeline,
}

/// [`CasterPipelines`] from the opaque and masked `layouts` and `modules`.
fn caster_pipelines(
    device: &wgpu::Device,
    layouts: &[wgpu::PipelineLayout; 2],
    modules: &[wgpu::ShaderModule; 2],
    format: wgpu::TextureFormat,
) -> CasterPipelines {
    CasterPipelines {
        opaque: shadow_pipeline(device, &layouts[0], &modules[0], format, false),
        masked: shadow_pipeline(device, &layouts[1], &modules[1], format, true),
    }
}

/// Records the depth of `casters` (primitives, and the offsets of their
/// uniforms in `draws`) as the light bound with `light` sees them: the
/// opaque ones, then the alpha-masked ones with their materials.
pub(super) fn draw_casters(
    pass: &mut wgpu::RenderPass<'_>,
    cache: &MeshCache,
    pipelines: &CasterPipelines,
    light: &wgpu::BindGroup,
    draws: &wgpu::BindGroup,
    casters: &[(Id, u32)],
) {
    for masked in [false, true] {
        let mut started = false;
        for &(primitive, offset) in casters {
            let p = &cache.primitives[&primitive];
            let Some(material) = cache.materials.get(&p.material) else {
                continue;
            };
            if material.masked != masked {
                continue;
            }
            if !started {
                started = true;
                pass.set_pipeline(if masked {
                    &pipelines.masked
                } else {
                    &pipelines.opaque
                });
                pass.set_bind_group(0, light, &[]);
            }
            if masked {
                pass.set_bind_group(1, &material.bind_group, &[]);
                pass.set_bind_group(2, draws, &[offset]);
            } else {
                pass.set_bind_group(1, draws, &[offset]);
            }
            pass.set_vertex_buffer(0, p.vertices.slice(..));
            pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..p.index_count, 0, 0..1);
        }
    }
}

/// Where the sun's shadow map is, for the frame uniform.
#[derive(Clone)]
pub(super) struct ShadowMap {
    /// World to shadow-map space.
    pub(super) matrix: Mat4,
    /// Texel size in world units.
    pub(super) texel: f32,
    pub(super) enabled: bool,
}

impl ShadowMap {
    pub(super) const NONE: Self = Self {
        matrix: Mat4::IDENTITY,
        texel: 0.0,
        enabled: false,
    };
}

/// A depth-only mesh pipeline of `shadow.wgsl` or `shadow_masked.wgsl`
/// (`module`, with its `layout`), drawing into `format`; with `cut`, its
/// fragment shader discards what the material masks.
fn shadow_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    cut: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(Vertex::layout())],
        },
        // Both sides cast shadows: open meshes would leak light otherwise.
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: 0,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        }),
        multisample: Default::default(),
        fragment: cut.then(|| wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// A depth texture for the sun's shadow map, `size` texels square.
fn shadow_map_view(device: &wgpu::Device, label: &str, size: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl SceneRenderer {
    /// Records the sun's shadow map of the opaque `draws`, if the sun casts
    /// shadows, into `target`. The map covers the draws' bounding sphere.
    pub(super) fn render_shadow_map(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        draws: &Draws,
        sun: Option<Sun>,
        target: &wgpu::TextureView,
    ) -> ShadowMap {
        let (lo, hi) = (draws.lo, draws.hi);
        let Some(sun) = sun.filter(|s| s.shadows && lo.x <= hi.x) else {
            return ShadowMap::NONE;
        };
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(1e-3);
        let dir = sun.direction.normalize();
        let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
        let view = glam::camera::rh::view::look_to_mat4(center + dir * radius * 2.0, -dir, up);
        let proj = glam::camera::rh::proj::directx::orthographic(
            -radius,
            radius,
            -radius,
            radius,
            0.0,
            radius * 4.0,
        );
        let matrix = proj * view;
        queue.write_buffer(
            &self.shadow.buffer,
            0,
            bytemuck::bytes_of(&matrix.to_cols_array_2d()),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow map"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let casters: Vec<(Id, u32)> = draws
            .items
            .iter()
            .filter(|i| !i.key.blend)
            .map(|i| (i.primitive, i.offset))
            .collect();
        draw_casters(
            &mut pass,
            &self.cache,
            &self.shadow.pipelines,
            &self.shadow.bind_group,
            &self.draws.bind_group,
            &casters,
        );
        ShadowMap {
            matrix,
            texel: 2.0 * radius / SHADOW_SIZE as f32,
            enabled: true,
        }
    }
}
