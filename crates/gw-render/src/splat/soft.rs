//! Soft selection's field on the GPU (`gw_core::soft`): a 3D texture of
//! [`SoftField::values`] as f16, which `project.wgsl`'s `soft_level` reads
//! through `splat.wgsl`'s group 3 while a soft transform is previewed.
//! Without a field, a 1 × 1 × 1 stand-in is bound, which `soft_size` makes
//! read as no field.

use std::sync::Arc;

use gw_core::soft::SoftField;

use super::GpuSplats;

/// The field as uploaded, and `cs_project`'s group 3 binding it.
pub(super) struct SplatSoft {
    field: Arc<SoftField>,
    pub group: wgpu::BindGroup,
}

/// Group 3 of the splat render pipelines that place splats (`vs_main`).
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat soft layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        }],
    })
}

/// The stand-in groups for no field: for the render pipelines (`layout`)
/// and for `cs_project`, whose layout wgpu made.
pub(super) fn stand_ins(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    project: &wgpu::ComputePipeline,
) -> (wgpu::BindGroup, wgpu::BindGroup) {
    let view = texture(device, [1, 1, 1]).create_view(&Default::default());
    (
        group(device, layout, &view),
        group(device, &project.get_bind_group_layout(3), &view),
    )
}

fn texture(device: &wgpu::Device, [x, y, z]: [u32; 3]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("soft selection field"),
        size: wgpu::Extent3d {
            width: x,
            height: y,
            depth_or_array_layers: z,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::R16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("splat soft"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }],
    })
}

impl GpuSplats {
    /// Uploads `field` for `cs_project` if it isn't the one uploaded last
    /// (by `Arc`), or drops that one without a field. A field too big for
    /// the device's 3D textures isn't shown (the edit still uses it).
    pub(super) fn update_soft(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project: &wgpu::ComputePipeline,
        field: Option<&Arc<SoftField>>,
    ) {
        let Some(field) = field else {
            if self.soft.take().is_some() {
                self.changed();
            }
            return;
        };
        if self
            .soft
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(&s.field, field))
        {
            return;
        }
        let max = device.limits().max_texture_dimension_3d as usize;
        if field.dims.iter().any(|&n| n > max) {
            self.soft = None;
            return;
        }
        let dims = field.dims.map(|n| n as u32);
        let texture = texture(device, dims);
        let values: Vec<u16> = field
            .values
            .iter()
            .map(|&v| half::f16::from_f32(v).to_bits())
            .collect();
        queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&values),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(dims[0] * 2),
                rows_per_image: Some(dims[1]),
            },
            texture.size(),
        );
        let view = texture.create_view(&Default::default());
        // Project the splats again, even if nothing else changed.
        self.changed();
        self.soft = Some(SplatSoft {
            field: Arc::clone(field),
            group: group(device, &project.get_bind_group_layout(3), &view),
        });
    }
}
