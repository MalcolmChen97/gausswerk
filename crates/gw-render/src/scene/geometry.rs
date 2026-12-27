//! Plugins' lines, markers and meshes ([`SceneGeometry`]), drawn after the
//! meshes into two color targets that share the mesh pass's depth
//! (`geometry.wgsl`). Meshes in front hide them. Opaque geometry writes that
//! depth, which the splats test against, and is composited under the
//! splats; see-through geometry over them. Neither is tone-mapped.

use std::collections::HashMap;

use glam::Mat4;
use gw_core::mesh::Id;
use gw_core::scene_geometry::{GeometryDraw, SceneGeometry, Srgba};
use wgpu::util::DeviceExt as _;

use super::{DEPTH_FORMAT, SAMPLES};

/// Resolves to linear values, blended in linear light.
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Vertices per marker: `SEGMENTS` in `geometry.wgsl` triangles.
const MARKER_VERTICES: u32 = 16 * 3;

/// Mirrors `Geometry` in `geometry.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GeometryUniform {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    viewport: [f32; 4],
}

/// Mirrors `Line` in `geometry.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LineInstance {
    a: [f32; 3],
    b: [f32; 3],
    width: f32,
    color: Srgba,
}

/// Mirrors `Marker` in `geometry.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MarkerInstance {
    center: [f32; 3],
    radius: f32,
    color: Srgba,
}

/// The per-draw part of `MeshIn` in `geometry.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MeshInstance {
    model: [[f32; 4]; 4],
    color: Srgba,
}

/// A color target at the viewport's size.
struct Target {
    size: [u32; 2],
    color_ms: wgpu::TextureView,
    composite: wgpu::BindGroup,
    resolved: wgpu::TextureView,
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// Opaque pipelines (which write depth) and see-through ones (which don't,
/// so they hide nothing).
struct Pipelines {
    opaque: wgpu::RenderPipeline,
    see_through: wgpu::RenderPipeline,
}

impl Pipelines {
    fn get(&self, opaque: bool) -> &wgpu::RenderPipeline {
        if opaque {
            &self.opaque
        } else {
            &self.see_through
        }
    }
}

/// A buffer that grows to fit.
#[derive(Default)]
struct Grown(Option<wgpu::Buffer>);

impl Grown {
    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self
            .0
            .as_ref()
            .is_none_or(|b| b.size() < bytes.len() as u64)
        {
            self.0 = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (bytes.len() as u64).next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        queue.write_buffer(self.0.as_ref().unwrap(), 0, bytes);
    }
}

/// Counts of opaque and see-through items, which are written in that order.
#[derive(Clone, Copy, Default)]
struct Split {
    opaque: u32,
    see_through: u32,
}

pub(super) struct GeometryRenderer {
    lines: Pipelines,
    markers: Pipelines,
    meshes: Pipelines,
    /// Composite the opaque geometry under the splats, and the see-through
    /// geometry over them (as `targets`).
    composite: [wgpu::RenderPipeline; 2],
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    line_buffer: Grown,
    marker_buffer: Grown,
    mesh_buffer: Grown,
    /// Opaque geometry's target, composited under the splats, and the
    /// see-through geometry's, composited over them.
    targets: [Option<Target>; 2],
    /// The meshes drawn last frame, by [`GeometryMesh::id`](gw_core::scene_geometry::GeometryMesh::id).
    gpu_meshes: HashMap<Id, GpuMesh>,
    /// Whether the last [`Self::prepare`] drew into each target.
    drawn: [bool; 2],
}

impl GeometryRenderer {
    pub(super) fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("geometry.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("geometry.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("geometry"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("geometry"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = |label, vs, fs, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
            let pipeline = |opaque: bool| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: Default::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(opaque),
                        // Reversed depth: nearer is greater.
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: SAMPLES,
                        ..Default::default()
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: COLOR_FORMAT,
                            blend: (!opaque)
                                .then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            Pipelines {
                opaque: pipeline(true),
                see_through: pipeline(false),
            }
        };
        let line_attributes =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Unorm8x4];
        let marker_attributes =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Unorm8x4];
        let mesh_attributes = wgpu::vertex_attr_array![
            1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Unorm8x4
        ];
        let instances = |stride: usize, attributes| wgpu::VertexBufferLayout {
            array_stride: stride as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes,
        };
        let lines = pipelines(
            "geometry lines",
            "vs_line",
            "fs_colored",
            &[Some(instances(size_of::<LineInstance>(), &line_attributes))],
        );
        let markers = pipelines(
            "geometry markers",
            "vs_marker",
            "fs_colored",
            &[Some(instances(
                size_of::<MarkerInstance>(),
                &marker_attributes,
            ))],
        );
        let meshes = pipelines(
            "geometry meshes",
            "vs_mesh",
            "fs_mesh",
            &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                }),
                Some(instances(size_of::<MeshInstance>(), &mesh_attributes)),
            ],
        );
        let composite = [
            crate::target::UNDER,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        ]
        .map(|blend| composite_pipeline(device, &module, target_format, blend));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("geometry"),
            size: size_of::<GeometryUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("geometry"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            lines,
            markers,
            meshes,
            composite,
            uniform,
            bind_group,
            line_buffer: Grown::default(),
            marker_buffer: Grown::default(),
            mesh_buffer: Grown::default(),
            targets: [None, None],
            gpu_meshes: HashMap::new(),
            drawn: [false; 2],
        }
    }

    /// Draws `geometry` into its target, testing and writing `depth_ms`
    /// (the mesh pass's, at `size`). `proj` has reversed depth.
    #[expect(
        clippy::too_many_arguments,
        reason = "the GPU handles, then the camera and target of its one caller"
    )]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        geometry: &SceneGeometry,
        view: Mat4,
        proj: Mat4,
        size: [u32; 2],
        depth_ms: &wgpu::TextureView,
    ) {
        self.drawn = [false; 2];
        if geometry.is_empty() {
            self.gpu_meshes.clear();
            return;
        }
        let orthographic = proj.w_axis.w == 1.0;
        let uniform = GeometryUniform {
            view: view.to_cols_array_2d(),
            proj: proj.to_cols_array_2d(),
            viewport: [
                size[0] as f32,
                size[1] as f32,
                f32::from(u8::from(orthographic)),
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));

        let see_through = |color: &Srgba| color[3] < 255;
        let mut lines: Vec<LineInstance> = geometry
            .lines
            .iter()
            .map(|l| LineInstance {
                a: l.a.to_array(),
                b: l.b.to_array(),
                width: l.width_px.max(0.0),
                color: l.color,
            })
            .collect();
        // A stable sort keeps the plugins' order within each kind.
        lines.sort_by_key(|l| see_through(&l.color));
        let mut markers: Vec<MarkerInstance> = geometry
            .markers
            .iter()
            .map(|m| MarkerInstance {
                center: m.center.to_array(),
                radius: m.radius_px.max(0.0),
                color: m.color,
            })
            .collect();
        markers.sort_by_key(|m| see_through(&m.color));
        let mut draws: Vec<_> = geometry
            .meshes
            .iter()
            .filter(|d| !d.mesh.indices().is_empty())
            .collect();
        draws.sort_by_key(|d| see_through(&d.color));
        let instances: Vec<MeshInstance> = draws
            .iter()
            .map(|d| MeshInstance {
                model: d.model.to_cols_array_2d(),
                color: d.color,
            })
            .collect();
        let split = |colors: &mut dyn Iterator<Item = Srgba>| {
            let mut s = Split::default();
            for c in colors {
                if see_through(&c) {
                    s.see_through += 1;
                } else {
                    s.opaque += 1;
                }
            }
            s
        };
        let line_split = split(&mut lines.iter().map(|l| l.color));
        let marker_split = split(&mut markers.iter().map(|m| m.color));
        let mesh_split = split(&mut draws.iter().map(|d| d.color));
        self.line_buffer.write(
            device,
            queue,
            "geometry lines",
            bytemuck::cast_slice(&lines),
        );
        self.marker_buffer.write(
            device,
            queue,
            "geometry markers",
            bytemuck::cast_slice(&markers),
        );
        self.mesh_buffer.write(
            device,
            queue,
            "geometry mesh draws",
            bytemuck::cast_slice(&instances),
        );

        self.upload_meshes(device, &draws);
        let ids: Vec<Id> = draws.iter().map(|d| d.mesh.id()).collect();

        // Opaque things first, so see-through ones show them behind.
        for (layer, opaque) in [(0, true), (1, false)] {
            let range = |s: Split| {
                if opaque {
                    0..s.opaque
                } else {
                    s.opaque..s.opaque + s.see_through
                }
            };
            let (meshes, lines, markers) =
                (range(mesh_split), range(line_split), range(marker_split));
            if meshes.is_empty() && lines.is_empty() && markers.is_empty() {
                continue;
            }
            if self.targets[layer].as_ref().is_none_or(|t| t.size != size) {
                if let Some(old) = self.targets[layer].take() {
                    crate::target::free_images([&old.color_ms, &old.resolved]);
                }
                self.targets[layer] = Some(self.create_target(device, size, layer));
            }
            self.record(encoder, layer, depth_ms, [meshes, lines, markers], &ids);
            self.drawn[layer] = true;
        }
    }

    /// Uploads the meshes of `draws` not uploaded yet, and drops those no
    /// longer drawn.
    fn upload_meshes(&mut self, device: &wgpu::Device, draws: &[&GeometryDraw]) {
        self.gpu_meshes
            .retain(|id, _| draws.iter().any(|d| d.mesh.id() == *id));
        for d in draws {
            let mesh = &d.mesh;
            self.gpu_meshes.entry(mesh.id()).or_insert_with(|| {
                let vertices: Vec<[f32; 3]> =
                    mesh.positions().iter().map(|p| p.to_array()).collect();
                GpuMesh {
                    vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("geometry mesh vertices"),
                        contents: bytemuck::cast_slice(&vertices),
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
                    indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("geometry mesh indices"),
                        contents: bytemuck::cast_slice(mesh.indices()),
                        usage: wgpu::BufferUsages::INDEX,
                    }),
                    index_count: mesh.indices().len() as u32,
                }
            });
        }
    }

    /// Records the pass drawing `meshes`, `lines` and `markers` (instance
    /// ranges; `ids` the meshes' by instance) into target `layer` (0:
    /// opaque, 1: see-through), testing `depth_ms`.
    fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layer: usize,
        depth_ms: &wgpu::TextureView,
        [meshes, lines, markers]: [std::ops::Range<u32>; 3],
        ids: &[Id],
    ) {
        let opaque = layer == 0;
        let target = self.targets[layer].as_ref().expect("made by prepare");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("plugin geometry"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_ms,
                depth_slice: None,
                resolve_target: Some(&target.resolved),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_ms,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        if !meshes.is_empty() {
            pass.set_pipeline(self.meshes.get(opaque));
            pass.set_vertex_buffer(1, self.mesh_buffer.0.as_ref().unwrap().slice(..));
            for i in meshes {
                let mesh = &self.gpu_meshes[&ids[i as usize]];
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, i..i + 1);
            }
        }
        if !lines.is_empty() {
            pass.set_pipeline(self.lines.get(opaque));
            pass.set_vertex_buffer(0, self.line_buffer.0.as_ref().unwrap().slice(..));
            pass.draw(0..6, lines);
        }
        if !markers.is_empty() {
            pass.set_pipeline(self.markers.get(opaque));
            pass.set_vertex_buffer(0, self.marker_buffer.0.as_ref().unwrap().slice(..));
            pass.draw(0..MARKER_VERTICES, markers);
        }
    }

    /// Composites the opaque geometry [`Self::prepare`] drew into the
    /// viewport, under what it holds: after the splats.
    pub(super) fn paint(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.composite(pass, 0);
    }

    /// Composites the see-through geometry over what the viewport holds:
    /// last.
    pub(super) fn paint_over(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.composite(pass, 1);
    }

    fn composite(&self, pass: &mut wgpu::RenderPass<'_>, layer: usize) {
        let Some(target) = self.targets[layer].as_ref().filter(|_| self.drawn[layer]) else {
            return;
        };
        pass.set_pipeline(&self.composite[layer]);
        pass.set_bind_group(0, &target.composite, &[]);
        pass.draw(0..3, 0..1);
    }

    fn create_target(&self, device: &wgpu::Device, size: [u32; 2], layer: usize) -> Target {
        let texture = |label, samples, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format: COLOR_FORMAT,
                    usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        use wgpu::TextureUsages as U;
        let color_ms = texture("plugin geometry (MSAA)", SAMPLES, U::RENDER_ATTACHMENT);
        let resolved = texture(
            "plugin geometry",
            1,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
        );
        let composite = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("geometry composite"),
            layout: &self.composite[layer].get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&resolved),
            }],
        });
        Target {
            size,
            color_ms,
            composite,
            resolved,
        }
    }
}

/// The pipeline compositing a geometry target into the viewport's
/// `target_format` target with `blend`.
fn composite_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    target_format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    let srgb = [("SRGB_TARGET", f64::from(u8::from(target_format.is_srgb())))];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("geometry composite"),
        layout: None,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_composite"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_composite"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &srgb,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
