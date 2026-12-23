//! Faces drawn over their mesh in the selection's color, the locked one or a
//! tint's: the same triangles again, at the same depth, after the mesh. The
//! faces come as index lists, or as bitsets where the device can read
//! `primitive_index` in a fragment shader.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;
use gw_core::mesh::Id;

use super::cache::{MeshCache, Vertex};
use super::draws::Item;
use super::{COLOR_FORMAT, DEPTH_FORMAT, SAMPLES, SceneFrame, mesh_shader_source};

/// The WGSL of the pass masking highlighted faces: the mesh pass's, on
/// `PRIMITIVE_INDEX`.
pub(crate) fn mask_source() -> String {
    format!(
        "enable primitive_index;\n{}{}",
        mesh_shader_source(),
        include_str!("highlight_mask.wgsl")
    )
}

/// How a [`FaceHighlight`]'s faces look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HighlightLook {
    /// Covered in [`SceneFrame::selection_color`].
    Selected,
    /// Gray and darker.
    Locked,
    /// Covered in this color (sRGB, 0–1), as the selection is in its own.
    Tint(Vec3),
}

/// Some triangles of a draw, highlighted.
#[derive(Clone, Debug)]
pub struct FaceHighlight {
    /// Index into [`SceneFrame::draws`].
    pub draw: usize,
    /// The primitive the triangles are of: the draw's, or the one a
    /// [`super::FaceSubset`] the draw names is made from.
    pub primitive: Id,
    pub look: HighlightLook,
    pub faces: HighlightFaces,
    /// Identifies `faces`: they're uploaded again when it changes.
    pub key: Id,
}

/// Which triangles of a primitive a [`FaceHighlight`] marks.
#[derive(Clone, Debug)]
pub enum HighlightFaces {
    /// Their vertex indices.
    Indices(Arc<[u32]>),
    /// One bit per triangle (bit `t % 32` of word `t / 32`), for renderers
    /// that [`super::SceneRenderer::masks_faces`]: much less to make and
    /// upload for big selections, which change every frame while they're made.
    Bits(Arc<[u32]>),
}

impl HighlightFaces {
    fn is_empty(&self) -> bool {
        match self {
            Self::Indices(i) => i.is_empty(),
            Self::Bits(b) => b.iter().all(|&w| w == 0),
        }
    }
}

/// A highlight's faces on the GPU.
enum GpuHighlight {
    /// An index buffer of the faces, and its length.
    Indices(wgpu::Buffer, u32),
    /// The bitset, bound for `highlight_mask.wgsl`.
    Mask(wgpu::BindGroup),
}

/// A shader and the pipeline layout its highlight pipelines use.
struct Shading {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
}

/// What highlighting by bitsets needs: the mesh shader with
/// `highlight_mask.wgsl`, and the mesh pipeline layout with the bitset's
/// group.
struct MaskShading {
    shading: Shading,
    mask_layout: wgpu::BindGroupLayout,
}

/// A variant of the pipeline drawing highlighted faces over their mesh.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct HighlightKey {
    /// Culled as the faces' own pipeline culls ([`super::draws::PipelineKey`]).
    double_sided: bool,
    mirrored: bool,
    /// The look, but for a tint's color: that's the blend constant.
    shade: Shade,
    /// The faces are a bitset ([`HighlightFaces::Bits`]) rather than a list.
    masked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Shade {
    Selected,
    Locked,
    Tint,
}

impl HighlightKey {
    /// For `highlight`'s faces, drawn as `item`.
    fn of(item: &Item, highlight: &FaceHighlight) -> Self {
        Self {
            double_sided: item.key.double_sided,
            mirrored: item.key.mirrored,
            shade: match highlight.look {
                HighlightLook::Selected => Shade::Selected,
                HighlightLook::Locked => Shade::Locked,
                HighlightLook::Tint(_) => Shade::Tint,
            },
            masked: matches!(highlight.faces, HighlightFaces::Bits(_)),
        }
    }
}

/// The highlights' shaders, pipelines and faces on the GPU.
pub(super) struct Highlights {
    /// The mesh shader and its layout, for faces by index list.
    plain: Shading,
    /// Set if the device has `Features::PRIMITIVE_INDEX`, which highlights
    /// by bitset need.
    mask: Option<MaskShading>,
    pipelines: HashMap<HighlightKey, wgpu::RenderPipeline>,
    /// The faces of [`SceneFrame::highlights`] on the GPU, by their keys.
    faces: HashMap<Id, GpuHighlight>,
}

impl Highlights {
    /// `mesh_module` and `mesh_layout` draw the meshes, whose bind groups
    /// (frame, material, draw) `groups` lays out.
    pub(super) fn new(
        device: &wgpu::Device,
        mesh_module: &wgpu::ShaderModule,
        mesh_layout: &wgpu::PipelineLayout,
        groups: [&wgpu::BindGroupLayout; 3],
    ) -> Self {
        let mask = device
            .features()
            .contains(wgpu::Features::PRIMITIVE_INDEX)
            .then(|| {
                let source = mask_source();
                let mask_layout =
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("face mask"),
                        entries: &[wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        }],
                    });
                let [frame, material, draw] = groups;
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("masked faces"),
                    bind_group_layouts: &[
                        Some(frame),
                        Some(material),
                        Some(draw),
                        Some(&mask_layout),
                    ],
                    immediate_size: 0,
                });
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("highlight_mask.wgsl"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                MaskShading {
                    shading: Shading { module, layout },
                    mask_layout,
                }
            });
        Self {
            // (Clones of wgpu's handles share the one module and layout.)
            plain: Shading {
                module: mesh_module.clone(),
                layout: mesh_layout.clone(),
            },
            mask,
            pipelines: HashMap::new(),
            faces: HashMap::new(),
        }
    }

    /// Whether highlights can mark faces by bitset.
    pub(super) fn masks_faces(&self) -> bool {
        self.mask.is_some()
    }

    /// Uploads the faces of highlights that are new, drops those no longer
    /// shown, and makes the pipelines they need.
    pub(super) fn prepare(&mut self, device: &wgpu::Device, frame: &SceneFrame, items: &[Item]) {
        self.faces
            .retain(|key, _| frame.highlights.iter().any(|h| h.key == *key));
        for h in &frame.highlights {
            if h.faces.is_empty() || self.faces.contains_key(&h.key) {
                continue;
            }
            let buffer = |label, contents: &[u32], usage| {
                wgpu::util::DeviceExt::create_buffer_init(
                    device,
                    &wgpu::util::BufferInitDescriptor {
                        label: Some(label),
                        contents: bytemuck::cast_slice(contents),
                        usage,
                    },
                )
            };
            let gpu = match (&h.faces, &self.mask) {
                (HighlightFaces::Indices(indices), _) => GpuHighlight::Indices(
                    buffer("selected faces", indices, wgpu::BufferUsages::INDEX),
                    indices.len() as u32,
                ),
                (HighlightFaces::Bits(bits), Some(mask)) => {
                    let bits = buffer("face mask", bits, wgpu::BufferUsages::STORAGE);
                    GpuHighlight::Mask(device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("face mask"),
                        layout: &mask.mask_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: bits.as_entire_binding(),
                        }],
                    }))
                }
                // Not drawn: the app asks `masks_faces` first.
                (HighlightFaces::Bits(_), None) => continue,
            };
            self.faces.insert(h.key, gpu);
        }
        for h in &frame.highlights {
            let Some(item) = items.iter().find(|i| i.draw == h.draw) else {
                continue;
            };
            let key = HighlightKey::of(item, h);
            if !self.pipelines.contains_key(&key) {
                let pipeline = self.create_pipeline(device, key);
                self.pipelines.insert(key, pipeline);
            }
        }
    }

    /// Draws the selected faces of `items` over them, just drawn: the same
    /// triangles again (so at the same depth) in the selection's color.
    /// Bitsets draw the whole primitive, the unmarked faces discarded.
    /// `draw_bind_group` holds the items' uniforms, as their pass bound them.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &SceneFrame,
        items: &[Item],
        cache: &MeshCache,
        draw_bind_group: &wgpu::BindGroup,
    ) {
        for h in &frame.highlights {
            let Some(item) = items.iter().find(|i| i.draw == h.draw) else {
                continue;
            };
            let key = HighlightKey::of(item, h);
            let (Some(pipeline), Some(gpu), Some(p)) = (
                self.pipelines.get(&key),
                self.faces.get(&h.key),
                cache.primitives.get(&h.primitive),
            ) else {
                continue;
            };
            pass.set_pipeline(pipeline);
            if let HighlightLook::Tint(color) = h.look {
                // As `frame.selection_color` is made linear.
                let [r, g, b] = color.powf(2.2).to_array().map(f64::from);
                pass.set_blend_constant(wgpu::Color { r, g, b, a: 1.0 });
            }
            pass.set_bind_group(1, &cache.materials[&p.material].bind_group, &[]);
            pass.set_bind_group(2, draw_bind_group, &[item.offset]);
            pass.set_vertex_buffer(0, p.vertices.slice(..));
            match gpu {
                GpuHighlight::Indices(indices, count) => {
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..*count, 0, 0..1);
                }
                GpuHighlight::Mask(bind_group) => {
                    pass.set_bind_group(3, bind_group, &[]);
                    pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..p.index_count, 0, 0..1);
                }
            }
        }
    }

    fn create_pipeline(&self, device: &wgpu::Device, key: HighlightKey) -> wgpu::RenderPipeline {
        let HighlightKey {
            double_sided,
            mirrored,
            shade,
            masked,
        } = key;
        let (Shading { module, layout }, entry) = match (&self.mask, masked) {
            (Some(mask), true) => (
                &mask.shading,
                match shade {
                    Shade::Selected => "fs_highlight_mask",
                    Shade::Locked => "fs_locked_mask",
                    Shade::Tint => "fs_tint_mask",
                },
            ),
            _ => (
                &self.plain,
                match shade {
                    Shade::Selected => "fs_highlight",
                    Shade::Locked => "fs_locked",
                    Shade::Tint => "fs_tint",
                },
            ),
        };
        let blend = match shade {
            // A color per highlight without a uniform each: the shader
            // gives how much it covers, the blend constant the color.
            Shade::Tint => wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Constant,
                    ..wgpu::BlendComponent::OVER
                },
                alpha: wgpu::BlendComponent::OVER,
            },
            Shade::Selected | Shade::Locked => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("selected faces"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(Vertex::layout())],
            },
            primitive: wgpu::PrimitiveState {
                front_face: if mirrored {
                    wgpu::FrontFace::Cw
                } else {
                    wgpu::FrontFace::Ccw
                },
                cull_mode: (!double_sided).then_some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                // The same vertices with the same shader land at the same
                // depth, so faces that were drawn pass.
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}
