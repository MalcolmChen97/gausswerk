//! Baking lit meshes into splat colors on the GPU (`bake.wgsl`): each
//! sample placed by `gw_core::bake::place` is shaded with the mesh pass's own
//! lighting from many directions and fitted with degree-3 spherical
//! harmonics. See `docs/design/mesh-to-splat.md`.

use glam::Vec3;
use gw_core::SplatCloud;
use gw_core::bake::{BAKED_FLOATS, Placement, Sample, to_cloud};
use gw_core::primitive::SplatStyle;

use super::{
    FrameCamera, Lighting, MeshDraw, SceneRenderer, frame_bind_group, lighting_source, mat3_padded,
};
use crate::LayerParams;

/// Nodes of the quadrature rule: Gauss-Legendre in cos θ (half of them are
/// shaded, the other half mirrored) times uniform in φ. Exact for
/// polynomials up to degree min(2 · 12 - 1, 24 - 1) = 23.
const THETA_NODES: usize = 12;
const PHI_NODES: usize = 24;

/// Samples per dispatch batch (and the size of the batch buffers).
const BATCH: usize = 1 << 16;
/// Dispatches (parts) per batch.
const MAX_JOBS: usize = 64;

/// How a bake turns light into splats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeSettings {
    /// Materials are shaded at least this rough: sharper highlights than
    /// degree-3 SH can hold ring, so they're blurred instead.
    pub min_roughness: f32,
    pub style: SplatStyle,
}

impl Default for BakeSettings {
    fn default() -> Self {
        Self {
            min_roughness: 0.5,
            style: SplatStyle::default(),
        }
    }
}

/// Mirrors `BakeSample` in `bake.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuSample {
    position: [f32; 4],
    rotation: [f32; 4],
    normal: [f32; 4],
    tangent: [f32; 4],
    uv: [f32; 4],
    footprint0: [f32; 4],
    footprint1: [f32; 4],
    color: [f32; 4],
}

impl From<&Sample> for GpuSample {
    fn from(s: &Sample) -> Self {
        let pair = |a: glam::Vec2, b: glam::Vec2| [a.x, a.y, b.x, b.y];
        Self {
            position: s.position.extend(1.0).to_array(),
            rotation: s.rotation.to_array(),
            normal: s.normal.extend(0.0).to_array(),
            tangent: s.tangent.to_array(),
            uv: pair(s.uv[0], s.uv[1]),
            footprint0: pair(s.uv_footprint[0][0], s.uv_footprint[0][1]),
            footprint1: pair(s.uv_footprint[1][0], s.uv_footprint[1][1]),
            color: s.color.to_array(),
        }
    }
}

/// Mirrors `Bake` in `bake.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeUniform {
    color: [[f32; 4]; 3],
    params: [f32; 4],
    range: [u32; 4],
}

/// The bake pipeline and its fixed buffers, made on the first bake.
pub(super) struct Baker {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
    directions: wgpu::Buffer,
    direction_count: u32,
}

impl Baker {
    pub(super) fn new(device: &wgpu::Device, renderer: &SceneRenderer) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bake.wgsl"),
            source: wgpu::ShaderSource::Wgsl(
                (lighting_source() + include_str!("tonemap.wgsl") + include_str!("bake.wgsl"))
                    .into(),
            ),
        });
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bake"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<BakeUniform>() as u64),
                    },
                    count: None,
                },
                storage(1, true),
                storage(2, true),
                storage(3, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bake"),
            bind_group_layouts: &[
                Some(&renderer.frame_layout),
                Some(&renderer.cache.material_layout),
                Some(&layout),
            ],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("bake"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("bake_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bake frame"),
            size: size_of::<super::FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let table = directions();
        let directions = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("bake directions"),
                contents: bytemuck::cast_slice(&table),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        Self {
            pipeline,
            layout,
            frame_buffer,
            directions,
            direction_count: table.len() as u32,
        }
    }
}

/// Nodes and weights of Gauss-Legendre quadrature on -1..1 with `n` nodes.
fn gauss_legendre(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            // Newton's method on P_n from a good first guess.
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
            let mut derivative = 0.0;
            for _ in 0..100 {
                // P_n(x) and P_{n-1}(x) by the three-term recurrence.
                let (mut p, mut prev) = (1.0, 0.0);
                for k in 1..=n {
                    let k = k as f64;
                    (p, prev) = (((2.0 * k - 1.0) * x * p - (k - 1.0) * prev) / k, p);
                }
                derivative = n as f64 * (x * p - prev) / (x * x - 1.0);
                let step = p / derivative;
                x -= step;
                if step.abs() < 1e-15 {
                    break;
                }
            }
            (x, 2.0 / ((1.0 - x * x) * derivative * derivative))
        })
        .collect()
}

/// The shaded half of the quadrature rule: directions with z > 0 (in the
/// disc's frame) and weights for the whole sphere, as `bake.wgsl` reads them.
fn directions() -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    for (z, w) in gauss_legendre(THETA_NODES) {
        if z <= 0.0 {
            continue;
        }
        let r = (1.0 - z * z).sqrt();
        for j in 0..PHI_NODES {
            let phi = std::f64::consts::TAU * (j as f64 + 0.5) / PHI_NODES as f64;
            let weight = w * std::f64::consts::TAU / PHI_NODES as f64;
            out.push([
                (r * phi.cos()) as f32,
                (r * phi.sin()) as f32,
                z as f32,
                weight as f32,
            ]);
        }
    }
    out
}

/// One dispatch: a run of a part's samples.
struct Job {
    /// Index into `Placement::parts`.
    part: usize,
    /// Samples in `Placement::samples`.
    start: usize,
    end: usize,
}

impl SceneRenderer {
    /// Bakes the meshes under `placement` (from `gw_core::bake::place` on a
    /// layer drawn with `layer`) into splats, lit by `lighting` as the mesh
    /// pass lights them, with `shadow_casters` casting the sun's shadows.
    /// The meshes must have been uploaded ([`SceneRenderer::sync_meshes`]);
    /// parts whose material isn't are left out. Waits for the GPU.
    #[allow(clippy::too_many_arguments)]
    pub fn bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        placement: &Placement,
        layer: &LayerParams,
        shadow_casters: &[MeshDraw],
        lighting: &Lighting,
        settings: &BakeSettings,
    ) -> SplatCloud {
        let mut baked = vec![0.0f32; placement.samples.len() * BAKED_FLOATS];
        if placement.samples.is_empty() {
            return to_cloud(placement, &baked, &settings.style);
        }
        if self.baker.is_none() {
            self.baker = Some(Baker::new(device, self));
        }

        // Lighting: the sun's shadow map and the frame uniform.
        let mut encoder = device.create_command_encoder(&Default::default());
        let draws = self.write_draws(device, queue, shadow_casters, Vec3::ZERO);
        let shadow = self.render_shadow_map(queue, &mut encoder, &draws, lighting.sun);
        let camera = FrameCamera {
            view_proj: glam::Mat4::IDENTITY,
            eye: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            orthographic: false,
        };
        let frame = self.frame_uniform(lighting, &shadow, &camera);
        let baker = self.baker.as_ref().expect("made above");
        queue.write_buffer(&baker.frame_buffer, 0, bytemuck::bytes_of(&frame));
        queue.submit([encoder.finish()]);
        let frame_group = frame_bind_group(
            device,
            &self.frame_layout,
            &baker.frame_buffer,
            &self.environment,
            &self.env_sampler,
            &self.shadow_view,
            &self.shadow_sampler,
        );

        // Split the parts into dispatches of at most a batch each.
        let mut jobs = Vec::new();
        for (i, part) in placement.parts.iter().enumerate() {
            if !self.cache.materials.contains_key(&part.material.id) {
                continue;
            }
            let mut start = part.samples.start;
            while start < part.samples.end {
                let end = (start + BATCH).min(part.samples.end);
                jobs.push(Job {
                    part: i,
                    start,
                    end,
                });
                start = end;
            }
        }

        let stride = u64::from(device.limits().min_uniform_buffer_offset_alignment)
            .max(size_of::<BakeUniform>() as u64);
        let buffer = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as U;
        let uniforms = buffer(
            "bake params",
            stride * MAX_JOBS as u64,
            U::UNIFORM | U::COPY_DST,
        );
        let samples = buffer(
            "bake samples",
            (BATCH * size_of::<GpuSample>()) as u64,
            U::STORAGE | U::COPY_DST,
        );
        let out_size = (BATCH * BAKED_FLOATS * 4) as u64;
        let output = buffer("bake output", out_size, U::STORAGE | U::COPY_SRC);
        let staging = buffer("bake staging", out_size, U::MAP_READ | U::COPY_DST);
        let bake_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bake"),
            layout: &baker.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<BakeUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: samples.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: baker.directions.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: output.as_entire_binding(),
                },
            ],
        });

        let tone = lighting.tone_mapping.shader_mode() as f32;
        let mut jobs = jobs.as_slice();
        while !jobs.is_empty() {
            // As many consecutive jobs as fit in a batch.
            let first = jobs[0].start;
            let mut n = 0;
            while n < jobs.len() && n < MAX_JOBS && jobs[n].end - first <= BATCH {
                n += 1;
            }
            let (batch, rest) = jobs.split_at(n);
            jobs = rest;
            let end = batch[n - 1].end;

            let gpu: Vec<GpuSample> = placement.samples[first..end]
                .iter()
                .map(GpuSample::from)
                .collect();
            queue.write_buffer(&samples, 0, bytemuck::cast_slice(&gpu));
            let mut params = vec![0u8; stride as usize * batch.len()];
            for (k, job) in batch.iter().enumerate() {
                let part = &placement.parts[job.part];
                let uniform = BakeUniform {
                    color: mat3_padded(layer.color * part.tint),
                    params: [
                        layer.opacity * part.opacity,
                        lighting.exposure.exp2(),
                        tone,
                        settings.min_roughness,
                    ],
                    range: [
                        (job.start - first) as u32,
                        (job.end - job.start) as u32,
                        baker.direction_count,
                        0,
                    ],
                };
                let at = k * stride as usize;
                params[at..at + size_of::<BakeUniform>()]
                    .copy_from_slice(bytemuck::bytes_of(&uniform));
            }
            queue.write_buffer(&uniforms, 0, &params);

            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&baker.pipeline);
                pass.set_bind_group(0, &frame_group, &[]);
                for (k, job) in batch.iter().enumerate() {
                    let material = &self.cache.materials[&placement.parts[job.part].material.id];
                    pass.set_bind_group(1, &material.bind_group, &[]);
                    pass.set_bind_group(2, &bake_group, &[(k as u64 * stride) as u32]);
                    pass.dispatch_workgroups((job.end - job.start).div_ceil(64) as u32, 1, 1);
                }
            }
            let bytes = ((end - first) * BAKED_FLOATS * 4) as u64;
            encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, bytes);
            queue.submit([encoder.finish()]);
            staging.map_async(wgpu::MapMode::Read, ..bytes, |r| {
                r.expect("mapping the bake output")
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("waiting for the bake");
            {
                let view = staging.get_mapped_range(..bytes).expect("mapped above");
                baked[first * BAKED_FLOATS..end * BAKED_FLOATS]
                    .copy_from_slice(bytemuck::cast_slice(&view));
            }
            staging.unmap();
        }
        to_cloud(placement, &baked, &settings.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SH basis of `bake.wgsl` / `splat.wgsl`, on the CPU.
    fn basis(d: [f64; 3]) -> [f64; 16] {
        let [x, y, z] = d;
        let (xx, yy, zz) = (x * x, y * y, z * z);
        let c1 = 0.4886025119029199;
        [
            0.28209479177387814,
            -c1 * y,
            c1 * z,
            -c1 * x,
            1.0925484305920792 * x * y,
            -1.0925484305920792 * y * z,
            0.31539156525252005 * (2.0 * zz - xx - yy),
            -1.0925484305920792 * x * z,
            0.5462742152960396 * (xx - yy),
            -0.5900435899266435 * y * (3.0 * xx - yy),
            2.890611442640554 * x * y * z,
            -0.4570457994644658 * y * (4.0 * zz - xx - yy),
            0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
            -0.4570457994644658 * x * (4.0 * zz - xx - yy),
            1.445305721320277 * z * (xx - yy),
            -0.5900435899266435 * x * (xx - 3.0 * yy),
        ]
    }

    #[test]
    fn gauss_legendre_integrates_polynomials() {
        let rule = gauss_legendre(THETA_NODES);
        assert!((rule.iter().map(|r| r.1).sum::<f64>() - 2.0).abs() < 1e-12);
        // ∫ x^22 over -1..1 = 2 / 23.
        let integral: f64 = rule.iter().map(|(x, w)| w * x.powi(22)).sum();
        assert!((integral - 2.0 / 23.0).abs() < 1e-12);
    }

    /// The rule, rotated anywhere, keeps the SH basis orthonormal: so
    /// projecting at world directions is the exact least-squares fit.
    #[test]
    fn rotated_rule_keeps_the_basis_orthonormal() {
        let rotation = glam::DQuat::from_euler(glam::EulerRot::YXZ, 0.7, -1.1, 0.4);
        let mut gram = [[0.0f64; 16]; 16];
        for d in directions() {
            let w = f64::from(d[3]);
            for z in [d[2], -d[2]] {
                let local = glam::DVec3::new(f64::from(d[0]), f64::from(d[1]), f64::from(z));
                let b = basis((rotation * local).to_array());
                for (row, bi) in gram.iter_mut().zip(b) {
                    for (g, bj) in row.iter_mut().zip(b) {
                        *g += w * bi * bj;
                    }
                }
            }
        }
        for (i, row) in gram.iter().enumerate() {
            for (j, g) in row.iter().enumerate() {
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((g - expected).abs() < 1e-5, "{i} {j}: {g}");
            }
        }
    }
}
