use glam::{Mat3, Mat4, Quat, Vec3};
use gw_core::SplatCloud;
use wgpu::util::DeviceExt as _;

use crate::sort::DepthSorter;

/// Zeroth-order spherical-harmonic basis constant.
const SH_C0: f32 = 0.282_094_8;

/// Per-frame camera data for [`SplatRenderer::prepare`].
#[derive(Debug, Clone, Copy)]
pub struct FrameParams {
    pub view: Mat4,
    pub proj: Mat4,
    /// Viewport size in physical pixels.
    pub viewport_px: [f32; 2],
    /// Vertical field of view, in radians.
    pub fov_y: f32,
}

/// Mirrors `Uniforms` in `splat.wgsl`. `#[repr(C)]` fixes the field layout and
/// `Pod` lets bytemuck view the struct as plain bytes for upload.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    viewport: [f32; 2],
    focal: [f32; 2],
    flags: [u32; 4],
}

/// GPU pipeline state shared by every splat cloud.
pub struct SplatRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    srgb_target: bool,
}

/// A splat cloud uploaded to the GPU, plus what's needed to keep it sorted.
pub struct GpuSplats {
    count: u32,
    order_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    positions: Vec<Vec3>,
    sorter: DepthSorter,
    order: Vec<u32>,
    /// View direction of the last sort; `None` forces a re-sort.
    sorted_for: Option<Vec3>,
}

#[derive(Debug)]
pub enum UploadError {
    /// The cloud does not fit in one storage buffer on this device.
    TooLarge { splats: usize, max_splats: usize },
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { splats, max_splats } => write!(
                f,
                "{splats} splats exceed this GPU's buffer limit of {max_splats} splats"
            ),
        }
    }
}

impl std::error::Error for UploadError {}

impl SplatRenderer {
    /// Whether `device` can run the splat pipeline. WebGL2 has no storage buffers.
    pub fn is_supported(device: &wgpu::Device) -> bool {
        device.limits().max_storage_buffers_per_shader_stage >= 3
    }

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("splat.wgsl"));

        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splat bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage(1),
                storage(2),
                storage(3),
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("splat pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat uniforms"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            bind_group_layout,
            uniforms,
            srgb_target: target_format.is_srgb(),
        }
    }

    /// Converts `cloud` to the GPU layout and uploads it.
    pub fn upload(
        &self,
        device: &wgpu::Device,
        cloud: &SplatCloud,
    ) -> Result<GpuSplats, UploadError> {
        let limits = device.limits();
        // The covariance buffer is the largest, at 24 bytes per splat.
        let max_bytes = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let max_splats = (max_bytes / 24) as usize;
        if cloud.len() > max_splats {
            return Err(UploadError::TooLarge {
                splats: cloud.len(),
                max_splats,
            });
        }

        let mut centers: Vec<[u32; 4]> = Vec::with_capacity(cloud.len());
        let mut covs: Vec<f32> = Vec::with_capacity(cloud.len() * 6);
        for i in 0..cloud.len() {
            let [x, y, z] = cloud.positions[i];
            centers.push([
                x.to_bits(),
                y.to_bits(),
                z.to_bits(),
                pack_color(cloud.sh_dc[i], cloud.opacities[i]),
            ]);
            covs.extend(covariance(cloud.scales[i], cloud.rotations[i]));
        }

        let storage = |label, contents: &[u8], extra| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::STORAGE | extra,
            })
        };
        let centers_buffer = storage(
            "splat centers",
            bytemuck::cast_slice(&centers),
            wgpu::BufferUsages::empty(),
        );
        let covs_buffer = storage(
            "splat covariances",
            bytemuck::cast_slice(&covs),
            wgpu::BufferUsages::empty(),
        );
        // Start in index order; the first `prepare` sorts it. A zero-length
        // buffer can't be bound, so always allocate at least one entry.
        let initial: Vec<u32> = (0..cloud.len().max(1) as u32).collect();
        let order_buffer = storage(
            "splat order",
            bytemuck::cast_slice(&initial),
            wgpu::BufferUsages::COPY_DST,
        );

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: centers_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: covs_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: order_buffer.as_entire_binding(),
                },
            ],
        });

        Ok(GpuSplats {
            count: cloud.len() as u32,
            order_buffer,
            bind_group,
            positions: cloud.positions.iter().map(|&p| Vec3::from(p)).collect(),
            sorter: DepthSorter::default(),
            order: Vec::new(),
            sorted_for: None,
        })
    }

    /// Updates uniforms and re-sorts `splats` if the view direction changed.
    /// Call once per frame before [`SplatRenderer::paint`].
    pub fn prepare(&self, queue: &wgpu::Queue, splats: &mut GpuSplats, frame: &FrameParams) {
        let focal = frame.viewport_px[1] * 0.5 / (frame.fov_y * 0.5).tan();
        let uniforms = Uniforms {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            viewport: frame.viewport_px,
            focal: [focal, focal],
            flags: [self.srgb_target as u32, 0, 0, 0],
        };
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        // The camera looks down -Z, so world-space forward is minus the third
        // row of the view rotation.
        let forward = -frame.view.row(2).truncate();
        if splats.count > 0 && splats.sorted_for != Some(forward) {
            splats
                .sorter
                .sort(&splats.positions, forward, &mut splats.order);
            queue.write_buffer(&splats.order_buffer, 0, bytemuck::cast_slice(&splats.order));
            splats.sorted_for = Some(forward);
        }
    }

    /// Records the draw into `pass`. The viewport must already be set to the
    /// area the splats should cover.
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>, splats: &GpuSplats) {
        if splats.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &splats.bind_group, &[]);
        pass.draw(0..4, 0..splats.count);
    }
}

impl GpuSplats {
    pub fn len(&self) -> usize {
        self.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Base color from the SH DC term plus sigmoid opacity, packed as RGBA8.
fn pack_color(dc: [f32; 3], opacity: f32) -> u32 {
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let alpha = 1.0 / (1.0 + (-opacity).exp());
    u32::from_le_bytes([
        to_u8(0.5 + SH_C0 * dc[0]),
        to_u8(0.5 + SH_C0 * dc[1]),
        to_u8(0.5 + SH_C0 * dc[2]),
        to_u8(alpha),
    ])
}

/// 3D covariance `R S Sᵀ Rᵀ` as its upper triangle: xx, xy, xz, yy, yz, zz.
fn covariance(log_scale: [f32; 3], rot_wxyz: [f32; 4]) -> [f32; 6] {
    let [w, x, y, z] = rot_wxyz;
    let q = Quat::from_xyzw(x, y, z, w).normalize();
    let q = if q.is_finite() { q } else { Quat::IDENTITY };
    let s = Vec3::from(log_scale).exp();
    // Scaling the rotation's columns gives M = R S, so M Mᵀ = R S Sᵀ Rᵀ.
    let r = Mat3::from_quat(q);
    let m = Mat3::from_cols(r.x_axis * s.x, r.y_axis * s.y, r.z_axis * s.z);
    let c = m * m.transpose();
    [
        c.x_axis.x, c.y_axis.x, c.z_axis.x, c.y_axis.y, c.z_axis.y, c.z_axis.z,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covariance_of_axis_aligned_splat() {
        let c = covariance([0.0, 2f32.ln(), 3f32.ln()], [1.0, 0.0, 0.0, 0.0]);
        let expected = [1.0, 0.0, 0.0, 4.0, 0.0, 9.0];
        for (a, b) in c.iter().zip(expected) {
            assert!((a - b).abs() < 1e-5, "{c:?}");
        }
    }

    #[test]
    fn covariance_of_rotated_splat() {
        // 90° about Z swaps the x and y extents.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let c = covariance([2f32.ln(), 0.0, 0.0], [h, 0.0, 0.0, h]);
        assert!(
            (c[0] - 1.0).abs() < 1e-5 && (c[3] - 4.0).abs() < 1e-5,
            "{c:?}"
        );
    }
}
