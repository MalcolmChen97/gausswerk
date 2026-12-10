//! Environment maps on the GPU: the map itself (with mips) for the
//! background, a GGX-prefiltered copy for specular reflections, and
//! spherical-harmonic irradiance (computed on the CPU) for diffuse light.

use std::f32::consts::PI;

use glam::Vec3;
use gw_core::environment::HdrImage;
pub use gw_core::environment::default_sky;

use super::mipmap::MipGenerator;

/// Width of the prefiltered map's top level (roughness 0).
const SPECULAR_WIDTH: u32 = 1024;
/// Roughness levels of the prefiltered map: 0, 1/6, …, 1.
pub(crate) const SPECULAR_LEVELS: u32 = 7;
/// Widest environment map kept; wider ones are halved on upload.
const MAX_SOURCE_WIDTH: u32 = 4096;
/// GGX samples per prefiltered texel.
const PREFILTER_SAMPLES: u32 = 96;

/// Irradiance / π of an equirectangular environment as degree-2 spherical
/// harmonics (rgb per coefficient, padded to vec4), so a diffuse surface's
/// light is a dot product (Ramamoorthi & Hanrahan 2001). Uses the same
/// basis and directions as `env_irradiance` in `frame.wgsl`.
pub fn irradiance_sh(image: &HdrImage) -> [[f32; 4]; 9] {
    // A small copy is plenty for such low frequencies.
    let mut coeffs = [Vec3::ZERO; 9];
    let step = (image.width / 256).max(1);
    let (w, h) = (image.width / step, image.height / step);
    let d_phi = 2.0 * PI / w as f32;
    let d_theta = PI / h as f32;
    for y in 0..h {
        let theta = (y as f32 + 0.5) * d_theta;
        let weight = theta.sin() * d_theta * d_phi;
        for x in 0..w {
            let phi = ((x as f32 + 0.5) / w as f32 - 0.5) * 2.0 * PI;
            let d = Vec3::new(
                theta.sin() * phi.sin(),
                theta.cos(),
                -theta.sin() * phi.cos(),
            );
            let radiance = Vec3::from(image.pixels[(y * step * image.width + x * step) as usize]);
            for (c, b) in coeffs.iter_mut().zip(sh_basis(d)) {
                *c += radiance * (b * weight);
            }
        }
    }
    // Convolving with the cosine lobe scales band l by A_l (π, 2π/3, π/4);
    // dividing by π gives irradiance / π.
    let bands = [
        1.0,
        2.0 / 3.0,
        2.0 / 3.0,
        2.0 / 3.0,
        0.25,
        0.25,
        0.25,
        0.25,
        0.25,
    ];
    let mut out = [[0.0; 4]; 9];
    for i in 0..9 {
        out[i] = (coeffs[i] * bands[i]).extend(0.0).to_array();
    }
    out
}

/// The basis of `env_irradiance` in `frame.wgsl` (no 3DGS sign flips, unlike
/// the bake's).
fn sh_basis(d: Vec3) -> [f32; 9] {
    [
        0.282095,
        0.488603 * d.y,
        0.488603 * d.z,
        0.488603 * d.x,
        1.092548 * d.x * d.y,
        1.092548 * d.y * d.z,
        0.315392 * (3.0 * d.z * d.z - 1.0),
        1.092548 * d.x * d.z,
        0.546274 * (d.x * d.x - d.y * d.y),
    ]
}

/// The environment map lighting meshes and drawn behind them, as uploaded.
pub(super) struct Environment {
    pub(super) gpu: GpuEnvironment,
    pub(super) sampler: wgpu::Sampler,
    /// The loaded map's id; `None` for the default sky.
    id: Option<gw_core::mesh::Id>,
    prefilter: Prefilter,
}

impl Environment {
    /// The default sky.
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, mips: &mut MipGenerator) -> Self {
        let prefilter = Prefilter::new(device);
        Self {
            gpu: upload(device, queue, &default_sky(), mips, &prefilter),
            sampler: env_sampler(device),
            id: None,
            prefilter,
        }
    }

    /// Uploads `image` (`None`: the default sky) unless it's the one
    /// uploaded already: whether it uploads, so the frame's bind group is
    /// made again.
    pub(super) fn set(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: Option<&HdrImage>,
        mips: &mut MipGenerator,
    ) -> bool {
        let id = image.map(|i| i.id);
        if id == self.id {
            return false;
        }
        let sky;
        let image = match image {
            Some(image) => image,
            None => {
                sky = default_sky();
                &sky
            }
        };
        self.gpu = upload(device, queue, image, mips, &self.prefilter);
        self.id = id;
        true
    }
}

/// The GPU side of an environment map.
pub(crate) struct GpuEnvironment {
    pub source: wgpu::TextureView,
    pub specular: wgpu::TextureView,
    pub sh: [[f32; 4]; 9],
}

/// Mirrors `Params` in `prefilter.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PrefilterParams {
    roughness: f32,
    sample_count: u32,
    source_size: [f32; 2],
    source_mips: f32,
    _pad: [f32; 3],
}

pub(crate) struct Prefilter {
    pipeline: wgpu::ComputePipeline,
    sampler: wgpu::Sampler,
}

impl Prefilter {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("prefilter.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("prefilter.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("environment prefilter"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            pipeline,
            sampler: env_sampler(device),
        }
    }
}

/// Wraps around horizontally, clamps at the poles.
pub(crate) fn env_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("environment sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

fn mip_count(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

/// Uploads `image` and prefilters it.
pub(crate) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &HdrImage,
    mips: &mut MipGenerator,
    prefilter: &Prefilter,
) -> GpuEnvironment {
    let sh = irradiance_sh(image);
    let max_width = MAX_SOURCE_WIDTH.min(device.limits().max_texture_dimension_2d);
    // `downsampled_to` takes the image by value, so only big ones are copied.
    let small;
    let image = if image.width > max_width {
        small = HdrImage::new(
            image.name.clone(),
            image.width,
            image.height,
            image.pixels.clone(),
        )
        .downsampled_to(max_width);
        &small
    } else {
        image
    };
    let (w, h) = (image.width.max(1), image.height.max(1));
    let source_mips = mip_count(w, h);
    let format = wgpu::TextureFormat::Rgba16Float;
    let source = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("environment"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: source_mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let halves: Vec<u16> = image
        .pixels
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .map(|v| half::f16::from_f32(v.min(65000.0)).to_bits())
        .collect();
    queue.write_texture(
        source.as_image_copy(),
        bytemuck::cast_slice(&halves),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 8),
            rows_per_image: Some(h),
        },
        source.size(),
    );

    let spec_w = SPECULAR_WIDTH
        .min(w.next_power_of_two())
        .max(1 << SPECULAR_LEVELS);
    let specular = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("environment (prefiltered)"),
        size: wgpu::Extent3d {
            width: spec_w,
            height: spec_w / 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: SPECULAR_LEVELS,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("environment upload"),
    });
    mips.generate(device, &mut encoder, &source);
    let source_view = source.create_view(&Default::default());
    let layout = prefilter.pipeline.get_bind_group_layout(0);
    for level in 0..SPECULAR_LEVELS {
        let params = PrefilterParams {
            roughness: level as f32 / (SPECULAR_LEVELS - 1) as f32,
            sample_count: PREFILTER_SAMPLES,
            source_size: [w as f32, h as f32],
            source_mips: source_mips as f32,
            _pad: [0.0; 3],
        };
        let buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("prefilter params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let target = specular.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("prefilter"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&prefilter.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&target),
                },
            ],
        });
        let (lw, lh) = ((spec_w >> level).max(1), ((spec_w / 2) >> level).max(1));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("prefilter"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&prefilter.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(lw.div_ceil(8), lh.div_ceil(8), 1);
    }
    queue.submit([encoder.finish()]);

    GpuEnvironment {
        source: source_view,
        specular: specular.create_view(&Default::default()),
        sh,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_environment_gives_uniform_irradiance() {
        let image = HdrImage::new("white", 64, 32, vec![[1.0; 3]; 64 * 32]);
        let sh = irradiance_sh(&image);
        // Irradiance / π of a uniform unit sky is 1 in every direction.
        for d in [Vec3::X, Vec3::Y, -Vec3::Z, Vec3::new(0.6, -0.8, 0.0)] {
            let e: f32 = sh_basis(d).iter().zip(&sh).map(|(b, c)| b * c[0]).sum();
            assert!((e - 1.0).abs() < 0.01, "{d}: {e}");
        }
    }

    #[test]
    fn sky_is_brighter_above() {
        let sh = irradiance_sh(&default_sky());
        let eval = |d: Vec3| -> f32 { sh_basis(d).iter().zip(&sh).map(|(b, c)| b * c[1]).sum() };
        assert!(eval(Vec3::Y) > 2.0 * eval(-Vec3::Y));
    }
}
