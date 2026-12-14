//! Drawing splat clouds: [`SplatRenderer`], the pipelines every cloud
//! shares (projection, the depth sort, the draw, selection and picking), and
//! [`GpuSplats`], one cloud's buffers on the GPU.

use std::sync::Arc;

use glam::{Mat4, Vec3, Vec4};
use gw_core::lattice::Lattice;
use gw_core::paint::PaintPreview;
use gw_core::soft::SoftField;
use gw_core::{DepthLimit, SelectionMode, SelectionShape, ShaderColors};

use crate::attributes::{AttributeBuffers, AttributePipelines, SplatLayout};
use crate::blend::{BlendFrame, BlendGrid, BlendPipelines, CellsReadback, PreviewInputs};
use crate::compute::dispatch_size;
use crate::filter::{ColorDraw, FilterInputs, FilterPipelines};
use crate::pick::{PickBuffers, PickPipeline};
use crate::placement::{LatticePoints, LayerGpu, LayerParams, Placement, layer_table};
use crate::radix_sort::{RadixSorter, SortBuffers};
use crate::relight::{Relight, RelightGpu};
use crate::selection::{
    NO_SURFACE, SURFACE_DEPTH_FORMAT, SURFACE_FORMAT, SelectFrame, SelectPipeline,
    SelectionBuffers, SelectionRequest, SurfaceKey,
};
use crate::stamp::{StampFrame, StampGrid, StampPipelines, StampReadback};
use crate::target::{UNDER, ViewportTarget};
use crate::values::SplatValues;

pub(crate) mod bake_light;
pub use self::bake_light::{LIGHT_BAKED_FLOATS, LightBakeJob};
pub(crate) mod contact_shadows;
mod layouts;
mod queries;
pub(crate) mod sky_light;
mod soft;
pub(crate) mod sun;
mod upload;

pub(crate) use self::contact_shadows::ContactShadowBatch;
use self::layouts::{draw_layout, no_occluder, splat_layout};
pub use self::queries::FinishedStroke;
pub(crate) use self::sun::SUN_MAP_SIZE;
use self::upload::StateHashes;
pub use self::upload::UploadError;

/// The WGSL of the splat passes.
pub(crate) const SOURCE: &str = concat!(
    include_str!("project.wgsl"),
    include_str!("scene/tonemap.wgsl"),
    include_str!("splat.wgsl")
);

/// Format of the splats' depth maps.
pub(crate) const OCCLUDER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// One sky direction's depth map: an orthographic view looking down from
/// that direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SkyView {
    pub view: Mat4,
    pub proj: Mat4,
    /// Unit vector towards the sky.
    pub dir: Vec3,
    /// Depth range of the map: depth 1 is this far from the eye.
    pub far: f32,
    /// Texel size in world units (the larger side, if they aren't square).
    pub texel: f32,
    /// Seeds the random choices of its occluder pass (`fs_occluder`), so
    /// each direction makes different ones.
    pub seed: u32,
}

impl SkyView {
    pub(crate) fn matrix(&self) -> Mat4 {
        self.proj * self.view
    }
}

impl GpuSplats {
    /// Identifies this upload (see the `id` field).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Bumped by every change of the splats or their state.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Bumped by changes that move, show or hide splats, but not by
    /// selecting or locking them.
    pub(crate) fn placement(&self) -> u64 {
        self.placement
    }
}

/// Per-frame camera data for [`SplatRenderer::prepare`].
#[derive(Debug, Clone)]
pub struct FrameParams {
    pub view: Mat4,
    pub proj: Mat4,
    /// Viewport size in physical pixels.
    pub viewport_px: [f32; 2],
    /// Highest spherical-harmonic degree to evaluate (0 = base color only).
    pub max_sh_degree: u32,
    /// Apply the Mip-Splatting 2D filter. Use for scenes trained with Mip-Splatting
    /// (or gsplat's antialiased mode); standard 3DGS scenes look thin with it.
    pub mip_filter: bool,
    /// Selection shape to evaluate this frame, if a selection tool is active.
    pub selection: Option<SelectionRequest>,
    /// While a selection is in progress, show its result live by combining the
    /// current hit set with the selection in this mode.
    pub selection_preview: Option<SelectionMode>,
    /// Draw locked splats grayed out and tinted blue.
    pub tint_locked: bool,
    /// How each layer is drawn, indexed by the layer ids in the splat state.
    pub layers: Vec<LayerParams>,
    /// A world-space transform to preview on the selected splats (while a
    /// transform gizmo is dragged), before it is baked into the data.
    pub selection_transform: Option<Mat4>,
    /// A lattice deformation (in world space) to preview on the selected
    /// splats, before it is baked into the data.
    pub selection_lattice: Option<Lattice>,
    /// Soft selection for [`FrameParams::selection_transform`]: the field
    /// around the selection, by which the splats near it follow the
    /// transform too (see `gw_core::soft`). Uploaded when it changes (a
    /// different `Arc`).
    pub selection_soft: Option<Arc<SoftField>>,
    /// Find the depth of what's seen at this pixel (viewport pixels, origin
    /// top-left); read it back with [`GpuSplats::poll_pick`].
    pub pick: Option<[f32; 2]>,
    /// Show this view-depth range (near, far) of a Range selection: splats
    /// in front of it are drawn cool gray, those beyond it warm gray.
    pub depth_range: Option<[f32; 2]>,
    /// While a paint stroke is in progress, draw the splats it hit so far
    /// painted (the hit set of [`FrameParams::selection`]).
    pub paint_preview: Option<PaintPreview>,
    /// Draw selected splats highlighted.
    pub tint_selected: bool,
    /// Draw only the selected splats (depth maps of what's meshed).
    pub only_selected: bool,
    /// Draw a ring at each splat's edge, opaque enough to see whatever the
    /// splat's opacity: shows where faint splats reach (e.g. through a roof).
    pub rings: bool,
    /// Hide splats behind meshes, using the depth given to
    /// [`SplatRenderer::paint`] (see `SceneRenderer::occluder`).
    pub mesh_occlusion: bool,
    /// Multiplies the splats' light (in linear light, clipped at white), as
    /// the exposure does the meshes'. 1 leaves them as captured.
    pub exposure: f32,
    /// Relight the splats of relit layers with these lights (see
    /// [`crate::relight`]); `None` shows them as captured.
    pub relight: Option<Relight>,
    /// A world plane (normal xyz, offset w: `dot(n, p) + w = 0`) to split
    /// the draw at, for [`SplatRenderer::paint_chunked`]: the ground grid's, so
    /// it can be drawn between the splats beyond it and those in front.
    pub split_plane: Option<Vec4>,
    /// A plugin's colors for the drawn splats, mixed into theirs after
    /// they're shaded.
    pub colors: Option<ShaderColors>,
}

impl FrameParams {
    /// The splats in `layers` shown as they are, without the viewport's
    /// previews or highlights, for drawing them away from the viewport.
    /// The camera is the identity: set `view`, `proj` and `viewport_px`.
    pub fn still(
        layers: Vec<LayerParams>,
        max_sh_degree: u32,
        mip_filter: bool,
        only_selected: bool,
    ) -> Self {
        Self {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            max_sh_degree,
            mip_filter,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers,
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: false,
            only_selected,
            rings: false,
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
        }
    }
}

/// Which splats [`SplatRenderer::paint_chunked`] draws: by which side of
/// [`FrameParams::split_plane`] their centers are on, seen from the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitPart {
    Beyond,
    Front,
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
    occlusion: [f32; 2],
    flags: [u32; 4],
    selection: [u32; 4],
    // Depth range to show: near, far, 1 = on, unused.
    range: [f32; 4],
    // Paint preview: color, strength.
    paint: [f32; 4],
    // Paint preview: target opacity, 1 = paint opacity, 1 = paint color, unused.
    paint_opacity: [f32; 4],
    // Paint preview: flatten, unused.
    paint_rest: [f32; 4],
    // Contact shadow strength; depth-map units per world unit (occluder pass).
    sky: [f32; 4],
    // `cs_project`: splat count, workgroups per row of its dispatch.
    prepass: [u32; 4],
    // The plane to split the draw at, positive on the camera's side (or 0).
    split: [f32; 4],
    relight: RelightGpu,
    place: Placement,
    lattice: LatticePoints,
}

/// GPU pipeline state shared by every splat cloud.
pub struct SplatRenderer {
    pipeline: wgpu::RenderPipeline,
    /// `pipeline` depth-tested against a [`ViewportTarget`]'s marks.
    marked_pipeline: wgpu::RenderPipeline,
    /// Draws the surface image for depth-limited selection.
    surface_pipeline: wgpu::RenderPipeline,
    /// Draws splats into a sky direction's depth map (contact shadows).
    occluder_pipeline: wgpu::RenderPipeline,
    /// Lists and shades splats for the contact shadows.
    contact_shadows: contact_shadows::ContactShadowPipelines,
    bind_group_layout: wgpu::BindGroupLayout,
    /// Group 1: the meshes' view depth, which hides splats behind them.
    occluder_layout: wgpu::BindGroupLayout,
    /// Bound when there are no meshes.
    no_occluder: wgpu::BindGroup,
    /// Group 2 without the sun's shadow map (`splat/sun.rs`): for the
    /// render pipelines and for `cs_project`.
    no_sun: wgpu::BindGroup,
    no_sun_project: wgpu::BindGroup,
    /// Group 3 without soft selection's field (`splat/soft.rs`): for the
    /// render pipelines and for `cs_project`.
    no_soft: wgpu::BindGroup,
    no_soft_project: wgpu::BindGroup,
    sun_sampler: wgpu::Sampler,
    /// Bound in group 2 for maps the splats don't have.
    stand_ins: sun::StandIns,
    /// Works out the splats' sky occlusion for relighting.
    sky_light: sky_light::SkyLightPipeline,
    uniforms: wgpu::Buffer,
    srgb_target: bool,
    /// The format of the targets [`SplatRenderer::paint`] draws into.
    target_format: wgpu::TextureFormat,
    /// The main draw's group 0 (`vs_projected`).
    draw_layout: wgpu::BindGroupLayout,
    /// Kept for pipelines made on demand ([`SplatRenderer::depth_pipeline`]).
    shader: wgpu::ShaderModule,
    draw_pipeline_layout: wgpu::PipelineLayout,
    /// Shade the splats and list the drawn ones (`cs_project`,
    /// `cs_offsets`, `cs_compact`).
    project_pipeline: wgpu::ComputePipeline,
    offsets_pipeline: wgpu::ComputePipeline,
    compact_pipeline: wgpu::ComputePipeline,
    sorter: RadixSorter,
    select: SelectPipeline,
    pick: PickPipeline,
    attributes: AttributePipelines,
    /// Plugins' WGSL filters.
    filters: FilterPipelines,
    /// Blend's preview.
    blend: BlendPipelines,
    /// Stamp's preview.
    stamp: StampPipelines,
}

/// A splat cloud uploaded to the GPU, plus what's needed to keep it sorted.
///
/// Buffers may hold more splats than are drawn (`capacity` ≥ `count`), so
/// splats can be appended, and appends undone, without new buffers.
pub struct GpuSplats {
    /// Unique among all uploads, so results computed for another one (or
    /// for these buffers before they were replaced) aren't mistaken for
    /// this one's.
    id: u64,
    count: u32,
    capacity: u32,
    /// The cloud's `sh_rest_count` when uploaded. If it changes, the SH data
    /// has a different layout and everything is uploaded again.
    sh_rest_count: usize,
    sh_degree: u32,
    sh_words: u32,
    centers: wgpu::Buffer,
    covs: wgpu::Buffer,
    sh: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// Mirror of `gw_core::Document::state`, four splats per word.
    state: wgpu::Buffer,
    selection: SelectionBuffers,
    pick: PickBuffers,
    /// Selecting by attributes, and histograms of them.
    attributes: AttributeBuffers,
    /// A plugin's per-splat values being worked out or read back.
    values: Option<SplatValues>,
    /// Sorts the drawn splats back to front (keys and indices from `cs_compact`).
    sort: SortBuffers,
    /// Shading and listing the drawn splats (`cs_project`, `cs_offsets`,
    /// `cs_compact`). Their working buffers (`projected_out`, `group_counts`
    /// in `splat.wgsl`) live only in these bind groups and `draw_bind_group`,
    /// which keep them alive.
    project_bind_group: wgpu::BindGroup,
    offsets_bind_group: wgpu::BindGroup,
    compact_bind_group: wgpu::BindGroup,
    /// The main draw's arguments, written by `cs_offsets`.
    draw_args: wgpu::Buffer,
    draw_bind_group: wgpu::BindGroup,
    /// `projected_out`, for plugins' colors ([`FrameParams::colors`]).
    projected: wgpu::Buffer,
    /// What `projected` and the sort were made for; `None` makes them again.
    projected_for: Option<ProjectKey>,
    /// Bumped by every change of the splats or their state.
    generation: u64,
    /// Bumped by changes that can move, show or hide splats, but not by
    /// selecting or locking: what shadow maps of the splats depend on.
    placement: u64,
    /// Tells [`GpuSplats::write_state`] whether a write changed more than
    /// the selection.
    state_hashes: StateHashes,
    /// Per-layer settings, rewritten every frame.
    layers: wgpu::Buffer,
    /// Contact shadows: per splat, four to a word, how much meshes darken
    /// it (0–255). Written by the contact shadows; drawn with `contact_strength`.
    pub(crate) contact_shade: wgpu::Buffer,
    pub(crate) contact_strength: f32,
    /// The contact shadows' working buffers, made on first use.
    contact_shadows: Option<contact_shadows::SplatContactShadows>,
    /// The sun's shadow map for relighting, if there is one.
    sun: Option<sun::SplatSun>,
    /// Each relit splat's sky occlusion, if it was worked out.
    sky_light: Option<sky_light::SplatSkyLight>,
    /// `cs_project`'s group 2 with the maps above (`None`: neither).
    relight_group: Option<wgpu::BindGroup>,
    /// Soft selection's field while a soft transform is previewed.
    soft: Option<soft::SplatSoft>,
    /// The splats relighting's maps draw, made on first use.
    relight_list: Option<sky_light::RelightList>,
    /// Blend's preview table while a paint stroke blends.
    blend: Option<BlendGrid>,
    /// The table of a finished blending stroke being read back, for its
    /// hits to wait for ([`GpuSplats::poll_finished_stroke`]).
    blend_cells: Option<CellsReadback>,
    /// Stamp's cells while a paint stroke stamps.
    stamp: Option<StampGrid>,
    /// The cells of a finished stamping stroke being read back, as
    /// `blend_cells`.
    stamp_cells: Option<StampReadback>,
    /// A finished stroke's hits, read back while its table is still being.
    finished_hits: Option<Vec<u32>>,
}

/// Everything a frame's shading of the splats depends on: when the next
/// frame's is the same, last frame's list and sort are drawn again.
#[derive(PartialEq)]
struct ProjectKey {
    /// The [`Uniforms`]' bytes (camera, settings, previews, ...).
    uniforms: Vec<u8>,
    layers: Vec<LayerGpu>,
    generation: u64,
    colors: Option<ShaderColors>,
}

/// Entries in the layer table (layers and their crop volumes): layers
/// beyond this many share the last one's settings when drawn. Must match
/// `MAX_LAYERS` in `splat.wgsl`, which binds them as a uniform (at most
/// 64 KiB).
const MAX_LAYERS: usize = 256;

/// A pipeline drawing the splats with `entry` (named `label`) into depth
/// of `depth_format`, and color of `color` if any, unblended: the depth test
/// keeps the nearest opaque-enough fragment.
fn nearest_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    (label, entry): (&str, &str),
    depth_format: wgpu::TextureFormat,
    color: Option<wgpu::TextureFormat>,
) -> wgpu::RenderPipeline {
    // No color target at all without color (not one left empty), as the
    // passes drawing depth alone have no color attachment.
    let target = color.map(wgpu::ColorTargetState::from);
    let targets = match &target {
        Some(_) => std::slice::from_ref(&target),
        None => &[],
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        // A triangle per splat (`vs_main`).
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The chunks [`SplatRenderer::paint_chunked`] draws the splats in
/// (`DRAW_CHUNKS` in `splat.wgsl`). Each but the last is followed by a pass
/// over the target ([`ViewportTarget::mark`]); the fewer there are, the
/// more of each is drawn over pixels already opaque.
const DRAW_CHUNKS: u64 = 8;

/// Byte offset in `draw_args` of the draw of `part` (`None`: all the
/// splats), or with `chunk`, of that chunk of it.
fn draw_offset(part: Option<SplitPart>, chunk: Option<u64>) -> u64 {
    let part = match part {
        None => 0,
        Some(SplitPart::Beyond) => 1,
        Some(SplitPart::Front) => 2,
    };
    16 * match chunk {
        None => part,
        Some(k) => 3 + DRAW_CHUNKS * part + k,
    }
}

/// The arguments of the splats' indirect draws (`draw_args` in
/// `splat.wgsl`): three, then each of them in chunks.
fn draw_args_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("splat draw args"),
        size: 16 * 3 * (1 + DRAW_CHUNKS),
        // COPY_SRC: tests read it back.
        usage: wgpu::BufferUsages::INDIRECT
            | wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

fn storage_buffer(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        // An empty buffer can't be bound, and shaders read at least one vec4.
        size: bytes.max(16).next_multiple_of(4),
        // COPY_SRC: growing copies the contents into bigger buffers.
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

impl SplatRenderer {
    /// Whether `device` can run the splat pipeline. WebGL2 has no storage
    /// buffers or compute shaders; the vertex shader binds 8 storage buffers.
    pub fn is_supported(device: &wgpu::Device) -> bool {
        device.limits().max_storage_buffers_per_shader_stage >= 8
    }

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("splat.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });

        let bind_group_layout = splat_layout(device);
        let draw_layout = draw_layout(device);
        let (occluder_layout, no_occluder) = no_occluder(device);
        let sun_layout = sun::layout(device);
        let soft_layout = soft::layout(device);

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat pipeline layout"),
            bind_group_layouts: &[
                Some(&bind_group_layout),
                Some(&occluder_layout),
                Some(&sun_layout),
                Some(&soft_layout),
            ],
            immediate_size: 0,
        });

        let draw_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat draw pipeline layout"),
            bind_group_layouts: &[Some(&draw_layout), Some(&occluder_layout)],
            immediate_size: 0,
        });
        let draw_pipeline = |label, depth_stencil| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&draw_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_projected"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(UNDER),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = draw_pipeline("splat pipeline", None);
        let marked_pipeline = draw_pipeline(
            "splat pipeline (marked)",
            Some(ViewportTarget::marks_test(false)),
        );

        // The surface image for depth-limited selection, and a sky
        // direction's depth map of the splats (depth only).
        let surface_pipeline = nearest_pipeline(
            device,
            &layout,
            &shader,
            ("splat surface pipeline", "fs_surface"),
            SURFACE_DEPTH_FORMAT,
            Some(SURFACE_FORMAT),
        );
        let occluder_pipeline = nearest_pipeline(
            device,
            &layout,
            &shader,
            ("splat sky occluder pipeline", "fs_occluder"),
            OCCLUDER_FORMAT,
            None,
        );

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat uniforms"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // `layout: None`: each gets the layout of just the bindings its entry
        // point uses.
        let compute = |label, entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let project_pipeline = compute("splat projection", "cs_project");
        let offsets_pipeline = compute("splat list offsets", "cs_offsets");
        let compact_pipeline = compute("splat list", "cs_compact");
        let sun_sampler = sun::sampler(device);
        let stand_ins = sun::StandIns::new(device);
        let (no_sun, no_sun_project) =
            stand_ins.groups(device, &sun_layout, &project_pipeline, &sun_sampler);
        let (no_soft, no_soft_project) = soft::stand_ins(device, &soft_layout, &project_pipeline);
        let blend = BlendPipelines::new(device);
        let stamp = StampPipelines::new(device, &blend.layout);

        Self {
            pipeline,
            marked_pipeline,
            surface_pipeline,
            occluder_pipeline,
            contact_shadows: contact_shadows::ContactShadowPipelines::new(device),
            bind_group_layout,
            occluder_layout,
            no_occluder,
            no_sun,
            no_sun_project,
            no_soft,
            no_soft_project,
            sun_sampler,
            stand_ins,
            sky_light: sky_light::SkyLightPipeline::new(device),
            uniforms,
            srgb_target: target_format.is_srgb(),
            target_format,
            draw_layout,
            shader,
            draw_pipeline_layout,
            project_pipeline,
            offsets_pipeline,
            compact_pipeline,
            sorter: RadixSorter::new(device),
            select: SelectPipeline::new(device),
            pick: PickPipeline::new(device),
            attributes: AttributePipelines::new(device),
            filters: FilterPipelines::new(device),
            blend,
            stamp,
        }
    }

    /// Updates uniforms and records shading the splats and sorting the visible
    /// ones into `encoder`, unless nothing they depend on changed since the
    /// last call. Call once per frame before [`SplatRenderer::paint`].
    pub fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) {
        self.prepare_staged(device, queue, encoder, splats, frame, |_| {});
    }

    /// [`SplatRenderer::prepare`], calling `between` with the encoder after
    /// shading the splats and again after listing the drawn ones, before
    /// sorting them: to time each stage (`examples/render_bench.rs` writes
    /// timestamps there). Not called on frames that skip that work, nothing
    /// having changed.
    pub fn prepare_staged(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        mut between: impl FnMut(&mut wgpu::CommandEncoder),
    ) {
        let (place, lattice) = Placement::new(
            frame.selection_transform,
            frame.selection_lattice.as_ref(),
            frame.selection_soft.as_deref(),
        );
        let soft = frame.selection_soft.as_ref();
        let soft = soft.filter(|_| frame.selection_transform.is_some());
        splats.update_soft(device, queue, &self.project_pipeline, soft);
        let layers = write_layers(queue, splats, frame);
        let groups = dispatch_size(splats.count.div_ceil(256));
        let uniforms = self.frame_uniforms(splats, frame, place, lattice, groups);
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        splats.selection.start_readback();
        splats.selection.copy_live(encoder);
        splats.pick.start_readback();
        splats.attributes.start_readback();
        if let Some(blend) = &mut splats.blend {
            blend.start_readback();
        }
        if let Some(cells) = &mut splats.blend_cells {
            cells.start();
        }
        if let Some(cells) = &mut splats.stamp_cells {
            cells.start();
        }
        if let Some(values) = &mut splats.values {
            values.start_readback();
        }
        let select_frame = SelectFrame {
            view: &frame.view,
            proj: &frame.proj,
            viewport_px: frame.viewport_px,
            mip: frame.mip_filter,
            rings: frame.rings,
            place,
            lattice: &lattice,
            count: splats.count,
            groups,
        };
        if let Some(cursor) = frame.pick {
            if splats.count > 0 {
                splats
                    .pick
                    .encode(queue, encoder, &self.pick, &select_frame, cursor);
            } else {
                splats.pick.answer_nothing();
            }
        }
        if let Some(request) = &frame.selection {
            if splats.count > 0
                && let SelectionShape::Shader(filter) = &request.shape
            {
                if splats.selection.begin(encoder, request) {
                    let layout = splats.layout();
                    let inputs = FilterInputs {
                        centers: &splats.centers,
                        covs: &splats.covs,
                        sh: &splats.sh,
                        state: &splats.state,
                        layers: &splats.layers,
                        output: &splats.selection.hits,
                    };
                    let filter = (&**filter, request.layer);
                    self.filters
                        .encode(device, queue, encoder, filter, inputs, layout);
                    splats.selection.end(encoder, request);
                }
            } else if splats.count > 0
                && let SelectionShape::Attributes(filter) = &request.shape
            {
                if splats.selection.begin(encoder, request) {
                    let layout = splats.layout();
                    splats.attributes.encode_filter(
                        queue,
                        encoder,
                        &self.attributes,
                        (filter, request.layer),
                        layout,
                    );
                    splats.selection.end(encoder, request);
                }
            } else if splats.count > 0 {
                // A click takes what's seen anyway.
                let click = matches!(request.shape, SelectionShape::Click { .. });
                if matches!(request.depth, DepthLimit::Surface { .. }) && !click {
                    let key = SurfaceKey {
                        view: frame.view,
                        proj: frame.proj,
                        place,
                        lattice,
                        layers: layers.clone(),
                        generation: splats.generation,
                    };
                    self.draw_surface(device, encoder, splats, &select_frame, key);
                }
                splats.selection.encode(
                    device,
                    queue,
                    encoder,
                    &self.select,
                    &select_frame,
                    request,
                );
            } else if request.finish {
                // Nothing to select (e.g. only meshes), but the app waits
                // for an answer.
                splats.selection.answer_empty();
            }
        }

        if splats.count == 0 {
            return;
        }
        let blended = self.encode_blend(device, queue, encoder, splats, frame);
        let stamped = self.encode_stamp(device, queue, encoder, splats, frame);
        // A selection made this frame changes the hits, which the colors show.
        let key = ProjectKey {
            uniforms: bytemuck::bytes_of(&uniforms).to_vec(),
            layers,
            generation: splats.generation,
            colors: frame.colors.clone(),
        };
        if frame.selection.is_none()
            && !blended
            && !stamped
            && splats.projected_for.as_ref() == Some(&key)
        {
            return;
        }
        splats.projected_for = Some(key);

        self.encode_projection(device, queue, encoder, splats, frame, groups);
        between(encoder);
        self.encode_list(encoder, splats, groups);
        between(encoder);
        self.sorter.encode(encoder, &splats.sort);
    }

    /// Records Blend's preview passes (`crate::blend`) if a paint stroke
    /// blends, and returns whether it did. A stroke that doesn't blend
    /// lets go of the table.
    fn encode_blend(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        let preview = frame.paint_preview;
        let radius = preview.and_then(|p| p.blend);
        let Some(radius) = radius.filter(|r| r.is_finite() && *r > 0.0) else {
            splats.blend = None;
            return false;
        };
        let blend = BlendFrame {
            radius,
            view: frame.view,
            proj: frame.proj,
            degree: frame.max_sh_degree,
            only_selected: preview.is_some_and(|p| p.only_selected),
        };
        // (Taken out while `inputs` borrows the splats' buffers.)
        let grid = splats.blend.take();
        let inputs = preview_inputs(splats);
        let mut grid = grid.unwrap_or_else(|| BlendGrid::first(device, &self.blend, &inputs));
        let step = frame.selection.as_ref();
        let encoded = grid.encode(
            device,
            queue,
            encoder,
            &self.blend,
            &inputs,
            blend,
            step.is_some(),
            step.is_some_and(|s| s.begin),
        );
        let cells = step
            .is_some_and(|s| s.finish)
            .then(|| grid.read_cells(device, encoder, &inputs));
        splats.blend = Some(grid);
        if let Some(cells) = cells {
            splats.blend_cells = cells;
        }
        encoded
    }

    /// Records Stamp's preview passes (`crate::stamp`) if a paint stroke
    /// stamps, and returns whether it did. A stroke that doesn't stamp lets
    /// go of its cells.
    fn encode_stamp(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        let preview = frame.paint_preview;
        let Some(offset) = preview.and_then(|p| p.stamp).filter(|o| o.is_finite()) else {
            splats.stamp = None;
            return false;
        };
        let grid = splats.stamp.take().filter(|g| g.fits(frame.viewport_px));
        let inputs = preview_inputs(splats);
        let mut grid = grid.unwrap_or_else(|| {
            StampGrid::new(device, &self.blend.layout, &inputs, frame.viewport_px)
        });
        let step = frame.selection.as_ref();
        let stamp = StampFrame {
            offset,
            view: frame.view,
            proj: frame.proj,
            viewport_px: frame.viewport_px,
            degree: frame.max_sh_degree,
            only_selected: preview.is_some_and(|p| p.only_selected),
            // A step says which layer the stroke hits; between steps, the
            // last one's.
            layer: step.map(|s| s.layer).or_else(|| grid.layer()).flatten(),
        };
        let encoded = grid.encode(
            queue,
            encoder,
            &self.stamp,
            &inputs,
            stamp,
            step.is_some(),
            step.is_some_and(|s| s.begin),
        );
        let cells = step
            .is_some_and(|s| s.finish)
            .then(|| grid.read_cells(device, encoder));
        splats.stamp = Some(grid);
        if let Some(cells) = cells {
            splats.stamp_cells = cells;
        }
        encoded
    }

    /// The frame's uniforms, for `frame` of `splats`: `groups` are the
    /// workgroups (x, y) a pass over every splat dispatches.
    fn frame_uniforms(
        &self,
        splats: &GpuSplats,
        frame: &FrameParams,
        place: Placement,
        lattice: LatticePoints,
        groups: (u32, u32),
    ) -> Uniforms {
        let eye = frame.view.inverse().w_axis;
        Uniforms {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            eye: eye.to_array(),
            viewport: frame.viewport_px,
            occlusion: [frame.mesh_occlusion as u32 as f32, frame.exposure],
            flags: [
                self.srgb_target as u32,
                frame.max_sh_degree.min(splats.sh_degree),
                splats.sh_words,
                frame.mip_filter as u32,
            ],
            // 0 = no preview, else 1 + the mode (`as u32` gives the variant index).
            selection: [
                frame.selection_preview.map_or(0, |m| m as u32 + 1),
                frame.tint_locked as u32,
                // 0 = no paint preview, else 1 + the mode.
                frame.paint_preview.map_or(0, |p| p.paint.mode as u32 + 1),
                (!frame.tint_selected) as u32
                    | (frame.paint_preview.is_some_and(|p| p.only_selected) as u32) << 1
                    | (frame.only_selected as u32) << 2
                    | (frame.rings as u32) << 3,
            ],
            range: frame
                .depth_range
                .map_or([0.0; 4], |[near, far]| [near, far, 1.0, 0.0]),
            paint: frame.paint_preview.map_or([0.0; 4], |p| {
                let c = p.paint.color;
                [c.x, c.y, c.z, p.paint.strength]
            }),
            paint_opacity: frame.paint_preview.map_or([0.0; 4], |p| {
                let on = |b: bool| b as u32 as f32;
                [
                    p.paint.opacity,
                    on(p.paint.set_opacity),
                    // 2: toward each splat's own color (`blend.wgsl`,
                    // `stamp.wgsl`).
                    if p.blend.is_some() || p.stamp.is_some() {
                        2.0
                    } else {
                        on(p.paint.recolor)
                    },
                    on(p.hardness.is_some()),
                ]
            }),
            paint_rest: frame
                .paint_preview
                .map_or([0.0; 4], |p| [p.paint.flatten, 0.0, 0.0, 0.0]),
            sky: [splats.contact_strength, 0.0, 0.0, 0.0],
            prepass: [splats.count, groups.0, splats.capacity, groups.0 * groups.1],
            split: frame.split_plane.map_or([0.0; 4], |plane| {
                // Flipped to be positive on the camera's side.
                let side = if plane.dot(eye) < 0.0 { -1.0 } else { 1.0 };
                (plane * side).to_array()
            }),
            relight: RelightGpu::new(
                frame.relight.as_ref(),
                splats.sun.as_ref().map(|s| &s.params),
                splats.sky_light.as_ref().and_then(|s| s.version),
            ),
            place,
            lattice,
        }
    }

    /// Records shading the splats (`cs_project`, then the plugins' colors).
    fn encode_projection(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &GpuSplats,
        frame: &FrameParams,
        groups: (u32, u32),
    ) {
        {
            // The pass borrows `encoder` mutably; the block ends that borrow
            // before the colors need the encoder again. wgpu orders the
            // dispatches (each sees the previous one's writes).
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat projection"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.project_pipeline);
            pass.set_bind_group(0, &splats.project_bind_group, &[]);
            let relight = splats.relight_group.as_ref();
            pass.set_bind_group(2, relight.unwrap_or(&self.no_sun_project), &[]);
            let soft = splats.soft.as_ref().map(|s| &s.group);
            pass.set_bind_group(3, soft.unwrap_or(&self.no_soft_project), &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        if let Some(colors) = &frame.colors {
            let inputs = FilterInputs {
                centers: &splats.centers,
                covs: &splats.covs,
                sh: &splats.sh,
                state: &splats.state,
                layers: &splats.layers,
                output: &splats.projected,
            };
            let draw = ColorDraw {
                records: splats.capacity,
                srgb_target: self.srgb_target,
                tint_selected: frame.tint_selected,
            };
            let layout = splats.layout();
            self.filters
                .encode_colors(device, queue, encoder, colors, inputs, layout, draw);
        }
    }

    /// Records listing the drawn splats with their depth keys for the sort
    /// (`cs_offsets`, `cs_compact`).
    fn encode_list(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        splats: &GpuSplats,
        groups: (u32, u32),
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("splat list"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.offsets_pipeline);
        pass.set_bind_group(0, &splats.offsets_bind_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(&self.compact_pipeline);
        pass.set_bind_group(0, &splats.compact_bind_group, &[]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
    }

    /// Draws the surface image (see `selection.rs`) for depth-limited
    /// selection, unless it was drawn for `key` already. Uses the uniforms
    /// [`SplatRenderer::prepare`] wrote this frame.
    fn draw_surface(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &SelectFrame<'_>,
        key: SurfaceKey,
    ) {
        let targets = splats.selection.targets(device, &self.select, frame.size());
        if targets.surface_for.as_ref() == Some(&key) {
            return;
        }
        targets.surface_for = Some(key);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("splat surface"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.surface,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: NO_SURFACE,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.surface_depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.paint_surface(&mut pass, splats);
    }

    /// Draws the nearest surface the splats show (`fs_surface`: the view
    /// depth of the nearest fragment at least `SURFACE_ALPHA` opaque) into
    /// a pass with a `SURFACE_FORMAT` target cleared to `NO_SURFACE` and a
    /// `SURFACE_DEPTH_FORMAT` depth cleared to 1. Uses the uniforms
    /// [`SplatRenderer::prepare`] wrote.
    pub(crate) fn paint_surface(&self, pass: &mut wgpu::RenderPass<'_>, splats: &GpuSplats) {
        pass.set_pipeline(&self.surface_pipeline);
        pass.set_bind_group(0, &splats.bind_group, &[]);
        pass.set_bind_group(1, &self.no_occluder, &[]);
        pass.set_bind_group(2, &self.no_sun, &[]);
        pass.set_bind_group(3, &self.no_soft, &[]);
        pass.draw(0..3 * splats.count, 0..1);
    }

    /// Records the draw into `pass`, front to back, each splat blended
    /// under what's there (so cleared to transparent, or holding only what's
    /// in front of the splats). The viewport must already be set to the area
    /// the splats should cover. `occluder` holds the view depth of meshes
    /// drawn with the splats (with [`FrameParams::mesh_occlusion`]).
    pub fn paint(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        splats: &GpuSplats,
        occluder: Option<&wgpu::BindGroup>,
    ) {
        if splats.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &splats.draw_bind_group, &[]);
        pass.set_bind_group(1, occluder.unwrap_or(&self.no_occluder), &[]);
        // A triangle per splat `prepare` listed as visible.
        pass.draw_indirect(&splats.draw_args, 0);
    }

    /// [`SplatRenderer::paint`] into `target`, of the splats on one side of
    /// [`FrameParams::split_plane`] (`None`: all of them; they're all beyond
    /// it without one). Painting [`SplitPart::Front`], then whatever lies on
    /// the plane, then [`SplitPart::Beyond`] layers that between the splats.
    /// Drawn in chunks, between which the pixels already opaque are marked
    /// ([`ViewportTarget::mark`]) and left out of the chunks after them.
    pub fn paint_chunked(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut ViewportTarget,
        splats: &GpuSplats,
        occluder: Option<&wgpu::BindGroup>,
        part: Option<SplitPart>,
    ) {
        if splats.count == 0 {
            return;
        }
        for k in 0..DRAW_CHUNKS {
            if k > 0 {
                target.mark(encoder);
            }
            let mut pass = target.marked_pass(encoder);
            pass.set_pipeline(&self.marked_pipeline);
            pass.set_bind_group(0, &splats.draw_bind_group, &[]);
            pass.set_bind_group(1, occluder.unwrap_or(&self.no_occluder), &[]);
            pass.draw_indirect(&splats.draw_args, draw_offset(part, Some(k)));
        }
    }

    /// A pipeline drawing the splats' view depth and coverage into `format`
    /// targets (`fs_depth`: premultiplied, r = α-weighted depth, g =
    /// coverage), for [`SplatRenderer::paint_with`]. `format` must be
    /// blendable, and may have two channels: the splats are drawn back to
    /// front, each blended over those before it.
    pub(crate) fn depth_pipeline(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("splat depth pipeline"),
            layout: Some(&self.draw_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_projected"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("BACK_TO_FRONT", 1.0)],
                    ..Default::default()
                },
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_depth"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// [`SplatRenderer::paint`] with another pipeline made for the main
    /// draw's layout (such as [`SplatRenderer::depth_pipeline`]).
    pub(crate) fn paint_with(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        splats: &GpuSplats,
        pipeline: &wgpu::RenderPipeline,
    ) {
        if splats.count == 0 {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &splats.draw_bind_group, &[]);
        pass.set_bind_group(1, &self.no_occluder, &[]);
        pass.draw_indirect(&splats.draw_args, 0);
    }

    /// Why the last plugin filter ([`SelectionShape::Shader`]) didn't
    /// compile, once: it hit nothing.
    pub fn take_filter_error(&self) -> Option<String> {
        self.filters.take_error()
    }

    /// The layout of the bind group given to [`SplatRenderer::paint`] as
    /// `occluder`: bindings 0 and 1 are `R32Float` textures of view depths
    /// at the viewport's pixels (of any size: they're scaled to it). Splats
    /// beyond the first are hidden, and so are those at or in front of the
    /// second (zero to keep them all).
    pub fn occluder_layout(&self) -> &wgpu::BindGroupLayout {
        &self.occluder_layout
    }

    /// An `occluder` bind group with no meshes in it (a 1 × 1 stand-in).
    pub fn no_occluder(&self) -> &wgpu::BindGroup {
        &self.no_occluder
    }

    /// The format of the targets [`SplatRenderer::paint`] draws into.
    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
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

    /// How many splats the buffers hold before they must grow.
    pub fn capacity(&self) -> usize {
        self.capacity as usize
    }

    /// Splats or their state changed: shade and sort again, and redraw the
    /// selection surface.
    fn changed(&mut self) {
        self.projected_for = None;
        self.generation += 1;
    }

    /// Splats moved, appeared or vanished: [`GpuSplats::changed`], and
    /// shadow maps of them are out of date too.
    fn moved(&mut self) {
        self.changed();
        self.placement += 1;
    }

    fn layout(&self) -> SplatLayout {
        SplatLayout {
            count: self.count,
            groups: dispatch_size(self.count.div_ceil(256)),
            sh_words: self.sh_words,
            sh_degree: self.sh_degree,
        }
    }
}

/// Writes `frame`'s layer table for `splats`, and returns it.
fn write_layers(queue: &wgpu::Queue, splats: &GpuSplats, frame: &FrameParams) -> Vec<LayerGpu> {
    let layers = layer_table(&frame.layers, MAX_LAYERS);
    if !layers.is_empty() {
        queue.write_buffer(&splats.layers, 0, bytemuck::cast_slice(&layers));
    }
    layers
}

/// The buffers the paint previews' passes read and write (`crate::blend`,
/// `crate::stamp`).
fn preview_inputs(splats: &GpuSplats) -> PreviewInputs<'_> {
    let selection = &splats.selection;
    PreviewInputs {
        layers: &splats.layers,
        centers: &splats.centers,
        sh: &splats.sh,
        state: &splats.state,
        hits: &selection.hits,
        count: splats.count,
        capacity: splats.capacity,
        sh_words: splats.sh_words,
        sh_degree: splats.sh_degree,
        hits_at: [
            selection.weights_at,
            selection.colors_at,
            selection.bases_at,
        ],
    }
}

#[cfg(test)]
mod tests;
