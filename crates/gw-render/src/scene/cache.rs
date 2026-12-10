//! GPU copies of mesh geometry, textures and materials, kept by their
//! [`Id`]s: uploaded once, shared by every node and layer that uses them,
//! and dropped when no layer refers to them any more.

use std::collections::{HashMap, HashSet};

use glam::Vec3;
use gw_core::mesh::{AlphaMode, Filter, Id, Material, MeshScene, Primitive, Sampler, Wrap};
use wgpu::util::DeviceExt as _;

use super::mipmap::MipGenerator;

/// Mirrors the vertex inputs of `mesh.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv0: [f32; 2],
    uv1: [f32; 2],
    color: [f32; 4],
    tangent: [f32; 4],
}

impl Vertex {
    pub(super) const ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x2,
        3 => Float32x2,
        4 => Float32x4,
        5 => Float32x4,
    ];

    pub(super) fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: size_of::<Self>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

pub(crate) struct GpuPrimitive {
    pub vertices: wgpu::Buffer,
    pub indices: wgpu::Buffer,
    pub index_count: u32,
    pub min: Vec3,
    pub max: Vec3,
    pub material: Id,
}

pub(crate) struct GpuMaterial {
    pub bind_group: wgpu::BindGroup,
    pub blend: bool,
    /// Alpha-masked (`AlphaMode::Mask`).
    pub masked: bool,
    pub double_sided: bool,
}

/// Mirrors `Material` in `material.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
    base_color: [f32; 4],
    emissive: [f32; 4],
    factors: [f32; 4],
    alpha: [f32; 4],
    textures: [u32; 4],
    uv_transforms: [[f32; 4]; 10],
}

/// Some of a primitive's triangles, drawn in its place: the faces left to
/// draw while some are hidden. [`super::MeshDraw::primitive`] names it by
/// `id`; it shares the primitive's vertices.
#[derive(Clone, Debug)]
pub struct FaceSubset {
    pub id: Id,
    pub primitive: Id,
    /// Vertex indices into the primitive, three per triangle (not empty).
    pub indices: std::sync::Arc<[u32]>,
}

pub(crate) struct MeshCache {
    pub primitives: HashMap<Id, GpuPrimitive>,
    pub materials: HashMap<Id, GpuMaterial>,
    /// By texture id and whether it is viewed as sRGB.
    textures: HashMap<(Id, bool), wgpu::TextureView>,
    samplers: HashMap<Sampler, wgpu::Sampler>,
    /// 1×1 stand-ins for missing textures: white, and a flat normal.
    white: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    pub material_layout: wgpu::BindGroupLayout,
}

impl MeshCache {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let pixel = |label, rgba: [u8; 4]| {
            device
                .create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    &rgba,
                )
                .create_view(&Default::default())
        };
        let mut entries = vec![wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: super::SHADING,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }];
        for k in 0..5 {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 1 + 2 * k,
                visibility: super::SHADING,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 2 + 2 * k,
                visibility: super::SHADING,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material"),
            entries: &entries,
        });
        Self {
            primitives: HashMap::new(),
            materials: HashMap::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            white: pixel("white", [255; 4]),
            flat_normal: pixel("flat normal", [128, 128, 255, 255]),
            material_layout,
        }
    }

    /// Uploads whatever `scenes` and `subsets` use that isn't on the GPU
    /// yet, and drops what none of them uses any more.
    pub(super) fn sync<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mips: &mut MipGenerator,
        scenes: impl Iterator<Item = &'a MeshScene>,
        subsets: &[FaceSubset],
    ) {
        let mut used_primitives = HashSet::new();
        let mut used_materials = HashSet::new();
        let mut used_textures = HashSet::new();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mesh upload"),
        });
        for scene in scenes {
            for mesh in scene.nodes.iter().filter_map(|n| n.mesh.as_ref()) {
                for p in &mesh.primitives {
                    used_primitives.insert(p.id);
                    used_materials.insert(p.material.id);
                    for (t, srgb) in p.material.textures() {
                        used_textures.insert((t.texture.id, srgb));
                    }
                    self.primitives
                        .entry(p.id)
                        .or_insert_with(|| upload_primitive(device, p));
                    if !self.materials.contains_key(&p.material.id) {
                        let gpu =
                            self.upload_material(device, queue, &mut encoder, mips, &p.material);
                        self.materials.insert(p.material.id, gpu);
                    }
                }
            }
        }
        queue.submit([encoder.finish()]);
        for s in subsets.iter().filter(|s| !s.indices.is_empty()) {
            let Some(base) = self.primitives.get(&s.primitive) else {
                continue;
            };
            used_primitives.insert(s.id);
            if self.primitives.contains_key(&s.id) {
                continue;
            }
            let subset = GpuPrimitive {
                // A handle to the same buffer.
                vertices: base.vertices.clone(),
                indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("shown faces"),
                    contents: bytemuck::cast_slice(&s.indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
                index_count: s.indices.len() as u32,
                min: base.min,
                max: base.max,
                material: base.material,
            };
            self.primitives.insert(s.id, subset);
        }
        self.primitives.retain(|id, _| used_primitives.contains(id));

        self.materials.retain(|id, _| used_materials.contains(id));
        self.textures.retain(|key, _| used_textures.contains(key));
    }

    fn upload_material(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        mips: &mut MipGenerator,
        m: &Material,
    ) -> GpuMaterial {
        let slots = [
            (&m.base_color_texture, true),
            (&m.metallic_roughness_texture, false),
            (&m.normal_texture, false),
            (&m.occlusion_texture, false),
            (&m.emissive_texture, true),
        ];
        let mut uniform = MaterialUniform {
            base_color: m.base_color,
            emissive: [
                m.emissive[0],
                m.emissive[1],
                m.emissive[2],
                m.unlit as u32 as f32,
            ],
            factors: [
                m.metallic,
                m.roughness,
                m.normal_scale,
                m.occlusion_strength,
            ],
            alpha: match m.alpha_mode {
                AlphaMode::Opaque => [0.0, 0.0, 0.0, 0.0],
                AlphaMode::Mask(cutoff) => [1.0, cutoff, 0.0, 0.0],
                AlphaMode::Blend => [2.0, 0.0, 0.0, 0.0],
            },
            textures: [0; 4],
            uv_transforms: [[0.0; 4]; 10],
        };
        uniform.alpha[2] = m.double_sided as u32 as f32;
        let mut views = Vec::new();
        let mut samplers = Vec::new();
        for (k, (texture, srgb)) in slots.into_iter().enumerate() {
            let [c0, c1, c2] = texture
                .as_ref()
                .map_or(gw_core::mesh::TextureRef::IDENTITY_TRANSFORM, |t| {
                    t.transform
                });
            uniform.uv_transforms[2 * k] = [c0[0], c0[1], c1[0], c1[1]];
            uniform.uv_transforms[2 * k + 1] = [c2[0], c2[1], 0.0, 0.0];
            match texture {
                Some(t) => {
                    uniform.textures[0] |= 1 << k;
                    if t.uv_set == 1 {
                        uniform.textures[1] |= 1 << k;
                    }
                    let view = self
                        .textures
                        .entry((t.texture.id, srgb))
                        .or_insert_with(|| {
                            upload_texture(device, queue, encoder, mips, &t.texture, srgb)
                        });
                    views.push(view.clone());
                    let sampler = self
                        .samplers
                        .entry(t.sampler)
                        .or_insert_with(|| create_sampler(device, &t.sampler))
                        .clone();
                    samplers.push(sampler);
                }
                None => {
                    let default = if k == 2 {
                        &self.flat_normal
                    } else {
                        &self.white
                    };
                    views.push(default.clone());
                    let sampler = self
                        .samplers
                        .entry(Sampler::default())
                        .or_insert_with(|| create_sampler(device, &Sampler::default()))
                        .clone();
                    samplers.push(sampler);
                }
            }
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("material"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }];
        for k in 0..5 {
            entries.push(wgpu::BindGroupEntry {
                binding: 1 + 2 * k as u32,
                resource: wgpu::BindingResource::TextureView(&views[k]),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 2 + 2 * k as u32,
                resource: wgpu::BindingResource::Sampler(&samplers[k]),
            });
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&m.name),
            layout: &self.material_layout,
            entries: &entries,
        });
        GpuMaterial {
            bind_group,
            blend: m.alpha_mode == AlphaMode::Blend,
            masked: matches!(m.alpha_mode, AlphaMode::Mask(_)),
            double_sided: m.double_sided,
        }
    }
}

fn upload_primitive(device: &wgpu::Device, p: &Primitive) -> GpuPrimitive {
    let n = p.positions.len();
    let attr = |i: usize, values: &Option<Vec<[f32; 2]>>| values.as_ref().map(|v| v[i]);
    let vertices: Vec<Vertex> = (0..n)
        .map(|i| {
            let uv0 = attr(i, &p.uvs[0]).unwrap_or_default();
            Vertex {
                position: p.positions[i],
                normal: p.normals[i],
                uv0,
                uv1: attr(i, &p.uvs[1]).unwrap_or(uv0),
                color: p.colors.as_ref().map_or([1.0; 4], |c| c[i]),
                tangent: p.tangents.as_ref().map_or([0.0; 4], |t| t[i]),
            }
        })
        .collect();
    GpuPrimitive {
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh indices"),
            contents: bytemuck::cast_slice(&p.indices),
            // Also read by the face image (`face_ids.wgsl`).
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE,
        }),
        index_count: p.indices.len() as u32,
        min: p.min,
        max: p.max,
        material: p.material.id,
    }
}

fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    mips: &mut MipGenerator,
    texture: &gw_core::mesh::Texture,
    srgb: bool,
) -> wgpu::TextureView {
    let (w, h) = (texture.width.max(1), texture.height.max(1));
    let format = if srgb {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let gpu = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&texture.name),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 32 - w.max(h).leading_zeros(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    queue.write_texture(
        gpu.as_image_copy(),
        &texture.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        gpu.size(),
    );
    mips.generate(device, encoder, &gpu);
    gpu.create_view(&Default::default())
}

fn create_sampler(device: &wgpu::Device, s: &Sampler) -> wgpu::Sampler {
    let wrap = |w| match w {
        Wrap::Repeat => wgpu::AddressMode::Repeat,
        Wrap::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
        Wrap::ClampToEdge => wgpu::AddressMode::ClampToEdge,
    };
    let filter = |f| match f {
        Filter::Nearest => wgpu::FilterMode::Nearest,
        Filter::Linear => wgpu::FilterMode::Linear,
    };
    let linear_everywhere = s.min == Filter::Linear && s.mag == Filter::Linear;
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("material sampler"),
        address_mode_u: wrap(s.wrap_u),
        address_mode_v: wrap(s.wrap_v),
        mag_filter: filter(s.mag),
        min_filter: filter(s.min),
        mipmap_filter: match s.mip {
            Filter::Nearest => wgpu::MipmapFilterMode::Nearest,
            Filter::Linear => wgpu::MipmapFilterMode::Linear,
        },
        // Anisotropic filtering needs linear filtering throughout.
        anisotropy_clamp: if linear_everywhere && s.mip == Filter::Linear {
            8
        } else {
            1
        },
        ..Default::default()
    })
}
