//! The bind group layouts of the splat passes, and a cloud's bind groups in
//! them.

use gw_gpu::compute::buffer_entries;
use gw_gpu::radix_sort::SortBuffers;

use super::SplatRenderer;
use super::sh_parts::{ShPart, ShParts};

/// The buffers of a [`super::GpuSplats`] its passes bind
/// ([`SplatRenderer::pass_bind_groups`]).
pub(super) struct PassBuffers<'a> {
    pub(super) centers: &'a wgpu::Buffer,
    pub(super) covs: &'a wgpu::Buffer,
    pub(super) sh: &'a ShParts,
    pub(super) state: &'a wgpu::Buffer,
    /// The selection's hits.
    pub(super) hits: &'a wgpu::Buffer,
    pub(super) layers: &'a wgpu::Buffer,
    pub(super) contact_shade: &'a wgpu::Buffer,
    pub(super) projected: &'a wgpu::Buffer,
    pub(super) group_counts: &'a wgpu::Buffer,
    pub(super) draw_args: &'a wgpu::Buffer,
    pub(super) sort: &'a SortBuffers,
}

/// A storage buffer the splat vertex shader reads.
fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// `splat.wgsl`'s group 0, as `cs_project` and the pipelines drawing the
/// splats themselves (`vs_main`) bind it.
pub(super) fn splat_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(1),
            storage_entry(2),
            storage_entry(3),
            storage_entry(4),
            storage_entry(5),
            storage_entry(6),
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(8),
            wgpu::BindGroupLayoutEntry {
                binding: 17,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}

/// The main draw's group 0 (`vs_projected`).
pub(super) fn draw_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat draw layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(3),
            storage_entry(11),
            storage_entry(16),
        ],
    })
}

/// Group 1, the meshes' view depth, and what's bound when there are no
/// meshes.
pub(super) fn no_occluder(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::BindGroup) {
    let depth_texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat occluder layout"),
        entries: &[depth_texture(0), depth_texture(1)],
    });
    let no_occluder_view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("no occluder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("no occluder"),
        layout: &layout,
        entries: &[0, 1].map(|binding| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(&no_occluder_view),
        }),
    });
    (layout, group)
}

/// What a group of [`splat_layout`] binds.
pub(super) struct SplatBuffers<'a> {
    pub(super) uniforms: &'a wgpu::Buffer,
    pub(super) centers: &'a wgpu::Buffer,
    pub(super) covs: &'a wgpu::Buffer,
    /// The splats to draw, by index, where a pass draws a list.
    pub(super) order: &'a wgpu::Buffer,
    /// Any part does: these pipelines use a splat's opacity, not its color.
    pub(super) sh: &'a ShPart,
    pub(super) state: &'a wgpu::Buffer,
    pub(super) hits: &'a wgpu::Buffer,
    pub(super) layers: &'a wgpu::Buffer,
    pub(super) contact_shade: &'a wgpu::Buffer,
}

pub(super) fn splat_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    b: &SplatBuffers<'_>,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &buffer_entries(&[
            (0, b.uniforms),
            (1, b.centers),
            (2, b.covs),
            (3, b.order),
            (4, &b.sh.sh),
            (5, b.state),
            (6, b.hits),
            (7, b.layers),
            (8, b.contact_shade),
            (17, &b.sh.span),
        ]),
    })
}

/// A [`super::GpuSplats`]'s bind groups ([`SplatRenderer::pass_bind_groups`]).
pub(super) struct PassGroups {
    /// The splat shader's, for drawing the splats themselves.
    pub(super) splats: wgpu::BindGroup,
    /// Projection's, with each part of the SH.
    pub(super) project: Vec<wgpu::BindGroup>,
    pub(super) offsets: wgpu::BindGroup,
    pub(super) compact: wgpu::BindGroup,
    pub(super) draw: wgpu::BindGroup,
}

impl SplatRenderer {
    /// The bind groups of a [`super::GpuSplats`]'s passes over `b`.
    pub(super) fn pass_bind_groups(
        &self,
        device: &wgpu::Device,
        b: &PassBuffers<'_>,
    ) -> PassGroups {
        let splats = splat_group(
            device,
            "splat bind group",
            &self.bind_group_layout,
            &SplatBuffers {
                uniforms: &self.uniforms,
                centers: b.centers,
                covs: b.covs,
                order: &b.sort.values,
                sh: b.sh.any(),
                state: b.state,
                hits: b.hits,
                layers: b.layers,
                contact_shade: b.contact_shade,
            },
        );
        let bind = |label, pipeline: &wgpu::ComputePipeline, list: &[(u32, &wgpu::Buffer)]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &buffer_entries(list),
            })
        };
        let project = |part: &ShPart| {
            bind(
                "splat projection",
                &self.project_pipeline,
                &[
                    (0, &self.uniforms),
                    (1, b.centers),
                    (2, b.covs),
                    (4, &part.sh),
                    (5, b.state),
                    (6, b.hits),
                    (7, b.layers),
                    (8, b.contact_shade),
                    (9, b.projected),
                    (10, b.group_counts),
                    (17, &part.span),
                ],
            )
        };
        let offsets = bind(
            "splat list offsets",
            &self.offsets_pipeline,
            &[
                (0, &self.uniforms),
                (10, b.group_counts),
                (14, &b.sort.len),
                (15, b.draw_args),
            ],
        );
        let compact = bind(
            "splat list",
            &self.compact_pipeline,
            &[
                (0, &self.uniforms),
                (10, b.group_counts),
                (11, b.projected),
                (12, &b.sort.keys),
                (13, &b.sort.values),
            ],
        );
        let draw = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat draw"),
            layout: &self.draw_layout,
            entries: &buffer_entries(&[
                (0, &self.uniforms),
                (3, &b.sort.values),
                (11, b.projected),
                (16, &b.sort.len),
            ]),
        });
        PassGroups {
            splats,
            project: b.sh.parts().iter().map(project).collect(),
            offsets,
            compact,
            draw,
        }
    }
}
