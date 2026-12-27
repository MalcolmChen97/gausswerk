//! Views of a bake's mesh layer, lit as it's baked (`bake_view.wgsl`), for
//! training the baked splats against: see [`MeshViews`]. The images aren't
//! kept (see `gw_gpu_train`'s docs).

use gw_core::views::ViewCamera;
use gw_gpu::readback::Mapping;
use gw_gpu_train::{self as train, MeshView, TrainViews, ViewTargets};
use gw_render::scene::light_maps::SkyMaps;
use gw_render::scene::shading::{
    DrawList, FrameCamera, MESH_SOURCE, TONE_MAPPING_SOURCE, lighting_source, vertex_layout,
};
use gw_render::scene::{DEPTH_FORMAT, Lighting, MeshDraw, SAMPLES, SceneRenderer};
use wgpu::util::DeviceExt as _;

use super::maps::SunMaps;
use super::{SunUniform, bake_sun_source};

/// The views' pixels: display colors, as `bake_view.wgsl` writes them.
const FORMAT: wgpu::TextureFormat = train::COLOR_FORMAT;
/// The views' depths (`fs_depth`), f32 bits a pixel.
const DEPTH_VIEW_FORMAT: wgpu::TextureFormat = train::DEPTH_FORMAT;
/// Texture rows are copied in multiples of this many bytes.
const ROW_BYTES: u32 = 256;

/// Mirrors `BakeView` in `bake_view.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
    params: [f32; 4],
}

/// The pipelines that draw bake views. (Handles: each bake's views keep
/// clones.)
#[derive(Clone)]
pub(super) struct ViewPipelines {
    color: wgpu::RenderPipeline,
    /// Draws the views' depths (`fs_depth`), single-sampled.
    depth: wgpu::RenderPipeline,
    /// `bake_view.wgsl`'s group 3.
    layout: wgpu::BindGroupLayout,
}

/// The full source of `bake_view.wgsl`.
pub(crate) fn shader_source() -> String {
    lighting_source()
        + TONE_MAPPING_SOURCE
        + &bake_sun_source(3)
        + MESH_SOURCE
        + include_str!("bake_view.wgsl")
}

impl ViewPipelines {
    pub(super) fn new(device: &wgpu::Device, renderer: &SceneRenderer) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bake_view.wgsl"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });
        let uniform = |binding, size: usize| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size as u64),
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bake view"),
            entries: &[
                uniform(0, size_of::<ViewUniform>()),
                uniform(4, size_of::<SunUniform>()),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let [frame, material, draw] = renderer.shading_layouts();
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bake view"),
            bind_group_layouts: &[Some(frame), Some(material), Some(draw), Some(&layout)],
            immediate_size: 0,
        });
        let color = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bake view"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            // No culling: splats show from both sides, so the views show
            // what the bake gives the back of a surface (its front's mirror).
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            // Antialiased edges, so silhouettes are fitted to coverage.
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_reference"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let depth = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bake view depth"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_depth"),
                compilation_options: Default::default(),
                targets: &[Some(DEPTH_VIEW_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            color,
            depth,
            layout,
        }
    }
}

/// What a bake's views are lit by: the bake's own maps of the sun and sky,
/// and its settings.
pub(super) struct ViewLight<'a> {
    pub lighting: &'a Lighting,
    pub sun: &'a SunMaps,
    pub sky: &'a SkyMaps,
    /// Exposure factor, tone mapping mode and lowest roughness, as
    /// `bake_view.wgsl` takes them.
    pub params: [f32; 3],
}

/// A bake's views of its mesh layer, from the cameras it was asked for
/// ([`super::BakeInput::views`]), in their order: drawn into a
/// `TrainJob`'s targets as it needs them ([`MeshViews::with`]), by the
/// renderer that baked them. The bind groups hold the bake's sun and sky
/// maps, so those live as long as this does.
pub struct MeshViews {
    pipelines: ViewPipelines,
    cameras: Vec<ViewCamera>,
    /// The layer's meshes.
    draws: DrawList,
    /// Each camera's frame uniform: all are written up front, as the views
    /// of a submission are drawn in it one after another.
    frames: Vec<wgpu::BindGroup>,
    view_group: wgpu::BindGroup,
    /// What a draw needs besides its targets, made at their size.
    scratch: Option<Scratch>,
}

/// Multisampled color and depth, and a single-sampled depth for the
/// depths' pass, as large as the targets drawn into.
struct Scratch {
    size: wgpu::Extent3d,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    single_depth: wgpu::TextureView,
}

impl Scratch {
    fn new(device: &wgpu::Device, size: wgpu::Extent3d) -> Self {
        let view = |label, format, samples| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        Self {
            size,
            color: view("bake view (MSAA)", FORMAT, SAMPLES),
            depth: view("bake view depth", DEPTH_FORMAT, SAMPLES),
            single_depth: view("bake view depth (single)", DEPTH_FORMAT, 1),
        }
    }
}

impl MeshViews {
    /// Views of `drawn` (the baked layer's meshes) from `cameras`, lit by
    /// `light`.
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SceneRenderer,
        pipelines: &ViewPipelines,
        cameras: &[ViewCamera],
        drawn: &[MeshDraw],
        light: &ViewLight<'_>,
    ) -> Self {
        // Uniforms of the views' own: they're drawn over many frames.
        let draws = renderer.list_draws(device, queue, drawn);
        let frames = cameras
            .iter()
            .map(|camera| {
                let camera = FrameCamera::new(camera.view, camera.proj);
                renderer.frame_group(device, light.lighting, &camera, light.sky)
            })
            .collect();
        let [exposure, tone, roughness] = light.params;
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bake view"),
            contents: bytemuck::bytes_of(&ViewUniform {
                params: [exposure, tone, roughness, 0.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bake view"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: light.sun.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&light.sun.maps),
                },
            ],
        });
        Self {
            pipelines: pipelines.clone(),
            cameras: cameras.to_vec(),
            draws,
            frames,
            view_group,
            scratch: None,
        }
    }

    /// The cameras, in the order they were asked for.
    pub fn cameras(&self) -> &[ViewCamera] {
        &self.cameras
    }

    /// These drawn by `renderer`, which baked them: what a `TrainJob`'s
    /// steps take.
    ///
    /// (`impl TrainViews + 'a` is a type the caller can't name, only use as
    /// a `TrainViews`; `'a` says it borrows both for as long as it lives.)
    pub fn with<'a>(&'a mut self, renderer: &'a SceneRenderer) -> impl TrainViews + 'a {
        Drawn {
            views: self,
            renderer,
        }
    }

    /// Records drawing view `index` into the top-left corner of `targets`.
    fn draw(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        renderer: &SceneRenderer,
        index: usize,
        targets: &ViewTargets<'_>,
    ) {
        let size = targets.colors.size();
        if self.scratch.as_ref().is_none_or(|s| s.size != size) {
            self.scratch = Some(Scratch::new(device, size));
        }
        let scratch = self.scratch.as_ref().expect("made above");
        let camera = self.cameras[index];
        let area = [camera.width.min(size.width), camera.height.min(size.height)];
        let colors = targets.colors.create_view(&Default::default());
        let depths = targets.depths.create_view(&Default::default());
        let pass = Pass {
            index,
            area,
            depth: &scratch.depth,
        };
        self.draw_pass(
            encoder,
            &pass,
            (&scratch.color, Some(&colors)),
            wgpu::Color::TRANSPARENT,
            &self.pipelines.color,
            renderer,
        );
        // Infinitely far where no surface is seen: f32 bits, which a u32
        // target is cleared to as a whole number (exactly, in an f64).
        let far = f64::from(f32::INFINITY.to_bits());
        let depth_pass = Pass {
            depth: &scratch.single_depth,
            ..pass
        };
        self.draw_pass(
            encoder,
            &depth_pass,
            (&depths, None),
            wgpu::Color {
                r: far,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            &self.pipelines.depth,
            renderer,
        );
    }

    /// Draws the layer's primitives with `pipeline` into `target` (resolved
    /// into the second view, if there is one, else kept), cleared to
    /// `clear`, as `pass` says.
    fn draw_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pass: &Pass<'_>,
        (target, resolve): (&wgpu::TextureView, Option<&wgpu::TextureView>),
        clear: wgpu::Color,
        pipeline: &wgpu::RenderPipeline,
        renderer: &SceneRenderer,
    ) {
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bake view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: if resolve.is_some() {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: pass.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let [width, height] = pass.area;
        render.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        render.set_pipeline(pipeline);
        render.set_bind_group(0, &self.frames[pass.index], &[]);
        render.set_bind_group(3, &self.view_group, &[]);
        renderer.draw_listed(&mut render, &self.draws);
    }

    /// View `index` drawn by `renderer` and read back, waiting for the GPU:
    /// for tests, and not for the web, where waiting isn't possible.
    pub fn read(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SceneRenderer,
        index: usize,
    ) -> Result<MeshView, String> {
        let camera = *self.cameras.get(index).ok_or("No such view.")?;
        let size = wgpu::Extent3d {
            width: camera.width.max(1),
            height: camera.height.max(1),
            depth_or_array_layers: 1,
        };
        let texture = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let colors = texture("bake view", FORMAT);
        let depths = texture("bake view depths", DEPTH_VIEW_FORMAT);
        let mut encoder = device.create_command_encoder(&Default::default());
        let targets = ViewTargets {
            colors: &colors,
            depths: &depths,
        };
        self.draw(device, &mut encoder, renderer, index, &targets);
        let row = (size.width * 4).div_ceil(ROW_BYTES) * ROW_BYTES;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bake view readback"),
            size: 2 * u64::from(row * size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (k, texture) in [&colors, &depths].into_iter().enumerate() {
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        // A multiple of 256, as `row` is.
                        offset: k as u64 * u64::from(row * size.height),
                        bytes_per_row: Some(row),
                        rows_per_image: None,
                    },
                },
                size,
            );
        }
        queue.submit([encoder.finish()]);
        if !Mapping::read(&staging, ..).wait(device)? {
            return Err("Reading a view of the mesh back failed.".into());
        }
        let width = (camera.width * 4) as usize;
        let count = (camera.width * camera.height) as usize;
        let mut pixels = Vec::with_capacity(count);
        let mut depth = Vec::with_capacity(count);
        {
            let bytes = staging.get_mapped_range(..).map_err(|e| e.to_string())?;
            let (colors, depths) = bytes.split_at(bytes.len() / 2);
            for row in colors.chunks_exact(row as usize) {
                pixels.extend(row[..width].as_chunks::<4>().0.iter().copied());
            }
            for row in depths.chunks_exact(row as usize) {
                let floats = row[..width].as_chunks::<4>().0;
                depth.extend(floats.iter().map(|b| f32::from_le_bytes(*b)));
            }
        }
        staging.unmap();
        Ok(MeshView {
            camera,
            pixels,
            depth,
        })
    }
}

/// Which view a pass draws, over how much of its targets, onto which depth.
#[derive(Clone, Copy)]
struct Pass<'a> {
    index: usize,
    area: [u32; 2],
    depth: &'a wgpu::TextureView,
}

/// [`MeshViews::with`].
struct Drawn<'a> {
    views: &'a mut MeshViews,
    renderer: &'a SceneRenderer,
}

impl TrainViews for Drawn<'_> {
    fn draw(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        index: usize,
        targets: &ViewTargets<'_>,
    ) {
        self.views
            .draw(device, encoder, self.renderer, index, targets);
    }
}
