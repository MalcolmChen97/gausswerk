use glam::{Mat3, Mat4, Quat, Vec3};
use gw_core::SplatCloud;
use wgpu::util::DeviceExt as _;

use crate::radix_sort::{RadixSorter, SortBuffers};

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
    /// Highest spherical-harmonic degree to evaluate (0 = base color only).
    pub max_sh_degree: u32,
}

/// Mirrors `Uniforms` in `splat.wgsl`. `#[repr(C)]` fixes the field layout and
/// `Pod` lets bytemuck view the struct as plain bytes for upload.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    eye: [f32; 4],
    viewport: [f32; 2],
    focal: [f32; 2],
    flags: [u32; 4],
}

/// Mirrors `KeyParams` in `depth_keys.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct KeyParams {
    forward: [f32; 4],
    count: u32,
    groups_x: u32,
    _pad: [u32; 2],
}

/// GPU pipeline state shared by every splat cloud.
pub struct SplatRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    srgb_target: bool,
    key_pipeline: wgpu::ComputePipeline,
    sorter: RadixSorter,
}

/// A splat cloud uploaded to the GPU, plus what's needed to keep it sorted.
pub struct GpuSplats {
    count: u32,
    sh_degree: u32,
    sh_words: u32,
    bind_group: wgpu::BindGroup,
    sort: SortBuffers,
    key_params: wgpu::Buffer,
    key_bind_group: wgpu::BindGroup,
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

/// Bytes per splat of the covariance buffer, the largest buffer apart from SH.
const COV_BYTES: u64 = 24;

/// `u32` words per splat holding RGB f16 triples for SH degrees `0..=degree`.
fn sh_words(degree: u32) -> u32 {
    let coeffs = (degree + 1) * (degree + 1);
    (coeffs * 3).div_ceil(2)
}

/// Highest SH degree fully present in `sh_rest_count` extra coefficients.
fn sh_degree_of(sh_rest_count: usize) -> u32 {
    match sh_rest_count / 3 {
        15.. => 3,
        8.. => 2,
        3.. => 1,
        _ => 0,
    }
}

/// Splits a 1D workgroup count into 2D to respect the 65535-per-dimension limit.
fn dispatch_size(groups: u32) -> (u32, u32) {
    let x = groups.clamp(1, 65535);
    (x, groups.div_ceil(x))
}

impl SplatRenderer {
    /// Whether `device` can run the splat pipeline. WebGL2 has no storage
    /// buffers or compute shaders; the sort's scatter pass binds 5 buffers.
    pub fn is_supported(device: &wgpu::Device) -> bool {
        device.limits().max_storage_buffers_per_shader_stage >= 5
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
                storage(4),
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

        let key_shader = device.create_shader_module(wgpu::include_wgsl!("depth_keys.wgsl"));
        let key_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("splat depth keys"),
            layout: None,
            module: &key_shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        Self {
            pipeline,
            bind_group_layout,
            uniforms,
            srgb_target: target_format.is_srgb(),
            key_pipeline,
            sorter: RadixSorter::new(device),
        }
    }

    /// Converts `cloud` to the GPU layout and uploads it.
    ///
    /// If the SH coefficients don't fit in one buffer, lower degrees are kept
    /// and the rest dropped; see [`GpuSplats::sh_degree`].
    pub fn upload(
        &self,
        device: &wgpu::Device,
        cloud: &SplatCloud,
    ) -> Result<GpuSplats, UploadError> {
        let limits = device.limits();
        let max_bytes = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let max_splats = (max_bytes / COV_BYTES) as usize;
        let n = cloud.len();
        if n > max_splats {
            return Err(UploadError::TooLarge {
                splats: n,
                max_splats,
            });
        }

        let mut sh_degree = sh_degree_of(cloud.sh_rest_count);
        while sh_degree > 0 && u64::from(sh_words(sh_degree)) * 4 * n as u64 > max_bytes {
            sh_degree -= 1;
        }
        let words = sh_words(sh_degree);

        let mut centers: Vec<[f32; 4]> = Vec::with_capacity(n);
        let mut covs: Vec<f32> = Vec::with_capacity(n * 6);
        // Two f16 values per word, as `unpack2x16float` reads them (low half first).
        let mut sh: Vec<u16> = vec![0; n * words as usize * 2];
        let rest_per_channel = cloud.sh_rest_count / 3;
        let coeffs = ((sh_degree + 1) * (sh_degree + 1)) as usize;
        for i in 0..n {
            let [x, y, z] = cloud.positions[i];
            centers.push([x, y, z, sigmoid(cloud.opacities[i])]);
            covs.extend(covariance(cloud.scales[i], cloud.rotations[i]));

            let out = &mut sh[i * words as usize * 2..][..coeffs * 3];
            let rest = &cloud.sh_rest[i * cloud.sh_rest_count..][..cloud.sh_rest_count];
            for c in 0..3 {
                out[c] = half::f16::from_f32(0.5 + SH_C0 * cloud.sh_dc[i][c]).to_bits();
                for k in 1..coeffs {
                    // PLY stores f_rest channel-major: all red, then green, then blue.
                    let value = rest[c * rest_per_channel + k - 1];
                    out[k * 3 + c] = half::f16::from_f32(value).to_bits();
                }
            }
        }

        let storage = |label, contents: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                // A zero-length buffer can't be bound.
                contents: if contents.is_empty() {
                    &[0; 4]
                } else {
                    contents
                },
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let centers_buffer = storage("splat centers", bytemuck::cast_slice(&centers));
        let covs_buffer = storage("splat covariances", bytemuck::cast_slice(&covs));
        let sh_buffer = storage("splat SH", bytemuck::cast_slice(&sh));
        let sort = self
            .sorter
            .create_buffers(device, n as u32, wgpu::BufferUsages::empty());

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
                    resource: sort.values.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: sh_buffer.as_entire_binding(),
                },
            ],
        });

        let key_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat key params"),
            size: size_of::<KeyParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let key_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat depth keys"),
            layout: &self.key_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: key_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: centers_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: sort.keys.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: sort.values.as_entire_binding(),
                },
            ],
        });

        Ok(GpuSplats {
            count: n as u32,
            sh_degree,
            sh_words: words,
            bind_group,
            sort,
            key_params,
            key_bind_group,
            sorted_for: None,
        })
    }

    /// Updates uniforms and, if the view direction changed, records a GPU
    /// depth sort into `encoder`. Call once per frame before [`SplatRenderer::paint`].
    pub fn prepare(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) {
        let focal = frame.viewport_px[1] * 0.5 / (frame.fov_y * 0.5).tan();
        let eye = frame.view.inverse().w_axis;
        let uniforms = Uniforms {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            eye: eye.to_array(),
            viewport: frame.viewport_px,
            focal: [focal, focal],
            flags: [
                self.srgb_target as u32,
                frame.max_sh_degree.min(splats.sh_degree),
                splats.sh_words,
                0,
            ],
        };
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        // The camera looks down -Z, so world-space forward is minus the third
        // row of the view rotation. Only the direction matters for the order:
        // moving the camera shifts every depth by the same amount.
        let forward = -frame.view.row(2).truncate();
        if splats.count == 0 || splats.sorted_for == Some(forward) {
            return;
        }
        splats.sorted_for = Some(forward);

        let (groups_x, groups_y) = dispatch_size(splats.count.div_ceil(256));
        let params = KeyParams {
            forward: forward.extend(0.0).to_array(),
            count: splats.count,
            groups_x,
            _pad: [0; 2],
        };
        queue.write_buffer(&splats.key_params, 0, bytemuck::bytes_of(&params));
        {
            // The pass borrows `encoder` mutably; the block ends that borrow
            // before the sorter needs the encoder again.
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat depth keys"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.key_pipeline);
            pass.set_bind_group(0, &splats.key_bind_group, &[]);
            pass.dispatch_workgroups(groups_x, groups_y, 1);
        }
        self.sorter.encode(encoder, &splats.sort);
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

    /// Highest SH degree uploaded (lower than the file's if it didn't fit).
    pub fn sh_degree(&self) -> u32 {
        self.sh_degree
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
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
    use crate::radix_sort::tests::{device, read_u32s};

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

    #[test]
    fn sh_layout() {
        assert_eq!(sh_degree_of(0), 0);
        assert_eq!(sh_degree_of(9), 1);
        assert_eq!(sh_degree_of(45), 3);
        assert_eq!(sh_words(0), 2);
        assert_eq!(sh_words(3), 24);
    }

    /// Uploads splats along a line and checks the GPU order is back to front.
    #[test]
    fn gpu_sort_orders_back_to_front() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let n = 5000;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            // Scrambled depths along +Z, including negative ones.
            let z = ((i * 7919) % n) as f32 - 1000.0;
            cloud.positions.push([0.0, 0.0, z]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &cloud).unwrap();

        // Camera at the origin looking down +Z (glam's look_to wants a direction).
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y);
        let frame = FrameParams {
            view,
            proj: Mat4::IDENTITY,
            viewport_px: [100.0, 100.0],
            fov_y: 1.0,
            max_sh_degree: 0,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(&queue, &mut encoder, &mut splats, &frame);
        queue.submit([encoder.finish()]);

        let order = read_u32s(&device, &queue, &splats.sort.values, n);
        let depths: Vec<f32> = order
            .iter()
            .map(|&i| cloud.positions[i as usize][2])
            .collect();
        assert!(depths.windows(2).all(|w| w[0] >= w[1]), "not back to front");
        let mut seen = order.clone();
        seen.sort_unstable();
        assert!(seen.iter().copied().eq(0..n as u32), "not a permutation");
    }
}
