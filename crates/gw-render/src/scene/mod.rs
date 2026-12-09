//! Meshes, the background and lighting: everything drawn under the splats.
//!
//! Meshes are rendered into an offscreen HDR target (4× MSAA, reversed
//! depth) in [`SceneRenderer::prepare`]: the background (the environment map,
//! or transparent where a solid color goes), opaque meshes near to far, then
//! blended ones far to near. Lighting is image-based (a GGX-prefiltered
//! environment map plus spherical-harmonic irradiance) with an optional sun
//! that can cast shadows. Then the depth is resolved to linear view depth,
//! which the splat shader tests against so meshes hide the splats behind
//! them. [`SceneRenderer::paint`] tone-maps and composites the result into
//! the viewport, blended under the splats drawn there first.
//!
//! With no meshes and a solid background, nothing of this runs.

pub(crate) mod bake;
mod bake_views;
mod cache;
pub(crate) mod environment;
mod face_ids;
mod geometry;
mod highlight;
mod mipmap;
mod occlusion;
mod sky_light;
mod sun;

use std::collections::HashMap;

use glam::{Mat3, Mat4, Vec3};
use gw_core::environment::HdrImage;
use gw_core::mesh::{Id, MeshScene};
use gw_core::scene_geometry::SceneGeometry;

use crate::placement::LayerParams;
use crate::readback::Readback;
// For `fxc_tests`, which runs on Windows only.
#[cfg(all(test, windows))]
pub(crate) use bake::bake_shader_source;
pub use bake::{BakeInput, BakeJob, BakeSettings, BakeSplats, Baked};
pub use bake_views::MeshViews;
// For `fxc_tests`, which runs on Windows only.
#[cfg(all(test, windows))]
pub(crate) use bake_views::view_shader_source;
pub use cache::FaceSubset;
use cache::{MeshCache, Vertex};
pub use environment::default_sky;
use environment::{Environment, GpuEnvironment};
pub use face_ids::FaceIdDraw;
use geometry::GeometryRenderer;
use highlight::Highlights;
pub use highlight::{FaceHighlight, HighlightFaces};
use mipmap::MipGenerator;
pub use occlusion::ContactShadows;
use occlusion::SkyOcclusion;

/// How HDR mesh colors are mapped to the screen (defined in `gw-core`, so
/// the editor's settings can name it).
pub use gw_core::environment::ToneMapping;

/// What's behind everything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Background {
    /// [`Lighting::background_color`].
    Solid,
    /// The environment map, blurred by `blur` (0–1, as a roughness).
    Environment { blur: f32 },
    /// Nothing: where nothing is drawn stays see-through, for stills with
    /// a transparent background.
    None,
}

/// A directional light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// Unit vector towards the sun, in world space.
    pub direction: Vec3,
    /// Linear RGB color.
    pub color: Vec3,
    /// Irradiance on a surface facing the sun (1 ≈ as bright as a white
    /// sky of intensity 1 on a surface facing up).
    pub intensity: f32,
    /// Casts shadows: meshes', and splats' where relighting's region or
    /// [`Lighting::splat_shadow_region`] covers them.
    pub shadows: bool,
}

/// Lighting and background settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Lighting {
    /// Multiplier for the environment's light.
    pub environment_intensity: f32,
    /// Turns world directions into environment-map directions (whose +Y
    /// is up): the scene's up axis and a turn of the map.
    pub environment_rotation: Mat3,
    pub background: Background,
    /// sRGB-encoded color (0–1) of a solid background, at the bottom of the
    /// view.
    pub background_color: [f32; 3],
    /// The solid background's color at the top of the view, which it
    /// blends to from the bottom's: a soft gradient, as in most 3D tools.
    pub background_top: [f32; 3],
    pub sun: Option<Sun>,
    /// Exposure in stops (EV): each step doubles the brightness.
    pub exposure: f32,
    pub tone_mapping: ToneMapping,
    /// Soft shadows from the sky between meshes and splats; see
    /// [`SceneRenderer::update_contact_shadows`].
    pub contact_shadows: Option<ContactShadows>,
    /// The sphere (center, radius) around the scene that the sun's shadow
    /// map of splats covers when splats aren't relit: casting splat layers
    /// in it shade meshes. `None`: only meshes cast the sun's shadows,
    /// unless relighting's own region ([`crate::Relight::region`]) is set.
    pub splat_shadow_region: Option<(Vec3, f32)>,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            environment_intensity: 1.0,
            environment_rotation: Mat3::IDENTITY,
            background: Background::Solid,
            background_color: [20.0 / 255.0; 3],
            background_top: [20.0 / 255.0; 3],
            sun: None,
            exposure: 0.0,
            tone_mapping: ToneMapping::Neutral,
            contact_shadows: None,
            splat_shadow_region: None,
        }
    }
}

/// One mesh primitive to draw.
#[derive(Clone, Copy, Debug)]
pub struct MeshDraw {
    pub primitive: Id,
    /// The node of the layer's scene that places it.
    pub node: usize,
    /// Local-to-world transform.
    pub model: Mat4,
    /// Color adjustment (linear RGB) and opacity factor.
    pub color: Mat3,
    pub opacity: f32,
    /// The layer's contact shadow settings: blocks the sky / is shaded.
    pub casts: bool,
    pub receives: bool,
}

/// Appends the draws for the visible nodes of `scene`, placed by `layer`.
pub fn collect_draws(scene: &MeshScene, layer: &LayerParams, out: &mut Vec<MeshDraw>) {
    if !layer.visible {
        return;
    }
    for (index, (node, r)) in scene.nodes.iter().zip(scene.resolve()).enumerate() {
        let Some(mesh) = node.mesh.as_ref().filter(|_| r.visible) else {
            continue;
        };
        let model = layer.model * r.matrix;
        for p in &mesh.primitives {
            out.push(MeshDraw {
                primitive: p.id,
                node: index,
                model,
                color: layer.color * r.tint,
                opacity: layer.opacity * r.opacity,
                casts: layer.contact_shadows.casts,
                receives: layer.contact_shadows.receives,
            });
        }
    }
}

/// One frame of the scene.
#[derive(Clone, Debug)]
pub struct SceneFrame {
    pub view: Mat4,
    /// The camera's projection (with depth 0 at the near plane, as
    /// `glam::camera::rh::proj::directx` makes them).
    pub proj: Mat4,
    /// Viewport size in physical pixels.
    pub viewport_px: [f32; 2],
    pub draws: Vec<MeshDraw>,
    pub lighting: Lighting,
    /// Find the view depth of the mesh at this pixel (viewport pixels,
    /// origin top-left); read it back with [`SceneRenderer::poll_pick`].
    pub pick: Option<[f32; 2]>,
    /// Faces drawn over in the selection's color.
    pub highlights: Vec<FaceHighlight>,
    /// Show this view-depth range (near, far) of a Range selection: mesh
    /// surfaces in front of it are drawn cool gray, those beyond it warm
    /// gray (as `FrameParams::depth_range` does for splats).
    pub depth_range: Option<[f32; 2]>,
    /// Plugins' lines, markers and meshes: depth tested against the meshes,
    /// and (opaque ones) hiding the splats behind them like meshes, but left
    /// out of picks (so a marker at the cursor doesn't pick itself).
    /// See-through ones are drawn by [`SceneRenderer::paint_over`].
    pub geometry: SceneGeometry,
}

impl SceneFrame {
    /// Whether anything is drawn: meshes, plugin geometry, or an
    /// environment background.
    pub fn is_active(&self) -> bool {
        !self.draws.is_empty()
            || !self.geometry.is_empty()
            || matches!(self.lighting.background, Background::Environment { .. })
    }
}

/// The WGSL that lights a surface point: frame data, material bindings and the
/// BRDF (`frame.wgsl`, `material.wgsl`, `pbr.wgsl`). Shaders that shade mesh
/// surfaces (the mesh pass, the mesh-to-splat bake) start with it.
pub(crate) fn lighting_source() -> String {
    [
        include_str!("frame.wgsl"),
        include_str!("material.wgsl"),
        include_str!("pbr.wgsl"),
    ]
    .concat()
}

fn mesh_shader_source() -> String {
    lighting_source() + include_str!("mesh.wgsl")
}

/// Mirrors `Frame` in `frame.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    shadow_matrix: [[f32; 4]; 4],
    env_rotation: [[f32; 4]; 3],
    eye: [f32; 4],
    forward: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    env: [f32; 4],
    shadow: [f32; 4],
    range: [f32; 4],
    sh: [[f32; 4]; 9],
}

/// Mirrors `Post` in `post.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PostUniform {
    inv_proj: [[f32; 4]; 4],
    background: [f32; 4],
    background_top: [f32; 4],
    params: [f32; 4],
}

/// Mirrors `Draw` in `mesh.wgsl` (and the shadow shaders).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 3],
    color: [[f32; 4]; 3],
    params: [f32; 4],
}

impl DrawUniform {
    fn new(draw: &MeshDraw) -> Self {
        let model3 = Mat3::from_mat4(draw.model);
        Self {
            model: draw.model.to_cols_array_2d(),
            normal: mat3_padded(model3.inverse().transpose()),
            color: mat3_padded(draw.color),
            params: [draw.opacity, draw.receives as u32 as f32, 0.0, 0.0],
        }
    }
}

/// World bounds of the box `min`..`max` moved by `model`.
fn world_bounds(min: Vec3, max: Vec3, model: Mat4) -> (Vec3, Vec3) {
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for corner in 0..8 {
        let pick = |bit, a: f32, b: f32| if corner & bit == 0 { a } else { b };
        let c = Vec3::new(
            pick(1, min.x, max.x),
            pick(2, min.y, max.y),
            pick(4, min.z, max.z),
        );
        let c = model.transform_point3(c);
        lo = lo.min(c);
        hi = hi.max(c);
    }
    (lo, hi)
}

fn mat3_padded(m: Mat3) -> [[f32; 4]; 3] {
    [m.x_axis, m.y_axis, m.z_axis].map(|c| c.extend(0.0).to_array())
}

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const LINEAR_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const SAMPLES: u32 = 4;
const SHADOW_SIZE: u32 = 2048;

/// Stages that shade mesh surfaces and so see the frame and material
/// bindings: the mesh pass's fragments and the bake's compute pass.
const SHADING: wgpu::ShaderStages = wgpu::ShaderStages::FRAGMENT.union(wgpu::ShaderStages::COMPUTE);

/// Turns a projection with depth 0 at the near plane into one with depth 1
/// there and 0 at the far plane. Floats are densest near 0, so reversed
/// depth spreads precision evenly over distance.
fn reverse_depth(proj: Mat4) -> Mat4 {
    // z' = w - z.
    let flip = Mat4::from_cols_array(&[
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        0.0, 0.0, 1.0, 1.0,
    ]);
    flip * proj
}

/// Offscreen render targets at the viewport's size.
struct Targets {
    size: [u32; 2],
    color_ms: wgpu::TextureView,
    color: wgpu::TextureView,
    depth_ms: wgpu::TextureView,
    linear_depth: wgpu::Texture,
    linear_view: wgpu::TextureView,
    resolve_bind_group: wgpu::BindGroup,
    composite_bind_group: wgpu::BindGroup,
    /// The linear depth, bound for the splat shader.
    occluder: wgpu::BindGroup,
    /// See-through meshes, drawn on their own over a transparent clear.
    glass_ms: wgpu::TextureView,
    glass: wgpu::TextureView,
    glass_composite_bind_group: wgpu::BindGroup,
    /// The linear depth of the nearest surface, see-through or not.
    glass_depth: wgpu::TextureView,
    /// Bound for the splat shader with see-through meshes: the splats
    /// between them and the opaque surfaces, and those in front of them.
    behind_glass: wgpu::BindGroup,
    before_glass: wgpu::BindGroup,
}

impl Targets {
    /// Targets `size` pixels big, bound for `post`'s passes and, with
    /// `occluder_layout`, for the splat shader.
    fn new(
        device: &wgpu::Device,
        size: [u32; 2],
        occluder_layout: &wgpu::BindGroupLayout,
        post: &PostPasses,
    ) -> Self {
        use wgpu::TextureUsages as U;
        let texture =
            |label, format, samples, usage| texture_2d(device, label, size, format, samples, usage);
        let view = |label, format, samples, usage| {
            texture(label, format, samples, usage).create_view(&Default::default())
        };
        let (attach, sampled) = (
            U::RENDER_ATTACHMENT,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
        );
        let color_ms = view("scene color (MSAA)", COLOR_FORMAT, SAMPLES, attach);
        let color = view("scene color", COLOR_FORMAT, 1, sampled);
        let depth_ms = view("scene depth (MSAA)", DEPTH_FORMAT, SAMPLES, sampled);
        let linear_depth = texture(
            "scene linear depth",
            LINEAR_DEPTH_FORMAT,
            1,
            sampled | U::COPY_SRC,
        );
        let linear_view = linear_depth.create_view(&Default::default());
        let glass_ms = view("see-through meshes (MSAA)", COLOR_FORMAT, SAMPLES, attach);
        let glass = view("see-through meshes", COLOR_FORMAT, 1, sampled);
        let glass_depth = view(
            "see-through mesh linear depth",
            LINEAR_DEPTH_FORMAT,
            1,
            sampled,
        );
        // Zero: no splats are hidden for being too near.
        let no_near = texture_2d(
            device,
            "no near depth",
            [1, 1],
            LINEAR_DEPTH_FORMAT,
            1,
            U::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let bind = |pipeline: &wgpu::RenderPipeline, label, view: &wgpu::TextureView, binding| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: post.buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                ],
            })
        };
        let resolve_bind_group = bind(&post.resolve, "depth resolve", &depth_ms, 1);
        let composite_bind_group = bind(&post.composite, "scene composite", &color, 2);
        let glass_composite_bind_group = bind(&post.glass_composite, "glass composite", &glass, 2);
        let occluder = |label, far: &wgpu::TextureView, near: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: occluder_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(far),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(near),
                    },
                ],
            })
        };
        Self {
            size,
            color_ms,
            color,
            depth_ms,
            occluder: occluder("splat occluder", &linear_view, &no_near),
            behind_glass: occluder(
                "splats behind see-through meshes",
                &linear_view,
                &glass_depth,
            ),
            before_glass: occluder(
                "splats in front of see-through meshes",
                &glass_depth,
                &no_near,
            ),
            linear_depth,
            linear_view,
            resolve_bind_group,
            composite_bind_group,
            glass_ms,
            glass,
            glass_composite_bind_group,
            glass_depth,
        }
    }
}

/// A 2D texture `size` pixels big, without mips.
fn texture_2d(
    device: &wgpu::Device,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// A mesh pipeline variant.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PipelineKey {
    blend: bool,
    /// Alpha-masked: opaque ones are drawn by a shader that can't discard
    /// (`fs_opaque` in `mesh.wgsl`).
    masked: bool,
    double_sided: bool,
    /// The model matrix mirrors (negative determinant), which flips the
    /// winding of front faces.
    mirrored: bool,
}

/// What [`SceneRenderer::prepare`] drew.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawn {
    Nothing,
    /// Something, with no see-through meshes.
    Opaque,
    /// See-through meshes among it, drawn in a pass of their own.
    Glass,
}

pub struct SceneRenderer {
    /// The mesh pipelines, made as draws need them.
    pipelines: MeshPipelines,
    /// Drawing selected (or locked) faces over.
    highlights: Highlights,
    background_pipeline: wgpu::RenderPipeline,
    post: PostPasses,
    frame: FrameGroup,
    draws: DrawGroup,
    shadow: Shadows,
    environment: Environment,
    targets: Option<Targets>,
    cache: MeshCache,
    /// Makes the mipmaps of mesh textures and environment maps.
    mips: MipGenerator,
    pick: Pick,
    /// What the last [`SceneRenderer::prepare`] drew.
    drawn: Drawn,
    /// The mesh-to-splat bake, made on first use.
    baker: Option<bake::Baker>,
    /// Images of the face seen per pixel, made on first use.
    face_ids: Option<face_ids::FaceIdRenderer>,
    sky: SkyOcclusion,
    relight: Relighting,
    /// [`SceneFrame::geometry`].
    geometry: GeometryRenderer,
}

/// The mesh pipelines (`mesh.wgsl`), one per [`PipelineKey`] draws need.
struct MeshPipelines {
    module: wgpu::ShaderModule,
    /// The frame, material and draw bind groups.
    layout: wgpu::PipelineLayout,
    /// Drawing meshes.
    color: HashMap<PipelineKey, wgpu::RenderPipeline>,
    /// Writing the depth of see-through meshes, by their pipelines' keys.
    depth: HashMap<PipelineKey, wgpu::RenderPipeline>,
}

impl MeshPipelines {
    fn new(device: &wgpu::Device, layouts: [&wgpu::BindGroupLayout; 3]) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh.wgsl"),
            source: wgpu::ShaderSource::Wgsl(mesh_shader_source().into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &layouts.map(Some),
            immediate_size: 0,
        });
        Self {
            module,
            layout,
            color: HashMap::new(),
            depth: HashMap::new(),
        }
    }

    /// Makes the pipelines `items` need that aren't made yet.
    fn make(&mut self, device: &wgpu::Device, items: &[Item]) {
        for item in items {
            if !self.color.contains_key(&item.key) {
                let pipeline = self.create(device, item.key, false);
                self.color.insert(item.key, pipeline);
            }
            if item.key.blend && !self.depth.contains_key(&item.key) {
                let pipeline = self.create(device, item.key, true);
                self.depth.insert(item.key, pipeline);
            }
        }
    }

    /// A pipeline drawing meshes, or with `depth_only` writing (see-through)
    /// meshes' depth and nothing else.
    fn create(
        &self,
        device: &wgpu::Device,
        key: PipelineKey,
        depth_only: bool,
    ) -> wgpu::RenderPipeline {
        let blend =
            (key.blend && !depth_only).then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(Vertex::layout())],
            },
            primitive: wgpu::PrimitiveState {
                front_face: if key.mirrored {
                    wgpu::FrontFace::Cw
                } else {
                    wgpu::FrontFace::Ccw
                },
                cull_mode: (!key.double_sided).then_some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                // Blended surfaces don't hide what's behind them.
                depth_write_enabled: Some(!key.blend || depth_only),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(match (depth_only, key.blend, key.masked) {
                    (true, _, _) => "fs_depth_only",
                    (false, true, _) => "fs_blend",
                    (false, false, true) => "fs_masked",
                    (false, false, false) => "fs_opaque",
                }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend,
                    write_mask: if depth_only {
                        wgpu::ColorWrites::empty()
                    } else {
                        wgpu::ColorWrites::ALL
                    },
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// The full-screen passes of `post.wgsl`: resolving the mesh pass's depth
/// to linear depth, and compositing the meshes into the viewport.
struct PostPasses {
    /// Their uniform ([`PostUniform`]).
    buffer: wgpu::Buffer,
    resolve: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    /// [`SceneRenderer::paint_glass`].
    glass_composite: wgpu::RenderPipeline,
    /// The viewport's format is sRGB, which the composite has to know.
    srgb_target: bool,
}

impl PostPasses {
    /// `target_format` is the viewport's.
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post.wgsl"),
            source: wgpu::ShaderSource::Wgsl(
                [include_str!("tonemap.wgsl"), include_str!("post.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        let pipeline = |label, entry, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene post"),
                size: size_of::<PostUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            resolve: pipeline(
                "depth resolve",
                "fs_resolve_depth",
                LINEAR_DEPTH_FORMAT,
                None,
            ),
            composite: pipeline(
                "scene composite",
                "fs_composite",
                target_format,
                Some(crate::target::UNDER),
            ),
            glass_composite: pipeline(
                "glass composite",
                "fs_composite_glass",
                target_format,
                Some(crate::target::UNDER),
            ),
            srgb_target: target_format.is_srgb(),
        }
    }

    /// Writes the post-processing pass's uniform: `proj`'s inverse, the
    /// background (or that there's none), exposure and tone mapping of
    /// `lighting`.
    fn write(&self, queue: &wgpu::Queue, lighting: &Lighting, proj: Mat4) {
        let post = PostUniform {
            inv_proj: proj.inverse().to_cols_array_2d(),
            background: [
                lighting.background_color[0],
                lighting.background_color[1],
                lighting.background_color[2],
                1.0,
            ],
            background_top: [
                lighting.background_top[0],
                lighting.background_top[1],
                lighting.background_top[2],
                1.0,
            ],
            params: [
                lighting.exposure.exp2(),
                crate::scene::tone_mapping_mode(lighting.tone_mapping) as f32,
                self.srgb_target as u32 as f32,
                (lighting.background == Background::None) as u32 as f32,
            ],
        };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&post));
    }

    /// Resolves the mesh pass's depth to linear view depth in `into` (only
    /// at the pixel `only`, if given).
    fn resolve_depth(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets,
        into: &wgpu::TextureView,
        only: Option<[u32; 2]>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh depth resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: into,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some([x, y]) = only {
            pass.set_scissor_rect(x, y, 1, 1);
        }
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &targets.resolve_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The frame uniform ([`FrameUniform`]) and what's bound with it
/// ([`FrameBindings`]): group 0 of the mesh shaders.
struct FrameGroup {
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl FrameGroup {
    fn new(
        device: &wgpu::Device,
        environment: &Environment,
        shadow: &Shadows,
        sky: &SkyOcclusion,
    ) -> Self {
        let layout = frame_layout(device);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene frame"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = FrameBindings {
            buffer: &buffer,
            environment: &environment.gpu,
            env_sampler: &environment.sampler,
            shadow_view: &shadow.view,
            shadow_sampler: &shadow.sampler,
            sky_uniform: &sky.uniform,
            sky_maps: sky.shown_maps(),
        }
        .bind_group(device, &layout);
        Self {
            layout,
            buffer,
            bind_group,
        }
    }
}

/// The per-draw uniforms ([`DrawUniform`]), one every `stride` bytes of
/// `buffer`, bound at each draw's offset: group 2 of the mesh shaders.
struct DrawGroup {
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// Bytes between per-draw uniforms (the device's offset alignment).
    stride: u64,
}

impl DrawGroup {
    fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh draw"),
            entries: &[uniform_entry(
                0,
                wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                true,
            )],
        });
        let stride = u64::from(device.limits().min_uniform_buffer_offset_alignment)
            .max(size_of::<DrawUniform>() as u64);
        let (buffer, bind_group) = draw_buffer(device, &layout, stride, 64);
        Self {
            layout,
            buffer,
            bind_group,
            stride,
        }
    }

    /// A buffer of `count` draws' uniforms, in this layout and stride, and
    /// its bind group: for the passes that draw meshes with draws of their
    /// own (the sun's and the sky's maps, the bake).
    fn buffer_for(&self, device: &wgpu::Device, count: u64) -> (wgpu::Buffer, wgpu::BindGroup) {
        draw_buffer(device, &self.layout, self.stride, count)
    }
}

/// Reading back the mesh depth at a pixel ([`SceneFrame::pick`]).
struct Pick {
    readback: Readback,
    /// A pick was asked for while nothing was drawn: answer "nothing" once.
    empty: bool,
}

impl Pick {
    /// The pixel to read `frame`'s pick at, in a viewport `size` big: none
    /// if it asks for none, or while the last one is read back.
    fn pixel(&self, frame: &SceneFrame, size: [u32; 2]) -> Option<[u32; 2]> {
        let [x, y] = frame.pick.filter(|_| !self.readback.busy())?;
        Some([
            (x.max(0.0) as u32).min(size[0] - 1),
            (y.max(0.0) as u32).min(size[1] - 1),
        ])
    }

    /// Answers `frame`'s pick, if it asks for one, with nothing, when nothing
    /// is drawn.
    fn answer_nothing(&mut self, frame: &SceneFrame) {
        if frame.pick.is_some() && !self.readback.busy() {
            self.empty = true;
        }
    }

    /// Records copying the linear depth at `px` to read back.
    fn copy(&mut self, encoder: &mut wgpu::CommandEncoder, targets: &Targets, px: [u32; 2]) {
        self.readback.copy_texel(encoder, &targets.linear_depth, px);
    }

    /// See [`SceneRenderer::poll_pick`].
    fn poll(&mut self, device: &wgpu::Device) -> Option<Option<f32>> {
        if self.empty {
            self.empty = false;
            return Some(None);
        }
        let bytes = self.readback.poll(device)?;
        let depth = f32::from_le_bytes(bytes[..4].try_into().ok()?);
        Some((depth.is_finite() && depth < 1e30).then_some(depth))
    }
}

/// The sun's and the sky's maps of splats and meshes, for relit splats and
/// for splats shading meshes.
#[derive(Default)]
struct Relighting {
    /// The sun's shadow map of splats and meshes, while splats are relit or
    /// shade meshes.
    sun: sun::SunShadows,
    /// The relit splats' sky occlusion.
    sky_light: sky_light::SkyLight,
    /// What the splats the maps draw were listed for.
    listed: Option<sun::SplatKey>,
}

impl SceneRenderer {
    /// `target_format` is the format of the viewport [`SceneRenderer::paint`]
    /// draws into.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let draws = DrawGroup::new(device);
        let cache = MeshCache::new(device, queue);
        let shadow = Shadows::new(device, &draws.layout, &cache.material_layout);
        let sky = SkyOcclusion::new(device);
        let mut mips = MipGenerator::new(device);
        let environment = Environment::new(device, queue, &mut mips);
        let frame = FrameGroup::new(device, &environment, &shadow, &sky);
        let layouts = [&frame.layout, &cache.material_layout, &draws.layout];
        let pipelines = MeshPipelines::new(device, layouts);
        let highlights = Highlights::new(device, &pipelines.module, &pipelines.layout, layouts);
        Self {
            background_pipeline: background_pipeline(device, &frame.layout),
            pipelines,
            highlights,
            post: PostPasses::new(device, target_format),
            frame,
            draws,
            shadow,
            environment,
            targets: None,
            cache,
            mips,
            pick: Pick {
                readback: Readback::new(device, "mesh pick readback", 256),
                empty: false,
            },
            drawn: Drawn::Nothing,
            baker: None,
            face_ids: None,
            sky,
            relight: Relighting::default(),
            geometry: GeometryRenderer::new(device, target_format),
        }
    }

    /// Uses `image` for lighting and the background; `None` goes back to
    /// the default sky.
    pub fn set_environment(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: Option<&HdrImage>,
    ) {
        if self.environment.set(device, queue, image, &mut self.mips) {
            self.rebind_frame(device);
        }
    }

    /// Uploads the meshes `scenes` use (and frees those no longer used).
    /// Call after edits, before drawing their draws. Draws may name the
    /// `subsets` in place of their primitives.
    pub fn sync_meshes<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scenes: impl Iterator<Item = &'a MeshScene>,
        subsets: &[FaceSubset],
    ) {
        self.cache
            .sync(device, queue, &mut self.mips, scenes, subsets);
    }

    /// Records the scene's passes into `encoder`. `occluder_layout` is the
    /// splat renderer's [`crate::SplatRenderer::occluder_layout`].
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &SceneFrame,
        occluder_layout: &wgpu::BindGroupLayout,
    ) {
        self.pick.readback.start();
        if !frame.is_active() {
            self.drawn = Drawn::Nothing;
            self.pick.answer_nothing(frame);
            return;
        }
        let size = frame.viewport_px.map(|v| (v.round() as u32).max(1));
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            self.targets = Some(Targets::new(device, size, occluder_layout, &self.post));
        }

        let eye = frame.view.inverse().w_axis.truncate();
        let draws = self.write_draws(device, queue, &frame.draws, eye);
        self.pipelines.make(device, &draws.items);
        self.highlights.prepare(device, frame, &draws.items);
        // See-through draws (last) go in a pass of their own, so the
        // splats behind them can be drawn before them.
        let (opaque, glass) = draws
            .items
            .split_at(draws.items.partition_point(|i| !i.key.blend));
        self.drawn = if glass.is_empty() {
            Drawn::Opaque
        } else {
            Drawn::Glass
        };
        let lighting = &frame.lighting;
        // The sun's map of splats and meshes, if `update_sun_shadows` keeps one.
        let shadow = match self.relight.sun.shown() {
            Some((_, shown)) => shown.clone(),
            None => self.render_shadow_map(queue, encoder, &draws, lighting.sun, &self.shadow.view),
        };

        let proj = reverse_depth(frame.proj);
        let view_proj = proj * frame.view;
        let camera = FrameCamera {
            view_proj,
            eye,
            forward: -frame.view.row(2).truncate(),
            orthographic: frame.proj.w_axis.w == 1.0,
        };
        let uniform = self.frame_uniform(lighting, &shadow, &camera, frame.depth_range);
        queue.write_buffer(&self.frame.buffer, 0, bytemuck::bytes_of(&uniform));
        self.post.write(queue, lighting, proj);

        let Some(targets) = &self.targets else {
            return;
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("meshes"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.color_ms,
                    depth_slice: None,
                    resolve_target: Some(&targets.color),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_ms,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.frame.bind_group, &[]);
            if frame.lighting.background != Background::None {
                pass.set_pipeline(&self.background_pipeline);
                pass.draw(0..3, 0..1);
            }
            self.draw_items(&mut pass, opaque, &self.pipelines.color);
            let draws = &self.draws.bind_group;
            self.highlights
                .draw(&mut pass, frame, opaque, &self.cache, draws);
        }
        let pick = self.pick.pixel(frame, size);
        let geometry = &frame.geometry;
        // Picks see the meshes alone: with geometry, the pixel is resolved
        // before it's drawn over.
        if !geometry.is_empty()
            && let Some(px) = pick
        {
            let linear = &targets.linear_view;
            self.post.resolve_depth(encoder, targets, linear, Some(px));
            self.pick.copy(encoder, targets, px);
        }
        let depth = &targets.depth_ms;
        self.geometry.prepare(
            device, queue, encoder, geometry, frame.view, proj, size, depth,
        );
        self.post
            .resolve_depth(encoder, targets, &targets.linear_view, None);
        if geometry.is_empty()
            && let Some(px) = pick
        {
            self.pick.copy(encoder, targets, px);
        }
        if glass.is_empty() {
            return;
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("see-through meshes"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.glass_ms,
                    depth_slice: None,
                    resolve_target: Some(&targets.glass),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_ms,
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
            pass.set_bind_group(0, &self.frame.bind_group, &[]);
            self.draw_items(&mut pass, glass, &self.pipelines.color);
            self.highlights
                .draw(&mut pass, frame, glass, &self.cache, &self.draws.bind_group);
            // Then their depth, for the splats in front of them.
            self.draw_items(&mut pass, glass, &self.pipelines.depth);
        }
        self.post
            .resolve_depth(encoder, targets, &targets.glass_depth, None);
    }

    /// Records `items` with their pipelines from `pipelines`.
    fn draw_items(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        items: &[Item],
        pipelines: &HashMap<PipelineKey, wgpu::RenderPipeline>,
    ) {
        let mut current = None;
        for item in items {
            if current != Some(item.key) {
                pass.set_pipeline(&pipelines[&item.key]);
                current = Some(item.key);
            }
            let p = &self.cache.primitives[&item.primitive];
            let material = &self.cache.materials[&p.material];
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.set_bind_group(2, &self.draws.bind_group, &[item.offset]);
            pass.set_vertex_buffer(0, p.vertices.slice(..));
            pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..p.index_count, 0, 0..1);
        }
    }

    /// Draws the meshes and background into the viewport (whose area the
    /// pass's viewport must cover), if [`SceneRenderer::prepare`] drew any,
    /// under what it holds: after the splats.
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(targets) = self
            .targets
            .as_ref()
            .filter(|_| self.drawn != Drawn::Nothing)
        else {
            return;
        };
        // The geometry is in front of the meshes and background: under the
        // splats, but over them.
        self.geometry.paint(pass);
        pass.set_pipeline(&self.post.composite);
        pass.set_bind_group(0, &targets.composite_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Draws see-through plugin geometry ([`SceneFrame::geometry`]) over
    /// the splats: call last. Splats have no depth to test against,
    /// so it shows over all of them, hidden only by meshes and opaque
    /// geometry in front.
    pub fn paint_over(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.drawn != Drawn::Nothing {
            self.geometry.paint_over(pass);
        }
    }

    /// The mesh depth for the splat shader to test against, if meshes
    /// were drawn this frame. With see-through meshes
    /// ([`SceneRenderer::behind_glass`]), it keeps only the splats in front
    /// of them.
    pub fn occluder(&self) -> Option<&wgpu::BindGroup> {
        let targets = self
            .targets
            .as_ref()
            .filter(|_| self.drawn != Drawn::Nothing)?;
        Some(if self.drawn == Drawn::Glass {
            &targets.before_glass
        } else {
            &targets.occluder
        })
    }

    /// If see-through meshes were drawn this frame: an occluder keeping the
    /// splats between them and the surfaces behind them. Paint the splats
    /// with [`SceneRenderer::occluder`], then [`SceneRenderer::paint_glass`],
    /// then the splats again with this, so the meshes go between the two.
    /// Exact with one see-through surface in front of a pixel's splats;
    /// splats between two of them count as behind both.
    pub fn behind_glass(&self) -> Option<&wgpu::BindGroup> {
        self.targets
            .as_ref()
            .filter(|_| self.drawn == Drawn::Glass)
            .map(|t| &t.behind_glass)
    }

    /// Blends the see-through meshes under what the viewport holds: see
    /// [`SceneRenderer::behind_glass`].
    pub fn paint_glass(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(targets) = self.targets.as_ref().filter(|_| self.drawn == Drawn::Glass) else {
            return;
        };
        pass.set_pipeline(&self.post.glass_composite);
        pass.set_bind_group(0, &targets.glass_composite_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Once a pick ([`SceneFrame::pick`]) has been read back: the view depth
    /// of the mesh at that pixel, or `Some(None)` if there is none. Call
    /// every frame.
    pub fn poll_pick(&mut self, device: &wgpu::Device) -> Option<Option<f32>> {
        self.pick.poll(device)
    }

    /// Whether highlights can mark faces by bitset
    /// ([`HighlightFaces::Bits`]); else they need index lists.
    pub fn masks_faces(&self) -> bool {
        self.highlights.masks_faces()
    }

    /// The nearest face per pixel of `draws` (synced with
    /// [`SceneRenderer::sync_meshes`]) seen through `view_proj`: an image
    /// `size` pixels big, rows top to bottom, of [`FaceIdDraw::first`] plus
    /// the face's index in its primitive, or `u32::MAX` where none is seen,
    /// as `gw_core::faces::render_faces` makes it. Waits for the GPU, so
    /// `None` on the web; also if a primitive isn't synced, or is too big.
    pub fn render_face_ids(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view_proj: Mat4,
        size: [u32; 2],
        draws: &[FaceIdDraw],
    ) -> Option<Vec<u32>> {
        if cfg!(target_arch = "wasm32") {
            return None;
        }
        self.face_ids
            .get_or_insert_with(|| face_ids::FaceIdRenderer::new(device))
            .render(device, queue, &self.cache, view_proj, size, draws)
    }

    /// Writes the per-draw uniforms of `draws` (those whose meshes are
    /// uploaded) and orders them for drawing: opaque ones grouped by
    /// pipeline, then blended ones far to near from `eye`.
    fn write_draws(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draws: &[MeshDraw],
        eye: Vec3,
    ) -> Draws {
        let mut items = Vec::with_capacity(draws.len());
        let mut uniforms: Vec<u8> = Vec::with_capacity(draws.len() * self.draws.stride as usize);
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for (index, draw) in draws.iter().enumerate() {
            let Some(p) = self.cache.primitives.get(&draw.primitive) else {
                continue;
            };
            let Some(material) = self.cache.materials.get(&p.material) else {
                continue;
            };
            let center = draw.model.transform_point3((p.min + p.max) * 0.5);
            let (draw_lo, draw_hi) = world_bounds(p.min, p.max, draw.model);
            lo = lo.min(draw_lo);
            hi = hi.max(draw_hi);
            let model3 = Mat3::from_mat4(draw.model);
            let uniform = DrawUniform::new(draw);
            let offset = uniforms.len() as u32;
            uniforms.extend_from_slice(bytemuck::bytes_of(&uniform));
            uniforms.resize(offset as usize + self.draws.stride as usize, 0);
            items.push(Item {
                key: PipelineKey {
                    blend: material.blend || draw.opacity < 0.999,
                    masked: material.masked,
                    double_sided: material.double_sided,
                    mirrored: model3.determinant() < 0.0,
                },
                primitive: draw.primitive,
                draw: index,
                offset,
                distance: (center - eye).length(),
            });
        }
        if uniforms.len() as u64 > self.draws.buffer.size() {
            let count = (uniforms.len() as u64 / self.draws.stride).next_power_of_two();
            (self.draws.buffer, self.draws.bind_group) =
                draw_buffer(device, &self.draws.layout, self.draws.stride, count);
        }
        if !uniforms.is_empty() {
            queue.write_buffer(&self.draws.buffer, 0, &uniforms);
        }
        items.sort_by(|a, b| {
            a.key.blend.cmp(&b.key.blend).then_with(|| {
                if a.key.blend {
                    b.distance.total_cmp(&a.distance)
                } else {
                    // Masked ones last, and near to far within a pipeline,
                    // so the depth test drops hidden fragments before
                    // they're shaded (see `surface_cut` in `mesh.wgsl`).
                    let order = |k: &PipelineKey| (k.masked, k.double_sided, k.mirrored);
                    order(&a.key)
                        .cmp(&order(&b.key))
                        .then(a.distance.total_cmp(&b.distance))
                }
            })
        });
        Draws { items, lo, hi }
    }

    /// Records the sun's shadow map of the opaque `draws`, if the sun casts
    /// shadows, into `target`. The map covers the draws' bounding sphere.
    fn render_shadow_map(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        draws: &Draws,
        sun: Option<Sun>,
        target: &wgpu::TextureView,
    ) -> ShadowMap {
        let (lo, hi) = (draws.lo, draws.hi);
        let Some(sun) = sun.filter(|s| s.shadows && lo.x <= hi.x) else {
            return ShadowMap::NONE;
        };
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(1e-3);
        let dir = sun.direction.normalize();
        let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
        let view = glam::camera::rh::view::look_to_mat4(center + dir * radius * 2.0, -dir, up);
        let proj = glam::camera::rh::proj::directx::orthographic(
            -radius,
            radius,
            -radius,
            radius,
            0.0,
            radius * 4.0,
        );
        let matrix = proj * view;
        queue.write_buffer(
            &self.shadow.buffer,
            0,
            bytemuck::bytes_of(&matrix.to_cols_array_2d()),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow map"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let casters: Vec<(Id, u32)> = draws
            .items
            .iter()
            .filter(|i| !i.key.blend)
            .map(|i| (i.primitive, i.offset))
            .collect();
        draw_casters(
            &mut pass,
            &self.cache,
            &self.shadow.pipelines,
            &self.shadow.bind_group,
            &self.draws.bind_group,
            &casters,
        );
        ShadowMap {
            matrix,
            texel: 2.0 * radius / SHADOW_SIZE as f32,
            enabled: true,
        }
    }

    fn frame_uniform(
        &self,
        lighting: &Lighting,
        shadow: &ShadowMap,
        camera: &FrameCamera,
        depth_range: Option<[f32; 2]>,
    ) -> FrameUniform {
        let sun = lighting
            .sun
            .map(|s| (s.direction.normalize(), s.color * s.intensity));
        FrameUniform {
            view_proj: camera.view_proj.to_cols_array_2d(),
            inv_view_proj: camera.view_proj.inverse().to_cols_array_2d(),
            shadow_matrix: shadow.matrix.to_cols_array_2d(),
            env_rotation: mat3_padded(lighting.environment_rotation),
            eye: camera
                .eye
                .extend(camera.orthographic as u32 as f32)
                .to_array(),
            forward: camera.forward.extend(0.0).to_array(),
            sun_dir: sun.map_or([0.0; 4], |(d, _)| d.extend(1.0).to_array()),
            sun_color: sun.map_or([0.0; 4], |(_, c)| {
                c.extend(shadow.enabled as u32 as f32).to_array()
            }),
            env: [
                lighting.environment_intensity,
                environment::SPECULAR_LEVELS as f32,
                match lighting.background {
                    Background::Environment { blur } => blur.clamp(0.0, 1.0),
                    Background::Solid | Background::None => 0.0,
                },
                matches!(lighting.background, Background::Environment { .. }) as u32 as f32,
            ],
            shadow: [shadow.texel, 0.0, 0.0, 0.0],
            range: depth_range.map_or([0.0; 4], |[near, far]| [near, far, 1.0, 0.0]),
            sh: self.environment.gpu.sh,
        }
    }
}

/// A mesh draw whose uniforms are written: [`SceneRenderer::write_draws`].
struct Item {
    key: PipelineKey,
    primitive: Id,
    /// Index into [`SceneFrame::draws`].
    draw: usize,
    /// Of its uniforms in the draw buffer.
    offset: u32,
    /// Distance of the bounds' center from the eye, for sorting.
    distance: f32,
}

/// Draws ready to record, and their world bounds.
struct Draws {
    items: Vec<Item>,
    lo: Vec3,
    hi: Vec3,
}

/// Drawing meshes' depth as a light sees them (`shadow.wgsl`,
/// `shadow_masked.wgsl`), and the sun's shadow map of meshes made so. The
/// maps of splats and meshes the sun and the sky light relit splats by
/// (`sun.rs`, `sky_light.rs`), and the contact shadows (`occlusion.rs`),
/// draw with the same pipelines and are read with the same sampler.
struct Shadows {
    /// Drawing into maps in [`DEPTH_FORMAT`].
    pipelines: CasterPipelines,
    /// The opaque and masked pipelines' layouts and modules, for
    /// [`Shadows::pipelines_for`].
    layouts: [wgpu::PipelineLayout; 2],
    modules: [wgpu::ShaderModule; 2],
    /// The shadow shaders' group 0: the light matrix.
    frame_layout: wgpu::BindGroupLayout,
    /// The sun's light matrix, for its map of meshes.
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// The sun's map of meshes.
    view: wgpu::TextureView,
    /// Compares depths, filtered.
    sampler: wgpu::Sampler,
}

/// One uniform buffer's entry in a bind group layout.
fn uniform_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    dynamic: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The layout of the frame's bind group, which [`FrameBindings`] fills.
fn frame_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let shading_texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: SHADING,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let float = wgpu::TextureSampleType::Float { filterable: true };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene frame"),
        entries: &[
            uniform_entry(0, wgpu::ShaderStages::VERTEX | SHADING, false),
            shading_texture(1, float),
            shading_texture(2, float),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: SHADING,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            shading_texture(4, wgpu::TextureSampleType::Depth),
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: SHADING,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            uniform_entry(6, SHADING, false),
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: SHADING,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
        ],
    })
}

/// Draws the environment behind the meshes, bound with the frame's group.
fn background_pipeline(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("background.wgsl"),
        source: wgpu::ShaderSource::Wgsl(
            [include_str!("frame.wgsl"), include_str!("background.wgsl")]
                .concat()
                .into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("background"),
        bind_group_layouts: &[Some(frame_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("background"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(COLOR_FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Shadows {
    /// `draw_layout` lays out the meshes' per-draw uniforms,
    /// `material_layout` their materials.
    fn new(
        device: &wgpu::Device,
        draw_layout: &wgpu::BindGroupLayout,
        material_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let modules = [
            ("shadow.wgsl", include_str!("shadow.wgsl").to_owned()),
            (
                "shadow_masked.wgsl",
                [
                    include_str!("material.wgsl"),
                    include_str!("shadow_masked.wgsl"),
                ]
                .concat(),
            ),
        ]
        .map(|(label, source)| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow frame"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX, false)],
        });
        let layouts = [
            ("shadow", vec![&frame_layout, draw_layout]),
            (
                "shadow masked",
                vec![&frame_layout, material_layout, draw_layout],
            ),
        ]
        .map(|(label, groups)| {
            let groups: Vec<_> = groups.into_iter().map(Some).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &groups,
                immediate_size: 0,
            })
        });
        let pipelines = caster_pipelines(device, &layouts, &modules, DEPTH_FORMAT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow frame"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow frame"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let view = shadow_map_view(device, "shadow map");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        Self {
            pipelines,
            layouts,
            modules,
            frame_layout,
            buffer,
            bind_group,
            view,
            sampler,
        }
    }

    /// The pipelines drawing casters into maps in `format`.
    fn pipelines_for(&self, device: &wgpu::Device, format: wgpu::TextureFormat) -> CasterPipelines {
        caster_pipelines(device, &self.layouts, &self.modules, format)
    }
}

/// The pipelines that draw meshes' depth as a light sees them, into maps of
/// one format: [`draw_casters`] picks one per draw.
struct CasterPipelines {
    /// Opaque meshes (`shadow.wgsl`), depth only: a shader that may discard
    /// would have the depth test wait for it.
    opaque: wgpu::RenderPipeline,
    /// Alpha-masked ones (`shadow_masked.wgsl`), cut out as the mesh pass
    /// cuts them.
    masked: wgpu::RenderPipeline,
}

/// [`CasterPipelines`] from the opaque and masked `layouts` and `modules`.
fn caster_pipelines(
    device: &wgpu::Device,
    layouts: &[wgpu::PipelineLayout; 2],
    modules: &[wgpu::ShaderModule; 2],
    format: wgpu::TextureFormat,
) -> CasterPipelines {
    CasterPipelines {
        opaque: shadow_pipeline(device, &layouts[0], &modules[0], format, false),
        masked: shadow_pipeline(device, &layouts[1], &modules[1], format, true),
    }
}

/// Records the depth of `casters` (primitives, and the offsets of their
/// uniforms in `draws`) as the light bound with `light` sees them: the
/// opaque ones, then the alpha-masked ones with their materials.
fn draw_casters(
    pass: &mut wgpu::RenderPass<'_>,
    cache: &MeshCache,
    pipelines: &CasterPipelines,
    light: &wgpu::BindGroup,
    draws: &wgpu::BindGroup,
    casters: &[(Id, u32)],
) {
    for masked in [false, true] {
        let mut started = false;
        for &(primitive, offset) in casters {
            let p = &cache.primitives[&primitive];
            let Some(material) = cache.materials.get(&p.material) else {
                continue;
            };
            if material.masked != masked {
                continue;
            }
            if !started {
                started = true;
                pass.set_pipeline(if masked {
                    &pipelines.masked
                } else {
                    &pipelines.opaque
                });
                pass.set_bind_group(0, light, &[]);
            }
            if masked {
                pass.set_bind_group(1, &material.bind_group, &[]);
                pass.set_bind_group(2, draws, &[offset]);
            } else {
                pass.set_bind_group(1, draws, &[offset]);
            }
            pass.set_vertex_buffer(0, p.vertices.slice(..));
            pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..p.index_count, 0, 0..1);
        }
    }
}

/// Where the sun's shadow map is, for the frame uniform.
#[derive(Clone)]
struct ShadowMap {
    /// World to shadow-map space.
    matrix: Mat4,
    /// Texel size in world units.
    texel: f32,
    enabled: bool,
}

impl ShadowMap {
    const NONE: Self = Self {
        matrix: Mat4::IDENTITY,
        texel: 0.0,
        enabled: false,
    };
}

/// The camera, as the frame uniform needs it.
struct FrameCamera {
    /// With reversed depth.
    view_proj: Mat4,
    eye: Vec3,
    forward: Vec3,
    orthographic: bool,
}

/// The `mode` of `display_color` in `tonemap.wgsl`.
pub(crate) fn tone_mapping_mode(tone_mapping: ToneMapping) -> u32 {
    match tone_mapping {
        ToneMapping::Neutral => 0,
        ToneMapping::Aces => 1,
        ToneMapping::None => 2,
    }
}

fn draw_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    stride: u64,
    count: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh draws"),
        size: stride * count.max(1),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mesh draws"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(size_of::<DrawUniform>() as u64),
            }),
        }],
    });
    (buffer, bind_group)
}

/// A depth-only mesh pipeline of `shadow.wgsl` or `shadow_masked.wgsl`
/// (`module`, with its `layout`), drawing into `format`; with `cut`, its
/// fragment shader discards what the material masks.
fn shadow_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    cut: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(Vertex::layout())],
        },
        // Both sides cast shadows: open meshes would leak light otherwise.
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: 0,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        }),
        multisample: Default::default(),
        fragment: cut.then(|| wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// A depth texture for the sun's shadow map.
fn shadow_map_view(device: &wgpu::Device, label: &str) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: SHADOW_SIZE,
                height: SHADOW_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// What the frame bind group (`frame.wgsl`'s group 0) binds, by name:
/// several are of one type, so a slip in their order would still build.
struct FrameBindings<'a> {
    buffer: &'a wgpu::Buffer,
    environment: &'a GpuEnvironment,
    env_sampler: &'a wgpu::Sampler,
    shadow_view: &'a wgpu::TextureView,
    shadow_sampler: &'a wgpu::Sampler,
    sky_uniform: &'a wgpu::Buffer,
    sky_maps: &'a wgpu::TextureView,
}

impl FrameBindings<'_> {
    fn bind_group(&self, device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::BindGroup {
        let Self {
            buffer,
            environment,
            env_sampler,
            shadow_view,
            shadow_sampler,
            sky_uniform,
            sky_maps,
        } = *self;
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene frame"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&environment.source),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&environment.specular),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(env_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: sky_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(sky_maps),
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gw_core::mesh::{AlphaMode, Material, Mesh, Primitive};
    use gw_core::{SplatCloud, SplatState};

    use super::*;
    use crate::radix_sort::tests::device;
    use crate::{FrameParams, GpuSplats, SplatRenderer, ViewportDraw, ViewportTarget};

    const SIZE: u32 = 64;
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    /// A rectangle in the plane z = `z`, facing +Z, spanning `x0..x1` × `y0..y1`.
    fn quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32, material: Material) -> MeshScene {
        let p = Primitive::new(
            vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]],
            None,
            vec![0, 1, 2, 0, 2, 3],
            Arc::new(material),
        );
        MeshScene::single(Mesh::new("quad", vec![p]))
    }

    /// Renders the scene, then `splats` (if any) on top as the app does, from
    /// a camera at the origin looking down -Z; returns the RGBA8 pixels, row
    /// by row. Without splats, the splat pipeline isn't built at all.
    fn render(
        scenes: &[&MeshScene],
        splats: Option<&SplatCloud>,
        lighting: Lighting,
        fov: f32,
    ) -> Option<Vec<[u8; 4]>> {
        render_sh(scenes, splats, lighting, fov, 0)
    }

    /// [`render`] with splat SH up to `sh_degree`.
    fn render_sh(
        scenes: &[&MeshScene],
        splats: Option<&SplatCloud>,
        lighting: Lighting,
        fov: f32,
        sh_degree: u32,
    ) -> Option<Vec<[u8; 4]>> {
        let layers = TestLayers::default();
        render_layers(scenes, splats, &layers, lighting, fov, sh_degree)
    }

    /// Layer settings for [`render_layers`].
    #[derive(Default)]
    struct TestLayers {
        /// For every mesh.
        mesh: LayerParams,
        /// The splats' layers (one with defaults if empty)...
        splats: Vec<LayerParams>,
        /// ... and each splat's (all in the first if empty).
        layer_of: Vec<u16>,
        /// [`FrameParams::exposure`] (1 if `None`).
        splat_exposure: Option<f32>,
        /// [`FrameParams::relight`].
        relight: Option<crate::Relight>,
        /// Instead of the default sky.
        environment: Option<Arc<HdrImage>>,
        /// [`SceneFrame::highlights`].
        highlights: Vec<FaceHighlight>,
        /// Leave out highlights by bitset if the device can't draw them.
        needs_masks: bool,
        /// [`SceneFrame::depth_range`].
        depth_range: Option<[f32; 2]>,
        /// [`SceneFrame::geometry`].
        geometry: SceneGeometry,
    }

    /// The splat renderer's occluder layout, for scenes without splats.
    fn occluder_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[0, 1].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }),
        })
    }

    /// What [`render_layers`] draws the splats with.
    fn splat_frame(
        proj: Mat4,
        layers: &TestLayers,
        sh_degree: u32,
        mesh_occlusion: bool,
    ) -> FrameParams {
        let splat_layers = match layers.splats.len() {
            0 => vec![LayerParams::default()],
            _ => layers.splats.clone(),
        };
        FrameParams {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [SIZE as f32; 2],
            max_sh_degree: sh_degree,
            mip_filter: false,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers: splat_layers,
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: true,
            only_selected: false,
            rings: false,
            mesh_occlusion,
            exposure: layers.splat_exposure.unwrap_or(1.0),
            relight: layers.relight,
            split_plane: None,
            colors: None,
        }
    }

    /// [`render_sh`] with the meshes and splats in layers set up by `layers`.
    fn render_layers(
        scenes: &[&MeshScene],
        splats: Option<&SplatCloud>,
        layers: &TestLayers,
        lighting: Lighting,
        fov: f32,
        sh_degree: u32,
    ) -> Option<Vec<[u8; 4]>> {
        let none = |_: Drawn<'_>| {};
        render_layers_then(scenes, splats, layers, lighting, fov, sh_degree, none)
    }

    /// What [`render_layers_then`] drew the splats with.
    struct Drawn<'a> {
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        renderer: &'a SplatRenderer,
        splats: &'a GpuSplats,
        frame: &'a FrameParams,
    }

    /// [`render_layers`], then `then` with what drew the splats (if any),
    /// their sun shadow and sky occlusion worked out.
    fn render_layers_then(
        scenes: &[&MeshScene],
        splats: Option<&SplatCloud>,
        layers: &TestLayers,
        lighting: Lighting,
        fov: f32,
        sh_degree: u32,
        then: impl FnOnce(Drawn<'_>),
    ) -> Option<Vec<[u8; 4]>> {
        let (device, queue) = device()?;
        // Drawn as the viewport draws, into its target, then onto a FORMAT
        // surface.
        let format = ViewportTarget::FORMAT;
        let mut scene = SceneRenderer::new(&device, &queue, format);
        if layers.needs_masks && !scene.masks_faces() {
            return None;
        }
        if let Some(environment) = &layers.environment {
            scene.set_environment(&device, &queue, Some(environment));
        }
        scene.sync_meshes(&device, &queue, scenes.iter().copied(), &[]);
        let splat_renderer = splats.map(|_| SplatRenderer::new(&device, format));
        let mut gpu_splats = splat_renderer.as_ref().zip(splats).map(|(r, cloud)| {
            let mut gpu = r.upload(&device, &queue, cloud).unwrap();
            let n = cloud.len();
            let state = vec![SplatState::default(); n];
            let layer_of = match layers.layer_of.len() {
                0 => vec![0; n],
                _ => layers.layer_of.clone(),
            };
            gpu.write_state(&queue, &state, &layer_of, &[0..n]);
            gpu
        });
        let own_layout;
        let occluder_layout = match &splat_renderer {
            Some(r) => r.occluder_layout(),
            None => {
                own_layout = occluder_layout(&device);
                &own_layout
            }
        };

        let proj = glam::camera::rh::proj::directx::perspective(fov, 1.0, 0.1, 100.0);
        let mut draws = Vec::new();
        for s in scenes {
            collect_draws(s, &layers.mesh, &mut draws);
        }
        let frame = SceneFrame {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [SIZE as f32; 2],
            draws,
            lighting,
            pick: None,
            highlights: layers.highlights.clone(),
            depth_range: layers.depth_range,
            geometry: layers.geometry.clone(),
        };
        let splat_frame = splat_frame(proj, layers, sh_degree, frame.is_active());
        // Contact shadows and sky occlusion take a few frames to work out.
        loop {
            let mut encoder = device.create_command_encoder(&Default::default());
            let splats = splat_renderer.as_ref().zip(gpu_splats.as_mut());
            let mut busy = scene.update_contact_shadows(
                &device,
                &queue,
                &mut encoder,
                &frame,
                splats,
                &splat_frame,
            );
            let splats = splat_renderer.as_ref().zip(gpu_splats.as_mut());
            busy |=
                scene.update_sky_light(&device, &queue, &mut encoder, &frame, splats, &splat_frame);
            queue.submit([encoder.finish()]);
            if !busy {
                break;
            }
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let splats = splat_renderer.as_ref().zip(gpu_splats.as_mut());
        scene.update_sun_shadows(&device, &queue, &mut encoder, &frame, splats, &splat_frame);
        scene.prepare(&device, &queue, &mut encoder, &frame, occluder_layout);
        if let (Some(r), Some(gpu)) = (&splat_renderer, &mut gpu_splats) {
            r.prepare(&device, &queue, &mut encoder, gpu, &splat_frame);
        }
        let splats = splat_renderer.as_ref().zip(gpu_splats.as_ref());
        let image = show(&device, &queue, encoder, &scene, splats);
        if let (Some(renderer), Some(splats)) = (&splat_renderer, &gpu_splats) {
            then(Drawn {
                device: &device,
                queue: &queue,
                renderer,
                splats,
                frame: &splat_frame,
            });
        }
        Some(image)
    }

    /// Draws what `scene` and `splats` prepared (with `encoder`) as the
    /// viewport does, onto a black FORMAT surface, and reads it back.
    fn show(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut encoder: wgpu::CommandEncoder,
        scene: &SceneRenderer,
        splats: Option<(&SplatRenderer, &GpuSplats)>,
    ) -> Vec<[u8; 4]> {
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut viewport = ViewportTarget::new(device, FORMAT);
        viewport.start(device, [SIZE; 2]);
        // Without splats, a renderer only for its occluder stand-in.
        let no_splats;
        let (renderer, splats) = match splats {
            Some((r, gpu)) => (r, Some(gpu)),
            None => {
                no_splats = SplatRenderer::new(device, ViewportTarget::FORMAT);
                (&no_splats, None)
            }
        };
        let draw = ViewportDraw {
            renderer,
            splats,
            scene,
            grid: None,
        };
        draw.paint(&mut encoder, &mut viewport);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            viewport.paint(&mut pass);
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    // 64 px × 4 bytes: rows are 256-byte aligned as required.
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([encoder.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.get_mapped_range(..).unwrap().to_vec();
        bytemuck::cast_slice(&bytes).to_vec()
    }

    fn pixel(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
        pixels[(y * SIZE + x) as usize]
    }

    fn luma(p: [u8; 4]) -> f32 {
        0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
    }

    #[test]
    fn meshes_hide_the_splats_behind_them() {
        // A red wall over the left half of the view, between the camera and
        // two gray splats: the left one is hidden, the right one isn't.
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            unlit: true,
            ..Default::default()
        };
        let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
        let mut splats = SplatCloud::with_capacity(2, 0);
        for x in [-1.0, 1.0] {
            splats.positions.push([x, 0.0, -10.0]);
            splats.scales.push([-1.5; 3]);
            splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
            splats.opacities.push(10.0);
            splats.sh_dc.push([0.0; 3]);
        }
        let Some(pixels) = render(&[&wall], Some(&splats), Lighting::default(), 1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // x = ±1 at depth 10 lands at 32 ± 1 / (10 tan 0.5) × 32 ≈ 26 / 38.
        let hidden = pixel(&pixels, 26, 32);
        let shown = pixel(&pixels, 38, 32);
        assert!(hidden[0] > 200 && hidden[1] < 40, "{hidden:?}");
        assert!(
            shown[0] > 90 && shown[0].abs_diff(shown[1]) < 8,
            "{shown:?}"
        );
        // The background keeps its solid color where nothing is.
        assert_eq!(pixel(&pixels, 50, 2)[..3], [20, 20, 20]);
    }

    #[test]
    fn see_through_meshes_go_between_the_splats_behind_and_in_front() {
        // Half-transparent red glass over the left half of the view, two
        // gray splats behind it (depth 10) and one in front of it (depth 3).
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 0.5],
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..Default::default()
        };
        let glass = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
        let mut splats = SplatCloud::with_capacity(3, 0);
        for p in [[-1.0, 0.0, -10.0], [1.0, 0.0, -10.0], [-0.82, 0.0, -3.0]] {
            splats.positions.push(p);
            splats.scales.push([-1.5; 3]);
            splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
            splats.opacities.push(10.0);
            splats.sh_dc.push([0.0; 3]);
        }
        let Some(pixels) = render(&[&glass], Some(&splats), Lighting::default(), 1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // Behind the glass: tinted by it, but still showing.
        let behind = pixel(&pixels, 26, 32);
        assert!(behind[0] > behind[1] + 60 && behind[1] > 25, "{behind:?}");
        // Beside it and in front of it (x = -0.82 at depth 3 lands at 16):
        // untinted.
        for (x, y) in [(38, 32), (16, 32)] {
            let shown = pixel(&pixels, x, y);
            assert!(
                shown[0] > 90 && shown[0].abs_diff(shown[1]) < 8,
                "{x}: {shown:?}"
            );
        }
        // Over the background, the glass blends as before.
        let over = pixel(&pixels, 10, 4);
        assert!(over[0] > 100 && over[1] < 30, "{over:?}");
    }

    #[test]
    fn plugin_geometry_is_hidden_by_meshes_and_hides_splats() {
        use gw_core::scene_geometry::{GeometryDraw, GeometryLine, GeometryMarker, GeometryMesh};
        // The red wall over the left half and the two splats behind it, as
        // above. A green square in front of the right splat, a blue line
        // behind the wall but in front of the square's row, and a
        // see-through white dot in front of the wall.
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            unlit: true,
            ..Default::default()
        };
        let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
        let mut splats = SplatCloud::with_capacity(2, 0);
        for x in [-1.0, 1.0] {
            splats.positions.push([x, 0.0, -10.0]);
            splats.scales.push([-1.5; 3]);
            splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
            splats.opacities.push(10.0);
            splats.sh_dc.push([0.0; 3]);
        }
        let square = GeometryMesh::new(
            vec![
                Vec3::new(0.2, -0.5, 0.0),
                Vec3::new(3.0, -0.5, 0.0),
                Vec3::new(3.0, 0.5, 0.0),
                Vec3::new(0.2, 0.5, 0.0),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let geometry = SceneGeometry {
            // y = -1 at depth 7 lands on row 32 + 1 / (7 tan 0.5) × 32 ≈ 40.
            lines: vec![GeometryLine {
                a: Vec3::new(-20.0, -1.0, -7.0),
                b: Vec3::new(20.0, -1.0, -7.0),
                width_px: 3.0,
                color: [40, 90, 255, 255],
            }],
            // (-1, 1) at depth 4: (17, 17).
            markers: vec![GeometryMarker {
                center: Vec3::new(-1.0, 1.0, -4.0),
                radius_px: 4.0,
                color: [255, 255, 255, 128],
            }],
            meshes: vec![GeometryDraw {
                mesh: square,
                model: Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0)),
                color: [0, 255, 0, 255],
            }],
        };
        let layers = TestLayers {
            geometry,
            ..Default::default()
        };
        let lighting = Lighting::default();
        let Some(pixels) = render_layers(&[&wall], Some(&splats), &layers, lighting, 1.0, 0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let wall = pixel(&pixels, 26, 32);
        assert!(wall[0] > 200 && wall[1] < 40, "{wall:?}");
        // The square hides the right splat, and isn't tone-mapped.
        let square = pixel(&pixels, 38, 32);
        assert!(square[1] > 240 && square[0] < 40, "{square:?}");
        // The wall hides the line; the line shows on the right.
        let hidden = pixel(&pixels, 10, 40);
        assert!(hidden[0] > 200 && hidden[2] < 40, "{hidden:?}");
        let line = pixel(&pixels, 55, 40);
        assert!(line[2] > 200 && line[0] < 100, "{line:?}");
        // Half of the dot's white over the wall.
        let dot = pixel(&pixels, 17, 17);
        assert!(dot[0] > 200 && (100..230).contains(&dot[1]), "{dot:?}");
    }

    #[test]
    fn meshes_outside_a_depth_range_are_grayed() {
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            unlit: true,
            ..Default::default()
        };
        // Left half at depth 3, right half at depth 6.
        let near = quad(-10.0, 0.0, -10.0, 10.0, -3.0, red.clone());
        let far = quad(0.0, 20.0, -20.0, 20.0, -6.0, red);
        let shot = |depth_range| {
            let layers = TestLayers {
                depth_range,
                ..Default::default()
            };
            render_layers(&[&near, &far], None, &layers, Lighting::default(), 1.0, 0)
        };
        let Some(plain) = shot(None) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let red = |p: [u8; 4]| p[0] > 200 && p[1] < 60 && p[2] < 60;
        assert!(red(pixel(&plain, 16, 32)) && red(pixel(&plain, 48, 32)));
        // Range 2–4: the far half warm gray.
        let ranged = shot(Some([2.0, 4.0])).unwrap();
        let (inside, beyond) = (pixel(&ranged, 16, 32), pixel(&ranged, 48, 32));
        assert!(red(inside), "in range: {inside:?}");
        assert!(
            beyond[1] > 60 && beyond[0] > beyond[2],
            "warm gray: {beyond:?}"
        );
        // Range 5–7: the near half cool gray.
        let ranged = shot(Some([5.0, 7.0])).unwrap();
        let (before, inside) = (pixel(&ranged, 16, 32), pixel(&ranged, 48, 32));
        assert!(red(inside), "in range: {inside:?}");
        assert!(
            before[1] > 60 && before[2] > before[0],
            "cool gray: {before:?}"
        );
    }

    #[test]
    fn masked_meshes_are_cut_where_their_alpha_is_below_the_cutoff() {
        let unlit = |base_color, alpha_mode| Material {
            base_color,
            alpha_mode,
            unlit: true,
            ..Default::default()
        };
        // Red in front of blue: the left half mostly see-through, the right
        // half mostly not, both masked at 0.5.
        let back = quad(
            -20.0,
            20.0,
            -20.0,
            20.0,
            -6.0,
            unlit([0.0, 0.0, 1.0, 1.0], AlphaMode::Opaque),
        );
        let cut = quad(
            -10.0,
            0.0,
            -10.0,
            10.0,
            -3.0,
            unlit([1.0, 0.0, 0.0, 0.2], AlphaMode::Mask(0.5)),
        );
        let kept = quad(
            0.0,
            10.0,
            -10.0,
            10.0,
            -3.0,
            unlit([1.0, 0.0, 0.0, 0.8], AlphaMode::Mask(0.5)),
        );
        let Some(shot) = render_layers(
            &[&back, &cut, &kept],
            None,
            &TestLayers::default(),
            Lighting::default(),
            1.0,
            0,
        ) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (left, right) = (pixel(&shot, 16, 32), pixel(&shot, 48, 32));
        assert!(left[2] > 200 && left[0] < 60, "cut: {left:?}");
        assert!(right[0] > 200 && right[2] < 60, "kept: {right:?}");
    }

    #[test]
    fn face_ids_show_the_nearest_face_and_tiny_ones_as_points() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // Filling the view; a smaller one nearer, in the middle; and one far
        // smaller than a pixel, at pixel (14.3, 14.3).
        let far = quad(-10.0, 10.0, -10.0, 10.0, -10.0, Material::default());
        let near = quad(-0.5, 0.5, -0.5, 0.5, -2.0, Material::default());
        let tiny = quad(-0.304, -0.3005, 0.3005, 0.304, -1.0, Material::default());
        let scenes = [&far, &near, &tiny];
        let mut scene = SceneRenderer::new(&device, &queue, FORMAT);
        scene.sync_meshes(&device, &queue, scenes.iter().copied(), &[]);
        let primitive = |s: &MeshScene| s.nodes[0].mesh.as_ref().unwrap().primitives[0].clone();
        let primitives = scenes.map(primitive);
        let proj = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let mut render = |hidden: Option<&[u32]>| {
            let draws: Vec<FaceIdDraw> = primitives
                .iter()
                .enumerate()
                .map(|(i, p)| FaceIdDraw {
                    primitive: p,
                    matrix: Mat4::IDENTITY,
                    first: 2 * i as u32,
                    hidden: hidden.filter(|_| i == 1),
                })
                .collect();
            scene
                .render_face_ids(&device, &queue, proj, [SIZE; 2], &draws)
                .unwrap()
        };
        let ids = render(None);
        let at = |ids: &[u32], x: u32, y: u32| ids[(y * SIZE + x) as usize];
        assert!(
            [2, 3].contains(&at(&ids, 32, 32)),
            "near: {}",
            at(&ids, 32, 32)
        );
        assert!([0, 1].contains(&at(&ids, 2, 2)));
        assert!(
            [4, 5].contains(&at(&ids, 14, 14)),
            "tiny: {}",
            at(&ids, 14, 14)
        );
        // Hidden faces are left out.
        let ids = render(Some(&[0b11]));
        assert!([0, 1].contains(&at(&ids, 32, 32)));
        assert!(!ids.contains(&2) && !ids.contains(&3));
    }

    #[test]
    fn highlights_by_index_list_and_by_bitset_match() {
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            unlit: true,
            ..Default::default()
        };
        let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
        let wall = MeshScene {
            nodes: vec![{
                let mut node = wall.nodes[0].clone();
                node.local = Mat4::from_translation(Vec3::X * 5.0);
                node
            }],
        };
        let primitive = wall.nodes[0].mesh.as_ref().unwrap().primitives[0].id;
        // Its first triangle: below the diagonal from bottom left to top right.
        let shot = |faces: HighlightFaces, needs_masks: bool, locked: bool| {
            let layers = TestLayers {
                highlights: vec![FaceHighlight {
                    draw: 0,
                    primitive,
                    locked,
                    faces,
                    key: Id::new(),
                }],
                needs_masks,
                ..Default::default()
            };
            render_layers(&[&wall], None, &layers, Lighting::default(), 1.0, 0)
        };
        let indices = |locked| shot(HighlightFaces::Indices(Arc::from([0, 1, 2])), false, locked);
        let bits = |locked| shot(HighlightFaces::Bits(Arc::from([0b01])), true, locked);
        let Some(by_index) = indices(false) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (marked, unmarked) = (pixel(&by_index, 50, 50), pixel(&by_index, 14, 14));
        assert!(
            marked[1] > 60 && marked[0] > 200,
            "amber over red: {marked:?}"
        );
        assert!(unmarked[0] > 200 && unmarked[1] < 50, "red: {unmarked:?}");
        let Some(by_bits) = bits(false) else {
            eprintln!("no primitive indices; skipping the bitset");
            return;
        };
        let differing =
            |a: &[[u8; 4]], b: &[[u8; 4]]| a.iter().zip(b).filter(|(a, b)| a != b).count();
        assert_eq!(differing(&by_index, &by_bits), 0);
        // Locked faces (`fs_locked_mask`, shaded from the varyings alone).
        let (by_index, by_bits) = (indices(true).unwrap(), bits(true).unwrap());
        assert_ne!(
            pixel(&by_index, 50, 50),
            marked,
            "locked faces aren't amber"
        );
        assert_eq!(differing(&by_index, &by_bits), 0);
    }

    #[test]
    fn the_sun_casts_shadows() {
        // A small square floats in front of a wall; the sun shines from the
        // right, so its shadow falls to the left.
        let white = || Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, white());
        let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
        let sun = Sun {
            direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
            color: Vec3::ONE,
            intensity: 3.0,
            shadows: true,
        };
        let lighting = |shadows| Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun { shadows, ..sun }),
            ..Default::default()
        };
        let Some(on) = render(&[&wall, &blocker], None, lighting(true), 1.5) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(&[&wall, &blocker], None, lighting(false), 1.5).unwrap();
        // The shadow's center, (-3, 0, -6), is at x ≈ 32 - 3 / (6 tan 0.75)
        // × 32 ≈ 15; its mirror image (3, 0, -6) at 49 is lit.
        let (shadow, lit) = (luma(pixel(&on, 15, 32)), luma(pixel(&on, 49, 32)));
        assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}");
        let unshadowed = luma(pixel(&off, 15, 32));
        assert!(
            (unshadowed - lit).abs() < lit * 0.15,
            "{unshadowed} vs {lit}"
        );
    }

    #[test]
    fn masked_meshes_cast_shadows_where_they_are_kept() {
        // `the_sun_casts_shadows` with the square masked at 0.5: cut out
        // (alpha 0.2), it casts no shadow; kept (alpha 0.8), it does.
        let material = |alpha| Material {
            base_color: [1.0, 1.0, 1.0, alpha],
            alpha_mode: AlphaMode::Mask(0.5),
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, material(1.0));
        let lighting = Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun {
                direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 3.0,
                shadows: true,
            }),
            ..Default::default()
        };
        let shot = |alpha| {
            let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, material(alpha));
            render(&[&wall, &blocker], None, lighting.clone(), 1.5)
        };
        let Some(cut) = shot(0.2) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let kept = shot(0.8).unwrap();
        // Pixel 15 is in the shadow, 49 its lit mirror image.
        let lit = luma(pixel(&cut, 49, 32));
        let (cut, kept) = (luma(pixel(&cut, 15, 32)), luma(pixel(&kept, 15, 32)));
        assert!((cut - lit).abs() < lit * 0.15, "cut: {cut} vs {lit}");
        assert!(kept < lit * 0.5, "kept: {kept} vs {lit}");
    }

    #[test]
    fn sun_shadow_edges_fade_over_a_few_texels() {
        // `the_sun_casts_shadows` with a wall so wide that the map's texels
        // are about 0.3 across, a pixel and a half here (two along the
        // wall, which the sun meets at 45°). The shadow's left edge, at
        // x = -4 (pixel 9), fades over several pixels (its right edge is
        // behind the square).
        let white = || Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-200.0, 200.0, -200.0, 200.0, -6.0, white());
        let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
        let lighting = Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun {
                direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 3.0,
                shadows: true,
            }),
            ..Default::default()
        };
        let Some(shot) = render(&[&wall, &blocker], None, lighting, 1.5) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let row: Vec<f32> = (0..19).map(|x| luma(pixel(&shot, x, 32))).collect();
        let (lit, shadow) = (row[0], row[row.len() - 1]);
        assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}: {row:?}");
        let (lo, hi) = (shadow + 0.1 * (lit - shadow), lit - 0.1 * (lit - shadow));
        let between = row.iter().filter(|&&l| l > lo && l < hi).count();
        assert!(between >= 4, "{between} pixels across the edge: {row:?}");
    }

    /// A rectangle in the plane y = `y`, facing up, spanning `x0..x1` × `z0..z1`.
    fn floor(x0: f32, x1: f32, z0: f32, z1: f32, y: f32) -> MeshScene {
        let material = Material {
            roughness: 1.0,
            ..Default::default()
        };
        let p = Primitive::new(
            vec![[x0, y, z1], [x1, y, z1], [x1, y, z0], [x0, y, z0]],
            None,
            vec![0, 1, 2, 0, 2, 3],
            Arc::new(material),
        );
        MeshScene::single(Mesh::new("floor", vec![p]))
    }

    /// Flat gray splats `spacing` apart filling a rectangle: `plane` picks the
    /// axis they're thin along (1 = y: a floor, 2 = z: a wall facing the
    /// camera) at `at` on it; the other two axes span `a` and `b`.
    fn splat_sheet(
        cloud: &mut SplatCloud,
        plane: usize,
        at: f32,
        a: [f32; 2],
        b: [f32; 2],
        spacing: f32,
    ) {
        let steps = |r: [f32; 2]| ((r[1] - r[0]) / spacing).round() as usize + 1;
        let (others, size) = match plane {
            1 => ([0, 2], [spacing, 0.01, spacing]),
            _ => ([0, 1], [spacing, spacing, 0.01]),
        };
        for i in 0..steps(a) {
            for j in 0..steps(b) {
                let mut p = [0.0; 3];
                p[plane] = at;
                p[others[0]] = a[0] + i as f32 * spacing;
                p[others[1]] = b[0] + j as f32 * spacing;
                cloud.positions.push(p);
                cloud.scales.push(size.map(f32::ln));
                cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
                cloud.opacities.push(5.0);
                // 0.5 + C0 × dc = 0.6.
                cloud.sh_dc.push([0.1 / 0.282_094_8; 3]);
            }
        }
    }

    fn contact_lighting(on: bool) -> Lighting {
        Lighting {
            contact_shadows: on.then(ContactShadows::default),
            ..Default::default()
        }
    }

    // In the contact shadow tests the camera looks down -Z with 1.2 rad FOV
    // and the ground is at y = -2: (x, -2, -7) is at pixel (32 + 4.7x, 45).

    #[test]
    fn contact_shadows_darken_splats_next_to_meshes() {
        // A mesh wall stands on splat ground; the ground just in front of it
        // loses part of its sky, the ground off to the side doesn't.
        let white = Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-1.0, 1.0, -2.0, 0.0, -8.0, white);
        let mut ground = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut ground, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        let Some(on) = render(&[&wall], Some(&ground), contact_lighting(true), 1.2) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(&[&wall], Some(&ground), contact_lighting(false), 1.2).unwrap();
        // About 15 % less light there: ~7 % in sRGB-encoded values.
        let (near, near_off) = (luma(pixel(&on, 32, 45)), luma(pixel(&off, 32, 45)));
        assert!(
            near < near_off * 0.96,
            "near the wall {near}, without {near_off}"
        );
        let (aside, aside_off) = (luma(pixel(&on, 12, 45)), luma(pixel(&off, 12, 45)));
        assert!(
            (aside - aside_off).abs() < 2.0,
            "aside {aside}, without {aside_off}"
        );
    }

    #[test]
    fn walls_under_eaves_keep_their_bounce_light() {
        // A splat wall under a splat eave, with a mesh porch roof below the
        // eave in front: the wall under the eave saw little sky, and the roof
        // blocks most of that, but its light from below (ground, bounce) is
        // left. It darkens some, not to black.
        let roof = floor(-6.0, 6.0, -7.5, -3.0, 0.9);
        // Front and back walls, and a roof over them that sticks out 1.5 at
        // the front.
        let mut house = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut house, 2, -9.0, [-8.0, 8.0], [-2.0, 1.0], 0.1);
        splat_sheet(&mut house, 2, -13.0, [-8.0, 8.0], [-2.0, 1.0], 0.1);
        splat_sheet(&mut house, 1, 1.0, [-8.0, 8.0], [-13.0, -7.5], 0.1);
        let Some(on) = render(&[&roof], Some(&house), contact_lighting(true), 1.2) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(&[&roof], Some(&house), contact_lighting(false), 1.2).unwrap();
        // (0, 0.5, -9), under the eave.
        let (under, under_off) = (luma(pixel(&on, 32, 29)), luma(pixel(&off, 32, 29)));
        assert!(
            under < under_off * 0.97 && under > under_off * 0.7,
            "under the eave {under}, without {under_off}"
        );
        // Lower down, (0, -0.5, -9), the wall saw more sky, which the roof
        // blocks: no darker under the eave than there.
        let lower = luma(pixel(&on, 32, 34));
        assert!(under >= lower, "under the eave {under}, lower {lower}");
    }

    /// Each splat's contact shadow darkening (0–255) once a run over
    /// `scenes` (seen as the contact shadow tests see them) is done.
    fn contact_shade(scenes: &[&MeshScene], cloud: &SplatCloud) -> Option<Vec<u8>> {
        let (device, queue) = device()?;
        let mut scene = SceneRenderer::new(&device, &queue, FORMAT);
        scene.sync_meshes(&device, &queue, scenes.iter().copied(), &[]);
        let renderer = SplatRenderer::new(&device, FORMAT);
        let mut gpu = renderer.upload(&device, &queue, cloud).unwrap();
        let n = cloud.len();
        gpu.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        let mut draws = Vec::new();
        for s in scenes {
            collect_draws(s, &LayerParams::default(), &mut draws);
        }
        let proj = glam::camera::rh::proj::directx::perspective(1.2, 1.0, 0.1, 100.0);
        let frame = SceneFrame {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [SIZE as f32; 2],
            draws,
            lighting: contact_lighting(true),
            pick: None,
            highlights: Vec::new(),
            depth_range: None,
            geometry: Default::default(),
        };
        let splat_frame = FrameParams {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [SIZE as f32; 2],
            max_sh_degree: 0,
            mip_filter: false,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers: vec![LayerParams::default()],
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: true,
            only_selected: false,
            rings: false,
            mesh_occlusion: true,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
        };
        loop {
            let mut encoder = device.create_command_encoder(&Default::default());
            let busy = scene.update_contact_shadows(
                &device,
                &queue,
                &mut encoder,
                &frame,
                Some((&renderer, &mut gpu)),
                &splat_frame,
            );
            queue.submit([encoder.finish()]);
            if !busy {
                break;
            }
        }
        let words =
            crate::radix_sort::tests::read_u32s(&device, &queue, &gpu.sky_shade, n.div_ceil(4));
        Some(
            (0..n)
                .map(|i| (words[i / 4] >> (8 * (i % 4))) as u8)
                .collect(),
        )
    }

    #[test]
    fn contact_shadows_even_out_over_neighbours() {
        // Ground splats in front of a mesh wall, every other one tilted 60°
        // (a capture's splats face every which way): the tilted ones weigh
        // the low directions the wall blocks more, but they and their flat
        // neighbours get the same darkening.
        let white = Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-1.0, 1.0, -2.0, 0.0, -8.0, white);
        let mut ground = SplatCloud::with_capacity(0, 0);
        // Denser than the maps' texels, as captures are.
        splat_sheet(&mut ground, 1, -2.0, [-1.0, 1.0], [-7.98, -6.5], 0.02);
        let half = 30f32.to_radians();
        for r in ground.rotations.iter_mut().skip(1).step_by(2) {
            *r = [half.cos(), half.sin(), 0.0, 0.0];
        }
        let Some(shade) = contact_shade(&[&wall], &ground) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // Within 1 in front of the wall.
        let (mut flat, mut tilted) = (Vec::new(), Vec::new());
        for (k, p) in ground.positions.iter().enumerate() {
            if p[0].abs() < 0.8 && p[2] > -7.95 && p[2] < -7.0 {
                let side = if k % 2 == 0 { &mut flat } else { &mut tilted };
                side.push(f32::from(shade[k]));
            }
        }
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        let (flat, tilted) = (mean(&flat), mean(&tilted));
        assert!(flat > 10.0, "flat {flat}");
        assert!(
            (tilted - flat).abs() < 0.1 * flat,
            "flat {flat}, tilted {tilted}"
        );
    }

    #[test]
    fn translucent_splats_cast_shadows_together() {
        // A wall of splats that are each only 30 % opaque, but overlap into
        // a nearly opaque surface (as captured walls often are): it shades the
        // floor about as much as a wall of opaque splats does.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let darkening = |opacity: f32| {
            let mut wall = SplatCloud::with_capacity(0, 0);
            splat_sheet(&mut wall, 2, -8.0, [-1.0, 1.0], [-2.0, 0.0], 0.05);
            // Stored before the sigmoid.
            wall.opacities.fill((opacity / (1.0 - opacity)).ln());
            let on = render(&[&floor], Some(&wall), contact_lighting(true), 1.2)?;
            let off = render(&[&floor], Some(&wall), contact_lighting(false), 1.2)?;
            Some(luma(pixel(&off, 32, 45)) - luma(pixel(&on, 32, 45)))
        };
        let Some(opaque) = darkening(0.99) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let translucent = darkening(0.3).unwrap();
        assert!(opaque > 5.0, "{opaque}");
        assert!(translucent > 0.7 * opaque, "{translucent} vs {opaque}");
    }

    /// The sun straight above (casting shadows), and splats relit by it with
    /// shadows over the test scenes.
    fn relit_under_sun(shadows: bool) -> (Lighting, TestLayers) {
        relit_with(Vec3::Y, shadows, false)
    }

    /// The sun towards `sun` (casting shadows if `shadows`), and splats relit
    /// by it over the test scenes, with sky occlusion if `sky_occlusion`.
    fn relit_with(sun: Vec3, shadows: bool, sky_occlusion: bool) -> (Lighting, TestLayers) {
        let lighting = Lighting {
            sun: Some(Sun {
                direction: sun.normalize(),
                color: Vec3::ONE,
                intensity: 3.0,
                shadows,
            }),
            ..Default::default()
        };
        let mut relight = crate::Relight::new(&lighting, crate::relight::overcast_sh(), 1.0);
        relight.region = Some((Vec3::new(0.0, -1.0, -8.0), 10.0));
        relight.sun_shadows = shadows;
        relight.sky_occlusion = sky_occlusion;
        let layers = TestLayers {
            relight: Some(relight),
            ..Default::default()
        };
        (lighting, layers)
    }

    /// A roof of splats floating over (0, -2, -7), out of the camera's way.
    fn splat_roof(cloud: &mut SplatCloud) {
        splat_sheet(cloud, 1, 0.0, [-1.5, 1.5], [-8.5, -5.5], 0.05);
    }

    #[test]
    fn relit_splats_shadow_splats_from_the_sun() {
        let mut cloud = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        splat_roof(&mut cloud);
        let render = |shadows| {
            let (lighting, layers) = relit_under_sun(shadows);
            render_layers(&[], Some(&cloud), &layers, lighting, 1.2, 0)
        };
        let Some(on) = render(true) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(false).unwrap();
        let (under, aside) = (luma(pixel(&on, 32, 45)), luma(pixel(&on, 12, 45)));
        // The sun is three times the sky's light: in shadow, about half as
        // bright in sRGB-encoded values.
        assert!(under < aside * 0.7, "under the roof {under}, aside {aside}");
        let (under_off, aside_off) = (luma(pixel(&off, 32, 45)), luma(pixel(&off, 12, 45)));
        assert!(
            (under_off - aside_off).abs() < 3.0,
            "without shadows: {under_off} vs {aside_off}"
        );
        assert!((aside - aside_off).abs() < 3.0, "{aside} vs {aside_off}");
    }

    /// The ground under a roof (splats with `rest` higher SH floats each),
    /// relit by a high sun with shadows and sky occlusion, baked, and shown
    /// unrelit: how far off it is from how it looked relit (the worst pixel
    /// and the mean, 0–255). `None` without a GPU.
    fn baked_scene_error(rest: usize) -> Option<(u8, f32)> {
        let mut cloud = SplatCloud::with_capacity(0, rest);
        splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        splat_sheet(&mut cloud, 1, -1.2, [-1.5, 1.5], [-8.5, -5.5], 0.05);
        cloud.sh_rest = vec![0.0; cloud.len() * rest];
        for (i, dc) in cloud.sh_dc.iter_mut().enumerate() {
            *dc = [0.3, (i as f32 * 0.37).sin() * 0.3, -0.2];
        }
        let (lighting, layers) = relit_with(Vec3::new(0.2, 1.0, 0.1), true, true);
        let mut baked = Vec::new();
        let relit =
            render_layers_then(&[], Some(&cloud), &layers, lighting.clone(), 1.2, 3, |d| {
                let job = d
                    .renderer
                    .start_light_bake(d.device, d.splats, d.frame, &[0]);
                baked = job.finish(d.device, d.queue);
            })?;
        let floats = crate::splat::LIGHT_BAKED_FLOATS;
        let per_channel = rest / 3;
        for (i, b) in baked.chunks(floats).enumerate() {
            assert_eq!(b[floats - 1], 1.0);
            cloud.sh_dc[i] = [b[0], b[1], b[2]];
            for c in 0..3 {
                for k in 1..=per_channel {
                    cloud.sh_rest[i * rest + c * per_channel + k - 1] = b[3 * k + c];
                }
            }
        }
        let unrelit = TestLayers::default();
        let shown = render_layers(&[], Some(&cloud), &unrelit, lighting, 1.2, 3).unwrap();
        let (under, aside) = (pixel(&relit, 32, 45), pixel(&relit, 12, 45));
        assert!(luma(under) < luma(aside) * 0.8, "{under:?} vs {aside:?}");
        let mut worst = 0;
        let mut total = 0u64;
        for (a, b) in relit.iter().zip(&shown) {
            let d = a[..3]
                .iter()
                .zip(&b[..3])
                .map(|(p, q)| p.abs_diff(*q))
                .max()
                .unwrap();
            total += u64::from(d);
            worst = worst.max(d);
        }
        let mean = total as f32 / relit.len() as f32;
        eprintln!("{rest} higher SH floats: worst {worst}, mean {mean}");
        Some((worst, mean))
    }

    #[test]
    fn baked_light_looks_as_relit_in_the_scene() {
        let Some((worst, mean)) = baked_scene_error(45) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert!(mean < 0.6 && worst <= 4, "worst {worst}, mean {mean}");
    }

    #[test]
    fn baked_light_fits_the_splats_sh_degree() {
        // Without higher SH, the base color alone holds the light of the side
        // that faces the open sky.
        let Some((worst, mean)) = baked_scene_error(0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert!(mean < 0.5 && worst <= 2, "worst {worst}, mean {mean}");
        // Degree 1 (9 floats): a linear function can't level off over the
        // outer side as well as SH 3 can.
        let (worst, mean) = baked_scene_error(9).unwrap();
        assert!(mean < 1.2 && worst <= 6, "worst {worst}, mean {mean}");
    }

    #[test]
    fn sky_occlusion_lets_the_sun_reach_what_saw_little_sky() {
        // Ground under the roof saw little of the overcast sky, so it was
        // captured dark; a low sun from the side still reaches it fully.
        // Knowing how little sky it saw, relighting gives it the sun's whole
        // light relative to that, instead of a share of it.
        let mut cloud = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        // A low roof (0.8 above the ground, still above the camera's view of
        // it): the ground under it sees about a third of the sky.
        splat_sheet(&mut cloud, 1, -1.2, [-1.5, 1.5], [-8.5, -5.5], 0.05);
        let sun = Vec3::new(1.0, 0.3, 0.0);
        let render = |sky_occlusion| {
            let (lighting, layers) = relit_with(sun, true, sky_occlusion);
            render_layers(&[], Some(&cloud), &layers, lighting, 1.2, 0)
        };
        let Some(on) = render(true) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(false).unwrap();
        let (under, under_off) = (luma(pixel(&on, 32, 45)), luma(pixel(&off, 32, 45)));
        assert!(
            under > under_off + 20.0,
            "under the roof {under}, without {under_off}"
        );
        let (aside, aside_off) = (luma(pixel(&on, 12, 45)), luma(pixel(&off, 12, 45)));
        assert!(
            (aside - aside_off).abs() < 6.0,
            "aside {aside}, without {aside_off}"
        );
    }

    #[test]
    fn relit_splats_match_meshes_into_the_highlights() {
        // A gray mesh quad (left) and a splat wall (right), both facing the
        // camera. Matched once in linear light with "Captured light", they
        // stay matched as the light gets brighter, highlights included:
        // relit splats are tone mapped as meshes are.
        let gray = Material {
            roughness: 1.0,
            base_color: [0.3, 0.3, 0.3, 1.0],
            ..Default::default()
        };
        let quad = quad(-2.0, -0.2, -1.0, 1.0, -6.0, gray);
        let mut cloud = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut cloud, 2, -6.0, [0.2, 2.0], [-1.0, 1.0], 0.05);
        let sky = environment::irradiance_sh(&default_sky());
        let render = |intensity, tone_mapping, captured_light| {
            let lighting = Lighting {
                environment_intensity: intensity,
                tone_mapping,
                ..Default::default()
            };
            let relight = crate::Relight::new(&lighting, &sky, captured_light);
            let layers = TestLayers {
                relight: Some(relight),
                ..Default::default()
            };
            let px = render_layers(&[&quad], Some(&cloud), &layers, lighting, 1.2, 0)?;
            Some((pixel(&px, 20, 32), pixel(&px, 44, 32)))
        };
        let decode = |c: u8| ((f32::from(c) / 255.0 + 0.055) / 1.055).powf(2.4);
        let Some((mesh, splat)) = render(1.0, ToneMapping::None, 1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // The splat is 99 % opaque over black.
        let captured_light = decode(splat[0]) / 0.99 / decode(mesh[0]);
        for intensity in [1.0, 4.0, 8.0] {
            let (mesh, splat) = render(intensity, ToneMapping::Neutral, captured_light).unwrap();
            assert!(
                (f32::from(mesh[0]) - f32::from(splat[0]) / 0.99).abs() < 4.0,
                "intensity {intensity}: mesh {mesh:?}, splat {splat:?}"
            );
        }
    }
    #[test]
    fn relit_splats_shadow_meshes_from_the_sun() {
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let mut roof = SplatCloud::with_capacity(0, 0);
        splat_roof(&mut roof);
        let render = |shadows| {
            let (lighting, layers) = relit_under_sun(shadows);
            render_layers(&[&floor], Some(&roof), &layers, lighting, 1.2, 0)
        };
        let Some(on) = render(true) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (under, aside) = (luma(pixel(&on, 32, 45)), luma(pixel(&on, 12, 45)));
        // The white floor is bright enough in the sun for tone mapping to
        // compress it, and the shadow with it.
        assert!(
            under < aside - 15.0,
            "under the roof {under}, aside {aside}"
        );
        // Without relighting or a splat shadow region, meshes keep their own
        // map, of meshes alone.
        let lighting = relit_under_sun(true).0;
        let plain = |lighting| {
            render_layers(
                &[&floor],
                Some(&roof),
                &TestLayers::default(),
                lighting,
                1.2,
                0,
            )
            .unwrap()
        };
        let meshes_only = plain(lighting.clone());
        let (under, aside) = (
            luma(pixel(&meshes_only, 32, 45)),
            luma(pixel(&meshes_only, 12, 45)),
        );
        assert!((under - aside).abs() < 3.0, "{under} vs {aside}");
        // With one, unrelit splats shade meshes too.
        let shaded = plain(Lighting {
            splat_shadow_region: Some((Vec3::new(0.0, -1.0, -8.0), 10.0)),
            ..lighting
        });
        let (under, aside) = (luma(pixel(&shaded, 32, 45)), luma(pixel(&shaded, 12, 45)));
        assert!(
            under < aside - 15.0,
            "unrelit: under the roof {under}, aside {aside}"
        );
    }
    #[test]
    fn contact_shadows_darken_meshes_next_to_splats() {
        // A splat wall stands on a mesh floor: the floor in front of it is
        // darker than off to the side, which isn't changed.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let mut wall = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut wall, 2, -8.0, [-1.0, 1.0], [-2.0, 0.0], 0.05);
        let Some(on) = render(&[&floor], Some(&wall), contact_lighting(true), 1.2) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(&[&floor], Some(&wall), contact_lighting(false), 1.2).unwrap();
        let (near, aside) = (luma(pixel(&on, 32, 45)), luma(pixel(&on, 12, 45)));
        assert!(near < aside * 0.93, "near the wall {near}, aside {aside}");
        let aside_off = luma(pixel(&off, 12, 45));
        assert!(
            (aside - aside_off).abs() < aside * 0.05,
            "{aside} vs {aside_off}"
        );
    }

    #[test]
    fn contact_shadows_leave_occlusion_by_splats_alone() {
        // Splat ground with a splat wall on it: the capture has their
        // occlusion already, so contact shadows don't add any. A mesh floor
        // under the ground (hidden by it, blocking nothing above) makes them run.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.5);
        let mut splats = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut splats, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        splat_sheet(&mut splats, 2, -8.0, [-1.0, 1.0], [-2.0, 0.0], 0.05);
        let Some(on) = render(&[&floor], Some(&splats), contact_lighting(true), 1.2) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = render(&[&floor], Some(&splats), contact_lighting(false), 1.2).unwrap();
        for x in [12, 32] {
            let (a, b) = (luma(pixel(&on, x, 45)), luma(pixel(&off, x, 45)));
            assert!((a - b).abs() < 2.0, "at {x}: {a} vs {b}");
        }
    }

    #[test]
    fn exposure_brightens_splats_in_linear_light() {
        // A big opaque gray splat (0.5 as stored) filling the view.
        let mut gray = SplatCloud::with_capacity(1, 0);
        gray.positions.push([0.0, 0.0, -5.0]);
        gray.scales.push([2.0f32.ln(), 2.0f32.ln(), 0.01f32.ln()]);
        gray.rotations.push([1.0, 0.0, 0.0, 0.0]);
        gray.opacities.push(10.0);
        gray.sh_dc.push([0.0; 3]);
        let shown_baked = |exposure, light_baked| {
            let layers = TestLayers {
                splat_exposure: Some(exposure),
                splats: vec![LayerParams {
                    light_baked,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let pixels = render_layers(&[], Some(&gray), &layers, Lighting::default(), 1.0, 0)?;
            Some(f32::from(pixel(&pixels, 32, 32)[0]) / 255.0)
        };
        let shown = |exposure| shown_baked(exposure, false);
        let Some(as_captured) = shown(1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert!((as_captured - 0.5).abs() < 0.01, "{as_captured}");
        // +1 EV: twice the light, 0.5 × 2^(1/2.2) as stored.
        let brighter = shown(2.0).unwrap();
        assert!((brighter - 0.684).abs() < 0.01, "{brighter}");
        // Clipped at white (splats are at most 99 % opaque, over black here).
        assert!(shown(16.0).unwrap() > 0.98);
        // A layer with the light baked in has its exposure in its colors.
        let baked = shown_baked(2.0, true).unwrap();
        assert!((baked - 0.5).abs() < 0.01, "{baked}");
    }

    /// A layer with these contact shadow settings.
    fn contact_layer(casts: bool, receives: bool, captured: bool) -> LayerParams {
        LayerParams {
            contact_shadows: gw_core::ContactShadowSettings {
                casts,
                receives,
                captured,
            },
            ..Default::default()
        }
    }

    #[test]
    fn contact_shadow_layer_settings() {
        // Luma in front of the wall, with contact shadows on and off.
        let near = |scenes: &[&MeshScene], splats: &SplatCloud, layers: &TestLayers| {
            let on = render_layers(scenes, Some(splats), layers, contact_lighting(true), 1.2, 0)?;
            let off = render_layers(
                scenes,
                Some(splats),
                layers,
                contact_lighting(false),
                1.2,
                0,
            )?;
            Some((luma(pixel(&on, 32, 45)), luma(pixel(&off, 32, 45))))
        };
        let mut ground = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut ground, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
        let ground_count = ground.len();

        // A splat wall added to the capture (not captured with it) shades
        // the captured ground like a mesh wall would. A mesh floor under the
        // ground makes contact shadows run.
        let below = floor(-6.0, 6.0, -14.0, -2.0, -2.5);
        let mut splats = ground.clone();
        splat_sheet(&mut splats, 2, -8.0, [-1.0, 1.0], [-2.0, 0.0], 0.05);
        let mut layers = TestLayers {
            splats: vec![LayerParams::default(), contact_layer(true, true, false)],
            layer_of: (0..splats.len())
                .map(|i| (i >= ground_count) as u16)
                .collect(),
            ..Default::default()
        };
        let Some((on, off)) = near(&[&below], &splats, &layers) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert!(on < off * 0.96, "added wall: {on} vs {off}");
        // Ground that doesn't receive stays as it is.
        layers.splats[0] = contact_layer(true, false, true);
        let (on, off) = near(&[&below], &splats, &layers).unwrap();
        assert!((on - off).abs() < 2.0, "not receiving: {on} vs {off}");
        // Nor does a wall that doesn't cast shade it.
        layers.splats = vec![LayerParams::default(), contact_layer(false, true, false)];
        let (on, off) = near(&[&below], &splats, &layers).unwrap();
        assert!((on - off).abs() < 2.0, "not casting: {on} vs {off}");

        // A mesh wall that doesn't cast leaves the ground alone too.
        let wall = quad(-1.0, 1.0, -2.0, 0.0, -8.0, Material::default());
        let layers = TestLayers {
            mesh: contact_layer(false, true, true),
            ..Default::default()
        };
        let (on, off) = near(&[&wall, &below], &ground, &layers).unwrap();
        assert!((on - off).abs() < 2.0, "mesh not casting: {on} vs {off}");

        // A mesh floor that doesn't receive keeps its light by a splat wall.
        let mesh_floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let mut wall = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut wall, 2, -8.0, [-1.0, 1.0], [-2.0, 0.0], 0.05);
        let layers = TestLayers {
            mesh: contact_layer(true, false, true),
            ..Default::default()
        };
        let (on, off) = near(&[&mesh_floor], &wall, &layers).unwrap();
        assert!((on - off).abs() < 2.0, "mesh not receiving: {on} vs {off}");
    }

    /// Times contact shadow frames on a big scene: a porch-sized box on a
    /// 1 km square of ground splats (`GAUSSWERK_TEST_SPLATS_N`, default 4M).
    /// `cargo test --release -p gw-render -- --ignored --nocapture contact_shadow_timing`
    #[test]
    #[ignore]
    fn contact_shadow_timing() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let n: usize = std::env::var("GAUSSWERK_TEST_SPLATS_N")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4_000_000);
        let side = (n as f32).sqrt() as usize;
        let spacing = 1000.0 / side as f32;
        let mut cloud = SplatCloud::with_capacity(side * side, 0);
        splat_sheet(
            &mut cloud,
            1,
            0.0,
            [-500.0, -500.0 + spacing * (side - 1) as f32],
            [-500.0, -500.0 + spacing * (side - 1) as f32],
            spacing,
        );
        let porch = floor(-3.0, 3.0, -2.0, 2.0, 3.0);
        let renderer = SplatRenderer::new(&device, FORMAT);
        let mut gpu = renderer.upload(&device, &queue, &cloud).unwrap();
        let count = cloud.len();
        gpu.write_state(
            &queue,
            &vec![SplatState::default(); count],
            &vec![0; count],
            &[0..count],
        );
        let mut scene = SceneRenderer::new(&device, &queue, FORMAT);
        scene.sync_meshes(&device, &queue, [&porch].into_iter(), &[]);
        let mut draws = Vec::new();
        collect_draws(&porch, &LayerParams::default(), &mut draws);
        let frame = SceneFrame {
            view: Mat4::IDENTITY,
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
            viewport_px: [SIZE as f32; 2],
            draws,
            lighting: contact_lighting(true),
            pick: None,
            highlights: Vec::new(),
            depth_range: None,
            geometry: Default::default(),
        };
        let splat_frame = FrameParams {
            view: frame.view,
            proj: frame.proj,
            viewport_px: frame.viewport_px,
            max_sh_degree: 0,
            mip_filter: false,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers: vec![LayerParams::default()],
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: true,
            only_selected: false,
            rings: false,
            mesh_occlusion: true,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
        };
        // Taking `scene` and `gpu` as arguments (not capturing them) leaves them
        // free to use between runs.
        let run = |scene: &mut SceneRenderer, gpu: &mut crate::GpuSplats| {
            let mut times = Vec::new();
            loop {
                let start = std::time::Instant::now();
                let mut encoder = device.create_command_encoder(&Default::default());
                let busy = scene.update_contact_shadows(
                    &device,
                    &queue,
                    &mut encoder,
                    &frame,
                    Some((&renderer, &mut *gpu)),
                    &splat_frame,
                );
                queue.submit([encoder.finish()]);
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                times.push(start.elapsed().as_secs_f64() * 1e3);
                if !busy {
                    break times;
                }
            }
        };
        // The first run also compiles and allocates.
        run(&mut scene, &mut gpu);
        // What a frame costs anyway (high if other programs use the GPU).
        let mut empty: Vec<f64> = (0..9)
            .map(|_| {
                let start = std::time::Instant::now();
                let encoder = device.create_command_encoder(&Default::default());
                queue.submit([encoder.finish()]);
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        empty.sort_by(f64::total_cmp);
        eprintln!("an empty submission: median {:.1} ms", empty[4]);
        // An edit of the splats starts over (selecting them doesn't).
        gpu.write_splats(&queue, &cloud, &[0..count]);
        let times = run(&mut scene, &mut gpu);
        let total: f64 = times.iter().sum();
        eprintln!(
            "{count} splats: {} frames, first {:.1} ms, then {:.1}–{:.1} ms, {total:.0} ms in all",
            times.len(),
            times[0],
            times[1..].iter().copied().fold(f64::INFINITY, f64::min),
            times[1..].iter().copied().fold(0.0, f64::max),
        );
    }

    #[test]
    fn textures_color_the_mesh() {
        use gw_core::mesh::{Filter, Sampler, Texture, TextureRef};
        // A 2×2 checker of red and blue, sampled without filtering, on a
        // quad that fills the view; every other texture slot is used too.
        let texel = |c: [u8; 4]| c;
        let (red, blue) = (texel([255, 0, 0, 255]), texel([0, 0, 255, 255]));
        let checker = [red, blue, blue, red].concat();
        let texture = |pixels: Vec<u8>| {
            let mut t = TextureRef::new(Arc::new(Texture::new("t", 2, 2, pixels)));
            t.sampler = Sampler {
                mag: Filter::Nearest,
                min: Filter::Nearest,
                mip: Filter::Nearest,
                ..Default::default()
            };
            t
        };
        let flat = |c: [u8; 4]| texture(c.repeat(4));
        let material = Material {
            base_color_texture: Some(texture(checker)),
            metallic_roughness_texture: Some(flat([0, 255, 0, 255])),
            normal_texture: Some(flat([128, 128, 255, 255])),
            occlusion_texture: Some(flat([255; 4])),
            emissive_texture: Some(flat([0; 4])),
            unlit: true,
            ..Default::default()
        };
        let p = {
            let mut p = Primitive::new(
                vec![
                    [-1.0, -1.0, -1.0],
                    [1.0, -1.0, -1.0],
                    [1.0, 1.0, -1.0],
                    [-1.0, 1.0, -1.0],
                ],
                None,
                vec![0, 1, 2, 0, 2, 3],
                Arc::new(material),
            );
            // Texture v runs down the image.
            p.uvs[0] = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
            p
        };
        let quad = MeshScene::single(Mesh::new("checker", vec![p]));
        let Some(pixels) = render(&[&quad], None, Lighting::default(), 1.6) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (top_left, top_right) = (pixel(&pixels, 16, 16), pixel(&pixels, 48, 16));
        assert!(top_left[0] > 200 && top_left[2] < 40, "{top_left:?}");
        assert!(top_right[2] > 200 && top_right[0] < 40, "{top_right:?}");
        assert_eq!(pixel(&pixels, 16, 48)[..3], top_right[..3]);
    }

    /// Peak signal-to-noise ratio of RGB over the pixels at least `margin`
    /// from the edge, in dB.
    fn psnr(a: &[[u8; 4]], b: &[[u8; 4]], margin: u32) -> f64 {
        let (mut sum, mut n) = (0.0f64, 0usize);
        for y in margin..SIZE - margin {
            for x in margin..SIZE - margin {
                let (p, q) = (pixel(a, x, y), pixel(b, x, y));
                for c in 0..3 {
                    sum += (f64::from(p[c]) - f64::from(q[c])).powi(2);
                    n += 1;
                }
            }
        }
        10.0 * (255.0f64.powi(2) / (sum / n as f64).max(1e-9)).log10()
    }

    /// Bakes `scene` with the default settings; it and `others` cast shadows.
    fn bake(
        scene: &MeshScene,
        others: &[&MeshScene],
        lighting: &Lighting,
        spacing: f32,
    ) -> Option<SplatCloud> {
        bake_with(
            scene,
            others,
            lighting,
            spacing,
            &BakeSettings::default(),
            None,
            None,
        )
    }

    /// [`bake`] with `settings`, lit by `environment` instead of the default
    /// sky, among `splats` (in one layer, casting contact shadows) if given.
    fn bake_with(
        scene: &MeshScene,
        others: &[&MeshScene],
        lighting: &Lighting,
        spacing: f32,
        settings: &BakeSettings,
        environment: Option<&HdrImage>,
        splats: Option<&SplatCloud>,
    ) -> Option<SplatCloud> {
        let (device, queue) = device()?;
        let mut renderer = SceneRenderer::new(&device, &queue, FORMAT);
        if environment.is_some() {
            renderer.set_environment(&device, &queue, environment);
        }
        let all: Vec<&MeshScene> = std::iter::once(scene)
            .chain(others.iter().copied())
            .collect();
        renderer.sync_meshes(&device, &queue, all.iter().copied(), &[]);
        let mut draws = Vec::new();
        let layer = LayerParams::default();
        for s in &all {
            collect_draws(s, &layer, &mut draws);
        }
        let placement = gw_core::bake::place(scene, layer.model, spacing);
        let splat_renderer = SplatRenderer::new(&device, FORMAT);
        let mut gpu_splats = splats.map(|cloud| {
            let mut gpu = splat_renderer.upload(&device, &queue, cloud).unwrap();
            let n = cloud.len();
            gpu.write_state(
                &queue,
                &vec![SplatState::default(); n],
                &vec![0; n],
                &[0..n],
            );
            gpu
        });
        let frame = splat_frame(Mat4::IDENTITY, &TestLayers::default(), 0, false);
        let cloud = renderer.bake(
            &device,
            &queue,
            BakeInput {
                placement,
                layer: &layer,
                shadow_casters: &draws,
                lighting,
                settings,
                views: &[],
                drawn: &[],
                splats: gpu_splats.as_mut().map(|splats| BakeSplats {
                    renderer: &splat_renderer,
                    splats,
                    frame: &frame,
                }),
            },
        );
        Some(cloud.expect("bake").cloud)
    }

    /// A wall filling the test camera's view (z = -5), with a smooth colored
    /// texture.
    fn noise_wall(metallic: f32, roughness: f32) -> MeshScene {
        use gw_core::mesh::{Texture, TextureRef};
        let mut rng = 0x1234_5678u32;
        let mut pixels = Vec::new();
        for _ in 0..16 {
            for _ in 0..3 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                pixels.push((rng >> 24) as u8);
            }
            pixels.push(255);
        }
        let material = Material {
            base_color_texture: Some(TextureRef::new(Arc::new(Texture::new(
                "noise", 4, 4, pixels,
            )))),
            metallic,
            roughness,
            ..Default::default()
        };
        let mut wall = quad(-6.0, 6.0, -6.0, 6.0, -5.0, material);
        {
            let mesh = Arc::get_mut(wall.nodes[0].mesh.as_mut().unwrap()).unwrap();
            mesh.primitives[0].uvs[0] = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        }
        wall
    }

    /// PSNR of baked splats against the mesh they were baked from, rendered
    /// from the same camera, with SH up to degree 3 and DC only. The mesh is
    /// a wall filling the view with a smooth colored texture.
    fn bake_psnr(metallic: f32, roughness: f32, lighting: Lighting) -> Option<(f64, f64)> {
        let wall = noise_wall(metallic, roughness);
        let mesh = render(&[&wall], None, lighting.clone(), 1.0)?;
        // About 3 splats per pixel across.
        let cloud = bake(&wall, &[], &lighting, 0.03)?;
        assert!(cloud.len() > 150_000, "{}", cloud.len());
        let splats = render_sh(&[], Some(&cloud), lighting.clone(), 1.0, 3)?;
        let dc_only = render_sh(&[], Some(&cloud), lighting, 1.0, 0)?;
        Some((psnr(&mesh, &splats, 2), psnr(&mesh, &dc_only, 2)))
    }

    #[test]
    fn baked_diffuse_splats_match_the_mesh() {
        // Sky light only on a fully rough dielectric: what's left is
        // placement, coverage, texture filtering and color encoding.
        let Some((full, dc)) = bake_psnr(0.0, 1.0, Lighting::default()) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        eprintln!("PSNR: SH 3 {full:.1} dB, DC only {dc:.1} dB");
        assert!(full > 38.0, "{full}");
    }

    /// Bakes `scene` lit by `lighting`, and reads back its views from
    /// `cameras`.
    fn bake_views(
        scene: &MeshScene,
        lighting: &Lighting,
        spacing: f32,
        cameras: &[gw_core::views::ViewCamera],
    ) -> Option<Vec<crate::train::MeshView>> {
        let (device, queue) = device()?;
        let mut renderer = SceneRenderer::new(&device, &queue, FORMAT);
        renderer.sync_meshes(&device, &queue, std::iter::once(scene), &[]);
        let layer = LayerParams::default();
        let mut draws = Vec::new();
        collect_draws(scene, &layer, &mut draws);
        let placement = gw_core::bake::place(scene, layer.model, spacing);
        let baked = renderer.bake(
            &device,
            &queue,
            BakeInput {
                placement,
                layer: &layer,
                shadow_casters: &draws,
                lighting,
                settings: &BakeSettings::default(),
                views: cameras,
                drawn: &draws,
                splats: None,
            },
        );
        let mut views = baked.expect("bake").views.expect("views");
        let read = (0..cameras.len())
            .map(|i| views.read(&device, &queue, &renderer, i).expect("read"))
            .collect();
        Some(read)
    }

    /// The camera of [`render`], `fov` radians high.
    fn test_camera(fov: f32) -> gw_core::views::ViewCamera {
        gw_core::views::ViewCamera {
            view: Mat4::IDENTITY,
            proj: glam::camera::rh::proj::directx::perspective(fov, 1.0, 0.1, 100.0),
            width: SIZE,
            height: SIZE,
        }
    }

    #[test]
    fn bake_views_show_the_mesh_as_the_viewport_does() {
        let wall = noise_wall(0.0, 1.0);
        let lighting = Lighting::default();
        let Some(mesh) = render(&[&wall], None, lighting.clone(), 1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let views = bake_views(&wall, &lighting, 0.1, &[test_camera(1.0)]).unwrap();
        assert_eq!(views.len(), 1);
        let view = &views[0];
        assert_eq!(view.pixels.len(), (SIZE * SIZE) as usize);
        assert!(view.pixels.iter().all(|p| p[3] == 255));
        let db = psnr(&mesh, &view.pixels, 2);
        eprintln!("bake view against the mesh pass: {db:.1} dB");
        assert!(db > 35.0, "{db}");
    }

    #[test]
    fn bake_views_cover_only_the_mesh() {
        // A square in the middle third of the view, seen from behind too.
        let white = Material::default();
        let square = quad(-1.0, 1.0, -1.0, 1.0, -5.0, white);
        let lighting = Lighting::default();
        let behind = gw_core::views::ViewCamera {
            view: glam::camera::rh::view::look_to_mat4(
                Vec3::new(0.0, 0.0, -10.0),
                Vec3::Z,
                Vec3::Y,
            ),
            ..test_camera(0.6)
        };
        let Some(views) = bake_views(&square, &lighting, 0.1, &[test_camera(0.6), behind]) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        for view in &views {
            let at = |x: u32, y: u32| view.pixels[(y * SIZE + x) as usize];
            assert_eq!(at(2, 2), [0; 4]);
            assert_eq!(at(32, 32)[3], 255);
            assert!(at(32, 32)[0] > 100, "{:?}", at(32, 32));
            // The square is 5 ahead, from either side; past it, nothing.
            let depth = |x: u32, y: u32| view.depth[(y * SIZE + x) as usize];
            assert!((depth(32, 32) - 5.0).abs() < 1e-3, "{}", depth(32, 32));
            assert_eq!(depth(2, 2), f32::INFINITY);
            // Antialiased: some pixels along the edge are partly covered.
            let partial = view
                .pixels
                .iter()
                .filter(|p| p[3] > 0 && p[3] < 255)
                .count();
            assert!(partial > 8, "{partial}");
        }
        // From behind, the front's mirror image: as bright.
        let (front, back) = (views[0].pixels[32 * 65], views[1].pixels[32 * 65]);
        assert!(front[0].abs_diff(back[0]) < 8, "{front:?} {back:?}");
    }

    #[test]
    fn baked_splats_keep_view_dependent_highlights() {
        // A sun highlight on a fairly rough metal-ish surface, which SH 3
        // holds well: much below roughness 0.6 it falls well short, and by
        // 0.8 it comes close to a diffuse surface's match. The fit weighs
        // the views that see the splats face on most, as these do.
        let lighting = Lighting {
            sun: Some(Sun {
                direction: Vec3::new(0.4, 0.5, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 2.0,
                shadows: false,
            }),
            ..Default::default()
        };
        let Some((full, dc)) = bake_psnr(0.3, 0.6, lighting) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        eprintln!("PSNR: SH 3 {full:.1} dB, DC only {dc:.1} dB");
        assert!(full > 35.5, "{full}");
        // The highlight moves with the view, and the fit follows it.
        assert!(full > dc + 4.0, "{full} vs {dc}");
    }

    #[test]
    fn baked_open_double_sided_surfaces_show_their_lit_back() {
        // A sheet facing away from the camera, lit by a sun behind the
        // camera: the mesh pass lights the back the camera sees, which the
        // bake shades apart, open and double-sided as the sheet is. Mirrored
        // from its front, which the sun doesn't reach, it would be dark.
        let sheet = |double_sided| {
            let material = Material {
                roughness: 1.0,
                double_sided,
                ..Default::default()
            };
            let p = Primitive::new(
                vec![
                    [-6.0, -6.0, -5.0],
                    [-6.0, 6.0, -5.0],
                    [6.0, 6.0, -5.0],
                    [6.0, -6.0, -5.0],
                ],
                Some(vec![[0.0, 0.0, -1.0]; 4]),
                vec![0, 1, 2, 0, 2, 3],
                Arc::new(material),
            );
            MeshScene::single(Mesh::new("sheet", vec![p]))
        };
        let lighting = Lighting {
            environment_intensity: 0.2,
            sun: Some(Sun {
                direction: Vec3::new(0.3, 0.4, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 2.0,
                shadows: true,
            }),
            ..Default::default()
        };
        let sheet = sheet(true);
        let Some(mesh) = render(&[&sheet], None, lighting.clone(), 1.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let cloud = bake(&sheet, &[], &lighting, 0.03).unwrap();
        let splats = render_sh(&[], Some(&cloud), lighting.clone(), 1.0, 3).unwrap();
        let (shown, baked) = (luma(pixel(&mesh, 32, 32)), luma(pixel(&splats, 32, 32)));
        let psnr = psnr(&mesh, &splats, 2);
        eprintln!("the back: mesh {shown}, baked {baked}, PSNR {psnr:.1} dB");
        assert!(shown > 100.0, "the mesh's back is lit: {shown}");
        // SH 3 can't turn from the front's shade to the back's light at
        // once, and falls a little short of both.
        assert!((baked - shown).abs() < 0.1 * shown, "{baked} vs {shown}");
        assert!(psnr > 28.0, "{psnr}");
    }

    #[test]
    fn baked_splats_are_shadowed_by_other_meshes() {
        // As in `the_sun_casts_shadows`, but only the wall is baked: the
        // square in front of it only casts its shadow.
        let white = || Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, white());
        let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
        let lighting = Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun {
                direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 3.0,
                shadows: true,
            }),
            ..Default::default()
        };
        let Some(cloud) = bake(&wall, &[&blocker], &lighting, 0.1) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let pixels = render_sh(&[], Some(&cloud), lighting.clone(), 1.5, 3).unwrap();
        let (shadow, lit) = (luma(pixel(&pixels, 15, 32)), luma(pixel(&pixels, 49, 32)));
        assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}");
        // Without the blocker, the same spot is lit.
        let open = bake(&wall, &[], &lighting, 0.1).unwrap();
        let pixels = render_sh(&[], Some(&open), lighting, 1.5, 3).unwrap();
        let unshadowed = luma(pixel(&pixels, 15, 32));
        assert!(
            (unshadowed - lit).abs() < lit * 0.15,
            "{unshadowed} vs {lit}"
        );
    }

    #[test]
    fn baked_splats_are_shadowed_by_scene_splats() {
        // `baked_splats_are_shadowed_by_other_meshes` with a blocker of
        // splats, far enough sunwards that only the splats' region reaches
        // it: the sun's maps of the wall alone end 2 radii out.
        let white = || Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-4.0, 4.0, -4.0, 4.0, -26.0, white());
        let mut blocker = SplatCloud::with_capacity(0, 0);
        splat_sheet(&mut blocker, 2, -3.0, [-1.0, 1.0], [-1.0, 1.0], 0.05);
        let lighting = Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun {
                direction: Vec3::Z,
                color: Vec3::ONE,
                intensity: 3.0,
                shadows: true,
            }),
            splat_shadow_region: Some((Vec3::new(0.0, 0.0, -14.0), 12.0)),
            ..Default::default()
        };
        let settings = BakeSettings {
            sky_occlusion: false,
            ..Default::default()
        };
        let bake = |splats| bake_with(&wall, &[], &lighting, 0.05, &settings, None, splats);
        let Some(shaded) = bake(Some(&blocker)) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let open = bake(None).unwrap();
        // The baked display color (green) of the splat nearest `p`.
        let color = |cloud: &SplatCloud, p: Vec3| {
            let i = (0..cloud.len())
                .min_by(|&a, &b| {
                    let d = |i: usize| Vec3::from(cloud.positions[i]).distance(p);
                    d(a).total_cmp(&d(b))
                })
                .unwrap();
            0.5 + 0.282_094_8 * cloud.sh_dc[i][1]
        };
        let (under, aside) = (Vec3::new(0.0, 0.0, -26.0), Vec3::new(3.0, 0.0, -26.0));
        let (shadow, lit) = (color(&shaded, under), color(&shaded, aside));
        assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}");
        assert!((color(&open, under) - lit).abs() < lit * 0.05);
        // Without a region the maps don't reach the blocker.
        let unreached = Lighting {
            splat_shadow_region: None,
            ..lighting.clone()
        };
        let cloud = bake_with(
            &wall,
            &[],
            &unreached,
            0.05,
            &settings,
            None,
            Some(&blocker),
        );
        assert!((color(&cloud.unwrap(), under) - lit).abs() < lit * 0.05);
    }

    #[test]
    fn baked_splats_lose_the_sky_where_scene_splats_block_it() {
        // A mesh floor under the contact shadow tests' roof of splats loses
        // the sky about as it does under a mesh roof the same size, under an
        // even white sky; off to the side, it loses next to none.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let mut roof = SplatCloud::with_capacity(0, 0);
        splat_roof(&mut roof);
        let mesh_roof = self::floor(-1.5, 1.5, -8.5, -5.5, 0.0);
        let white = split_sky(0.5, 0.5);
        let lighting = Lighting::default();
        let settings = BakeSettings::default();
        let bake = |meshes: &[&MeshScene], splats| {
            bake_with(
                &floor,
                meshes,
                &lighting,
                0.1,
                &settings,
                Some(&white),
                splats,
            )
        };
        let Some(splat_roofed) = bake(&[], Some(&roof)) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mesh_roofed = bake(&[&mesh_roof], None).unwrap();
        let open = bake(&[], None).unwrap();
        let color = |cloud: &SplatCloud, p: Vec3| {
            let i = (0..cloud.len())
                .min_by(|&a, &b| {
                    let d = |i: usize| Vec3::from(cloud.positions[i]).distance(p);
                    d(a).total_cmp(&d(b))
                })
                .unwrap();
            srgb_to_linear(0.5 + 0.282_094_8 * cloud.sh_dc[i][1])
        };
        for x in [0.0, 1.0, 2.0, 3.0] {
            let p = Vec3::new(x, -2.0, -7.0);
            let (splats, mesh) = (
                color(&splat_roofed, p) / color(&open, p),
                color(&mesh_roofed, p) / color(&open, p),
            );
            eprintln!("x {x}: under splats {splats:.3}, under a mesh {mesh:.3}");
            // The splats' soft edges reach a little past the mesh's.
            assert!(splats <= mesh && splats > mesh - 0.06, "at x {x}");
        }
        let aside = Vec3::new(-5.0, -2.0, -12.0);
        let aside = color(&splat_roofed, aside) / color(&open, aside);
        assert!(aside > 0.98, "{aside}");
    }

    /// The contact shadow tests' wall, as a mesh standing on the ground.
    fn small_wall() -> MeshScene {
        let white = Material {
            roughness: 1.0,
            ..Default::default()
        };
        quad(-1.0, 1.0, -2.0, 0.0, -8.0, white)
    }

    /// The share of the cosine-weighted sky light that `small_wall` leaves
    /// to a point on the floor (y = -2) facing up, ray cast on the CPU.
    fn small_wall_visibility(p: Vec3) -> f32 {
        let n = 4096;
        let (mut total, mut blocked) = (0.0, 0.0);
        for k in 0..n {
            let d = occlusion::hemisphere_direction(k, n, Vec3::Y);
            total += d.y;
            if d.z < 0.0 {
                let hit = p + d * ((-8.0 - p.z) / d.z);
                if hit.x.abs() <= 1.0 && hit.y <= 0.0 {
                    blocked += d.y;
                }
            }
        }
        1.0 - blocked / total
    }

    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    #[test]
    fn baked_splats_lose_the_sky_where_meshes_block_it() {
        // The floor of `contact_shadows_darken_meshes_next_to_splats`, baked
        // next to a mesh wall: in front of the wall it loses the sky the wall
        // blocks, and off to the side nothing. Under an even white sky the
        // bent normal changes nothing, so what's left is the share lost.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let wall = small_wall();
        let lighting = Lighting::default();
        let white = split_sky(0.5, 0.5);
        let bake = |sky_occlusion| {
            let settings = BakeSettings {
                sky_occlusion,
                ..Default::default()
            };
            bake_with(
                &floor,
                &[&wall],
                &lighting,
                0.05,
                &settings,
                Some(&white),
                None,
            )
        };
        let Some(on) = bake(true) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let off = bake(false).unwrap();
        // The baked display color (green) of the splat nearest `p`, in linear
        // light: the floor's light is well below where tone mapping bends.
        let color = |cloud: &SplatCloud, p: Vec3| {
            let i = (0..cloud.len())
                .min_by(|&a, &b| {
                    let d = |i: usize| Vec3::from(cloud.positions[i]).distance(p);
                    d(a).total_cmp(&d(b))
                })
                .unwrap();
            srgb_to_linear(0.5 + 0.282_094_8 * cloud.sh_dc[i][1])
        };
        for z in [-7.8, -7.5, -7.0, -6.0, -4.0] {
            let p = Vec3::new(0.0, -2.0, z);
            let ratio = color(&on, p) / color(&off, p);
            let expected = small_wall_visibility(p);
            eprintln!("z {z}: baked {ratio:.3}, ray cast {expected:.3}");
            // Within what the nearest splat being up to 0.035 off `p` makes
            // of the steep change by the wall.
            assert!(
                (ratio - expected).abs() < 0.04,
                "at z {z}: {ratio} vs {expected}"
            );
        }
        let aside = Vec3::new(-5.0, -2.0, -7.0);
        assert!((color(&on, aside) / color(&off, aside) - 1.0).abs() < 0.01);

        // The viewport's contact shadows on the mesh floor agree. Pixel row
        // 45's center sees the floor at z = -2 / (13.5 / 32 · tan 0.6).
        let layers = TestLayers {
            environment: Some(white.clone()),
            ..Default::default()
        };
        let shown = render_layers(
            &[&floor, &wall],
            None,
            &layers,
            contact_lighting(true),
            1.2,
            0,
        )
        .unwrap();
        let linear = |x| srgb_to_linear(luma(pixel(&shown, x, 45)) / 255.0);
        let ratio = linear(32) / linear(12);
        let z = -2.0 / (13.5 / 32.0 * 0.6f32.tan());
        let expected = small_wall_visibility(Vec3::new(0.0, -2.0, z));
        eprintln!("viewport at z {z}: {ratio:.3}, ray cast {expected:.3}");
        assert!((ratio - expected).abs() < 0.03, "{ratio} vs {expected}");
    }

    #[test]
    fn a_big_sun_softens_baked_shadow_edges() {
        // `baked_splats_are_shadowed_by_other_meshes` with a point sun and
        // one 10° across: the blocker's shadow edge (x = -2 on the wall, at
        // pixel 20) goes from shadow to light within a pixel or two, or over
        // several (the penumbra is ~1 wide there: ~6 pixels).
        let white = || Material {
            roughness: 1.0,
            ..Default::default()
        };
        let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, white());
        let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
        let lighting = Lighting {
            environment_intensity: 0.1,
            sun: Some(Sun {
                direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
                color: Vec3::ONE,
                intensity: 3.0,
                shadows: true,
            }),
            ..Default::default()
        };
        // Pixels across the edge that are neither shadow nor light.
        let between = |size: f32| -> Option<usize> {
            let settings = BakeSettings {
                sun_size: size,
                ..Default::default()
            };
            let cloud = bake_with(&wall, &[&blocker], &lighting, 0.05, &settings, None, None)?;
            let pixels = render_sh(&[], Some(&cloud), lighting.clone(), 1.5, 3).unwrap();
            let (shadow, lit) = (luma(pixel(&pixels, 15, 32)), luma(pixel(&pixels, 28, 32)));
            assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}");
            let (lo, hi) = (shadow + 0.15 * (lit - shadow), lit - 0.15 * (lit - shadow));
            let row: Vec<f32> = (15..=28).map(|x| luma(pixel(&pixels, x, 32))).collect();
            eprintln!("sun {size}°: {row:.0?}");
            Some(row.iter().filter(|&&l| l > lo && l < hi).count())
        };
        let Some(hard) = between(0.0) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let soft = between(10.0).unwrap();
        assert!(hard <= 2, "{hard}");
        assert!(soft >= 4, "{soft}");
    }

    /// An environment of `bright` towards +X and `dim` towards -X.
    fn split_sky(bright: f32, dim: f32) -> Arc<HdrImage> {
        let (w, h) = (64, 32);
        let pixels = (0..h)
            .flat_map(|_| (0..w).map(move |x| [if x >= w / 2 { bright } else { dim }; 3]))
            .collect();
        Arc::new(HdrImage::new("split", w, h, pixels))
    }

    #[test]
    fn contact_shadows_light_meshes_from_the_open_sky() {
        // A tall mesh wall along the floor's +X side blocks the sky there.
        // Under a sky bright towards +X the floor next to it loses more than
        // under the same sky turned around: the light it still gets comes
        // from the open side (bent normals), not evenly from everywhere.
        let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let white = Material {
            roughness: 1.0,
            double_sided: true,
            ..Default::default()
        };
        let p = Primitive::new(
            vec![
                [1.0, -2.0, -2.0],
                [1.0, -2.0, -14.0],
                [1.0, 4.0, -14.0],
                [1.0, 4.0, -2.0],
            ],
            None,
            vec![0, 1, 2, 0, 2, 3],
            Arc::new(white),
        );
        let wall = MeshScene::single(Mesh::new("wall", vec![p]));
        let shot = |environment, on| {
            let layers = TestLayers {
                environment: Some(environment),
                ..Default::default()
            };
            render_layers(
                &[&floor, &wall],
                None,
                &layers,
                contact_lighting(on),
                1.2,
                0,
            )
        };
        // At x = 0.4, by the wall.
        let at = |pixels: &[[u8; 4]]| luma(pixel(pixels, 34, 45));
        let Some(blocked_bright) = shot(split_sky(0.8, 0.08), true) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let open_bright = shot(split_sky(0.08, 0.8), true).unwrap();
        let (blocked_bright, open_bright) = (at(&blocked_bright), at(&open_bright));
        // Without contact shadows the floor can't tell the skies apart.
        let a = at(&shot(split_sky(0.8, 0.08), false).unwrap());
        let b = at(&shot(split_sky(0.08, 0.8), false).unwrap());
        eprintln!("bright side blocked {blocked_bright}, open {open_bright}; off {a} / {b}");
        assert!((a - b).abs() < 2.0, "{a} vs {b}");
        assert!(
            open_bright > blocked_bright * 1.15,
            "{open_bright} vs {blocked_bright}"
        );
    }

    #[test]
    fn contact_shadows_wait_for_a_drag_to_stop() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let ground = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
        let porch = floor(-1.0, 1.0, -9.0, -7.0, -1.0);
        let mut scene = SceneRenderer::new(&device, &queue, FORMAT);
        scene.sync_meshes(&device, &queue, [&ground, &porch].into_iter(), &[]);
        let mut draws = Vec::new();
        collect_draws(&ground, &LayerParams::default(), &mut draws);
        collect_draws(&porch, &LayerParams::default(), &mut draws);
        let proj = glam::camera::rh::proj::directx::perspective(1.2, 1.0, 0.1, 100.0);
        let mut frame = SceneFrame {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [SIZE as f32; 2],
            draws,
            lighting: contact_lighting(true),
            pick: None,
            highlights: Vec::new(),
            depth_range: None,
            geometry: Default::default(),
        };
        let splat_frame = splat_frame(proj, &TestLayers::default(), 0, true);
        let (directions, batch) = (occlusion::DIRECTIONS, crate::splat::sky::MAX_BATCH);
        let step = |scene: &mut SceneRenderer, frame: &SceneFrame| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let busy = scene.update_contact_shadows(
                &device,
                &queue,
                &mut encoder,
                frame,
                None,
                &splat_frame,
            );
            queue.submit([encoder.finish()]);
            busy
        };
        // The porch is dragged: it moves every frame. The first frame starts
        // a run; the others only start it over, without working on it.
        for k in 0..5 {
            frame.draws[1].model = Mat4::from_translation(Vec3::X * 0.1 * k as f32);
            assert!(step(&mut scene, &frame));
            assert_eq!(scene.sky.done, if k == 0 { batch } else { 0 }, "frame {k}");
        }
        // Let go: the run goes through.
        let mut frames = 1;
        while step(&mut scene, &frame) {
            frames += 1;
        }
        assert_eq!(frames, directions.div_ceil(batch));
        assert_eq!(scene.sky.done, directions);
    }
}
