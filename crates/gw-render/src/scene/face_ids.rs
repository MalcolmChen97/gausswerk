//! The nearest mesh face per pixel, drawn on the GPU and read back: what
//! selecting faces with the Surface depth limit (or by a click) tests
//! against. The same image as `gw_core::faces::render_faces`, which takes
//! far longer on heavy meshes.

use std::collections::HashMap;

use glam::Mat4;
use gw_core::mesh::{Id, Primitive};
use wgpu::util::DeviceExt as _;

use super::cache::MeshCache;

/// A placed primitive to draw into a face image.
pub struct FaceIdDraw<'a> {
    pub primitive: &'a Primitive,
    /// Model to world.
    pub matrix: Mat4,
    /// The number of its first face in the image.
    pub first: u32,
    /// Bits of its hidden faces, which are left out.
    pub hidden: Option<&'a [u32]>,
}

/// Mirrors `Draw` in `face_ids.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    to_clip: [[f32; 4]; 4],
    first: u32,
    has_hidden: u32,
    size: [f32; 2],
}

const ID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub(crate) struct FaceIdRenderer {
    layout: wgpu::BindGroupLayout,
    faces: wgpu::RenderPipeline,
    points: wgpu::RenderPipeline,
    /// Vertex positions by primitive id, packed (the mesh cache's vertex
    /// buffers interleave every attribute, too big to bind for heavy
    /// meshes), made on first need.
    positions: HashMap<Id, wgpu::Buffer>,
    /// Bound for primitives without hidden faces.
    no_hidden: wgpu::Buffer,
}

impl FaceIdRenderer {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("face_ids.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("face_ids.wgsl").into()),
        });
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
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("face ids"),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("face ids"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("face ids"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_face"),
                    compilation_options: Default::default(),
                    targets: &[Some(ID_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            faces: pipeline("vs_face", wgpu::PrimitiveTopology::TriangleList),
            points: pipeline("vs_point", wgpu::PrimitiveTopology::PointList),
            layout,
            positions: HashMap::new(),
            no_hidden: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("no hidden faces"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
        }
    }

    /// The image of the nearest face per pixel (rows top to bottom,
    /// `u32::MAX` where none is) of `draws` seen through `view_proj`, `size`
    /// pixels big. Waits for the GPU. `None` if a draw's primitive isn't in
    /// `cache` or is too big to bind, or the image too big for a texture.
    pub(super) fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cache: &MeshCache,
        view_proj: Mat4,
        [width, height]: [u32; 2],
        draws: &[FaceIdDraw],
    ) -> Option<Vec<u32>> {
        let limits = device.limits();
        let max_side = limits.max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max_side || height > max_side {
            return None;
        }
        self.positions
            .retain(|id, _| cache.primitives.contains_key(id));
        let bind_groups = draws
            .iter()
            .map(|d| self.bind_draw(device, cache, view_proj, [width, height], d))
            .collect::<Option<Vec<_>>>()?;

        let texture = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let ids = texture(
            "face ids",
            ID_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            "face id depth",
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("face ids"),
        });
        {
            let ids_view = ids.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("face ids"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ids_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(u32::MAX),
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            // Faces first, so a point only wins where it's nearer.
            pass.set_pipeline(&self.faces);
            for (bind_group, triangles) in &bind_groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..triangles * 3, 0..1);
            }
            pass.set_pipeline(&self.points);
            for (bind_group, triangles) in &bind_groups {
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..*triangles, 0..1);
            }
        }
        // Rows are copied 256-byte aligned, and packed again once read.
        let row = width * 4;
        let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("face ids readback"),
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            ids.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            ids.size(),
        );
        queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let out = {
            let bytes = staging.get_mapped_range(..).ok()?;
            let mut out = Vec::with_capacity((width * height) as usize);
            for r in bytes.chunks_exact(padded as usize) {
                out.extend_from_slice(bytemuck::cast_slice(&r[..row as usize]));
            }
            out
        };
        staging.unmap();
        Some(out)
    }

    /// `d`'s bind group and triangle count, its positions uploaded if they
    /// aren't yet. `None` if its primitive isn't in `cache` or is too big
    /// to bind.
    fn bind_draw(
        &mut self,
        device: &wgpu::Device,
        cache: &MeshCache,
        view_proj: Mat4,
        [width, height]: [u32; 2],
        d: &FaceIdDraw,
    ) -> Option<(wgpu::BindGroup, u32)> {
        let max_binding = device.limits().max_storage_buffer_binding_size;
        let p = d.primitive;
        let gpu = cache.primitives.get(&p.id)?;
        let positions_size = (p.positions.len() * 12) as u64;
        if gpu.indices.size() > max_binding || positions_size > max_binding {
            return None;
        }
        let positions = self.positions.entry(p.id).or_insert_with(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("face id positions"),
                contents: bytemuck::cast_slice(&p.positions),
                usage: wgpu::BufferUsages::STORAGE,
            })
        });
        let triangles = p.indices.len() / 3;
        // Every word the shader may read, even if the bits stop short.
        let hidden = d.hidden.map(|words| {
            let mut words = words.to_vec();
            words.resize(triangles.div_ceil(32).max(1), 0);
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("hidden faces"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::STORAGE,
            })
        });
        let uniform = DrawUniform {
            to_clip: (view_proj * d.matrix).to_cols_array_2d(),
            first: d.first,
            has_hidden: u32::from(hidden.is_some()),
            size: [width as f32, height as f32],
        };
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("face id draw"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("face ids"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.indices.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: positions.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hidden
                        .as_ref()
                        .unwrap_or(&self.no_hidden)
                        .as_entire_binding(),
                },
            ],
        });
        Some((bind_group, triangles as u32))
    }
}
