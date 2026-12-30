//! The ground grid: lines on the plane through the origin across the up axis,
//! with the two horizontal world axes in color. It fades out around the point
//! looked at ([`GridFrame::focus`]), and meshes hide it where they're in front.
//!
//! The splats in front of the ground cover it, those beyond don't, by the side
//! their centers are on. It's drawn into a layer of its own, dimmed there by what
//! covers it ([`crate::SplatRenderer::paint_cover`]), and the splats go under that.
//! Drawing the splats on each side apart, with the grid between, would spare the
//! layer, but blend splats out of depth order where they meet the ground: what
//! stands on a floor would show the floor through its foot.

use glam::{Mat4, Vec3, Vec4};

use crate::{UpAxis, ViewportTarget};

/// sRGB colors of the world X, Y and Z axes (as in Blender).
pub const AXIS_COLORS: [[f32; 3]; 3] = [[0.93, 0.27, 0.33], [0.53, 0.82, 0.18], [0.24, 0.52, 0.96]];

/// Grid lines' sRGB color and opacity.
const LINE_COLOR: [f32; 4] = [0.6, 0.6, 0.6, 0.5];
const AXIS_OPACITY: f32 = 0.85;

/// One frame of the grid.
#[derive(Clone, Copy, Debug)]
pub struct GridFrame {
    pub view: Mat4,
    /// The camera's projection (depth 0 at the near plane).
    pub proj: Mat4,
    pub up: UpAxis,
    /// Hide the grid behind the meshes (pass their depth to [`GridRenderer::paint`]).
    pub mesh_occlusion: bool,
    /// Where the grid is strongest (the orbit target) and how far from it,
    /// along the ground, it has faded out; `None` shows it to the horizon.
    pub focus: Option<(Vec3, f32)>,
}

impl GridFrame {
    /// The ground plane (normal xyz, offset w), which the splats covering the
    /// grid are in front of ([`crate::FrameParams::grid_plane`]).
    pub fn plane(&self) -> Vec4 {
        let [(_, u), (_, v)] = ground_axes(self.up);
        u.cross(v).extend(0.0)
    }
}

/// The world axes along the ground for `up`, as (index into [`AXIS_COLORS`],
/// direction): the first is X, the other whichever of Y and Z isn't up.
fn ground_axes(up: UpAxis) -> [(usize, Vec3); 2] {
    match up {
        UpAxis::PosY | UpAxis::NegY => [(0, Vec3::X), (2, Vec3::Z)],
        UpAxis::PosZ | UpAxis::NegZ => [(0, Vec3::X), (1, Vec3::Y)],
    }
}

/// Mirrors `Grid` in `grid.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GridUniform {
    inv_view_proj: [[f32; 4]; 4],
    view_z: [f32; 4],
    u: [f32; 4],
    v: [f32; 4],
    n: [f32; 4],
    u_color: [f32; 4],
    v_color: [f32; 4],
    line_color: [f32; 4],
    flags: [f32; 4],
    fade: [f32; 4],
}

pub struct GridRenderer {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    srgb_target: bool,
}

impl GridRenderer {
    /// `occluder_layout` is [`crate::SplatRenderer::occluder_layout`]: the
    /// grid tests the meshes' depth the way the splats do.
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        occluder_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grid.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid"),
            bind_group_layouts: &[Some(&layout), Some(occluder_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(ViewportTarget::layer_opening()),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    // Onto the empty layer.
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grid"),
            size: size_of::<GridUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("grid"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            buffer,
            bind_group,
            srgb_target: target_format.is_srgb(),
        }
    }

    pub fn prepare(&self, queue: &wgpu::Queue, frame: &GridFrame) {
        let [(u_axis, u), (v_axis, v)] = ground_axes(frame.up);
        let axis_color = |i: usize| {
            let [r, g, b] = AXIS_COLORS[i];
            [r, g, b, AXIS_OPACITY]
        };
        let uniform = GridUniform {
            inv_view_proj: (frame.proj * frame.view).inverse().to_cols_array_2d(),
            view_z: frame.view.row(2).to_array(),
            u: u.extend(0.0).to_array(),
            v: v.extend(0.0).to_array(),
            n: u.cross(v).extend(0.0).to_array(),
            u_color: axis_color(u_axis),
            v_color: axis_color(v_axis),
            line_color: LINE_COLOR,
            flags: [
                frame.mesh_occlusion as u32 as f32,
                self.srgb_target as u32 as f32,
                0.0,
                0.0,
            ],
            fade: frame.focus.map_or([0.0; 4], |(center, radius)| {
                center.extend(radius).to_array()
            }),
        };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniform));
    }

    /// Draws the grid prepared last into `pass`, one of
    /// [`ViewportTarget::paint_layer`]. `occluder` is the meshes' depth
    /// ([`crate::SceneRenderer::occluder`]), or any bind group of that layout
    /// without [`GridFrame::mesh_occlusion`].
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>, occluder: &wgpu::BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(1, occluder, &[]);
        pass.draw(0..3, 0..1);
    }
}
