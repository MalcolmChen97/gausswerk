//! Drawing splat clouds: [`SplatRenderer`], the pipelines every cloud
//! shares (projection, the depth sort, the draw, selection and picking), and
//! [`GpuSplats`], one cloud's buffers on the GPU.

use std::ops::Range;
use std::sync::Arc;

use glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use gw_core::attributes::{HistogramRequest, Histograms};
use gw_core::lattice::Lattice;
use gw_core::paint::PaintPreview;
use gw_core::soft::SoftField;
use gw_core::{
    DepthLimit, SelectionMode, SelectionShape, ShaderColors, ShaderValues, SplatCloud, SplatState,
    apply_filter_3d,
};
use rayon::prelude::*;

use crate::attributes::{AttributeBuffers, AttributeInputs, AttributePipelines, SplatLayout};
use crate::filter::{self, ColorDraw, FilterInputs, FilterPipelines};
use crate::pick::{PickBuffers, PickPipeline};
use crate::placement::{LatticePoints, LayerGpu, LayerParams, Placement, layer_table};
use crate::radix_sort::{RadixSorter, SortBuffers};
use crate::relight::{Relight, RelightGpu};
use crate::selection::{
    NO_SURFACE, SURFACE_DEPTH_FORMAT, SURFACE_FORMAT, SelectFrame, SelectPipeline,
    SelectionBuffers, SelectionRequest, SurfaceKey,
};
use crate::target::{UNDER, ViewportTarget};
use crate::values::SplatValues;

mod bake_light;
pub use bake_light::{LIGHT_BAKED_FLOATS, LightBakeJob};
pub(crate) mod sky;
pub(crate) mod sky_light;
mod soft;
pub(crate) mod sun;
pub(crate) use sky::{SkyBatch, SkyView};
pub(crate) use sun::SUN_MAP_SIZE;

/// Zeroth-order spherical-harmonic basis constant.
const SH_C0: f32 = 0.282_094_8;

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
    sky: sky::SkyPipelines,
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
}

/// The buffers of a [`GpuSplats`] its passes bind
/// ([`SplatRenderer::pass_bind_groups`]).
struct PassBuffers<'a> {
    centers: &'a wgpu::Buffer,
    covs: &'a wgpu::Buffer,
    sh: &'a wgpu::Buffer,
    state: &'a wgpu::Buffer,
    /// The selection's hits.
    hits: &'a wgpu::Buffer,
    layers: &'a wgpu::Buffer,
    sky_shade: &'a wgpu::Buffer,
    projected: &'a wgpu::Buffer,
    group_counts: &'a wgpu::Buffer,
    draw_args: &'a wgpu::Buffer,
    sort: &'a SortBuffers,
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
    /// it (0–255). Written by the sky occlusion; drawn with `sky_strength`.
    pub(crate) sky_shade: wgpu::Buffer,
    pub(crate) sky_strength: f32,
    /// The sky occlusion's working buffers, made on first use.
    sky: Option<sky::SplatSky>,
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
}

#[derive(Debug)]
pub enum UploadError {
    /// The cloud does not fit in one storage buffer on this device.
    TooLarge { splats: usize, max_splats: usize },
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { splats, max_splats } => write!(
                f,
                "{splats} splats exceed this GPU's buffer limit of {max_splats} splats"
            ),
        }
    }
}

impl std::error::Error for UploadError {}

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

/// Bytes per splat of the covariance buffer, the largest buffer apart from SH.
const COV_BYTES: u64 = 24;
/// Bytes per splat of `projected_out` (`splat.wgsl`): a view depth and a record
/// (`RECORD_WORDS` in `splat.wgsl`).
const PROJECTED_BYTES: u64 = 4 + RECORD_BYTES;
/// The bits of the depth keys the drawn splats are sorted by: `cs_compact`
/// fits the frame's depths into them (see `sort_key` in `splat.wgsl`).
const SORT_KEY_BITS: u32 = 16;
const RECORD_BYTES: u64 = 28;

/// `u32` words per splat holding RGB f16 triples for SH degrees `0..=degree`.
fn sh_words(degree: u32) -> u32 {
    let coeffs = (degree + 1) * (degree + 1);
    (coeffs * 3).div_ceil(2)
}

/// Splats per hash in [`GpuSplats::state_hashes`]: the app's dirty chunks,
/// so its writes cover whole chunks.
const STATE_CHUNK: usize = gw_core::DirtyChunks::CHUNK;

/// Per [`STATE_CHUNK`] splats, a hash of their state without the selected
/// and locked flags.
#[derive(Default)]
struct StateHashes(Vec<u64>);

impl StateHashes {
    /// Rehashes the chunks of `n` splats that `range` covers; returns whether
    /// any of them changed in more than the selected and locked flags. A
    /// range that doesn't cover whole chunks counts as changed: the chunks'
    /// other splats may not have been written yet.
    fn update(
        &mut self,
        n: usize,
        state: &[SplatState],
        layer_of: &[u16],
        range: Range<usize>,
    ) -> bool {
        let aligned = range.start.is_multiple_of(STATE_CHUNK)
            && (range.end.is_multiple_of(STATE_CHUNK) || range.end == n)
            && state.len() >= n
            && layer_of.len() >= n;
        let chunks = n.div_ceil(STATE_CHUNK);
        // Chunks never hashed get a value no hash is likely to match.
        self.0.resize(chunks, u64::MAX);
        let first = range.start / STATE_CHUNK;
        let hashes = &mut self.0[first..range.end.div_ceil(STATE_CHUNK)];
        if !aligned {
            hashes.fill(u64::MAX);
            return true;
        }
        // In parallel: each hash is a long chain of multiplies, which one
        // core works through only one at a time. `reduce`, unlike `any`,
        // doesn't stop early, so every chunk's hash is stored.
        hashes
            .par_iter_mut()
            .enumerate()
            .map(|(k, old)| {
                let chunk = first + k;
                let splats = chunk * STATE_CHUNK..((chunk + 1) * STATE_CHUNK).min(n);
                let hash = state_hash(&state[splats.clone()], &layer_of[splats]);
                let changed = *old != hash;
                *old = hash;
                changed
            })
            .reduce(|| false, |a, b| a || b)
    }
}

/// FNV-1a over the splats' layers and flags, leaving out the flags that
/// don't change what shadow maps see.
fn state_hash(state: &[SplatState], layer_of: &[u16]) -> u64 {
    let ignored = SplatState::SELECTED | SplatState::LOCKED;
    state
        .iter()
        .zip(layer_of)
        .fold(0xcbf2_9ce4_8422_2325, |h, (s, &layer)| {
            let word = u64::from(s.bits() & !ignored.bits()) | (u64::from(layer) << 8);
            (h ^ word).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// Highest SH degree fully present in `sh_rest_count` extra coefficients.
fn sh_degree_of(sh_rest_count: usize) -> u32 {
    match sh_rest_count / 3 {
        15.. => 3,
        8.. => 2,
        3.. => 1,
        _ => 0,
    }
}

/// Largest storage buffer `device` can bind, in bytes.
fn max_buffer_bytes(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size)
}

/// Most splats `device` can hold (the covariance and projected buffers are
/// the limit).
fn max_splats(device: &wgpu::Device) -> usize {
    (max_buffer_bytes(device) / COV_BYTES.max(PROJECTED_BYTES)) as usize
}

/// The SH degree to upload for `capacity` splats: the cloud's, lowered until
/// the SH buffer fits on `device`.
fn sh_degree_for(device: &wgpu::Device, sh_rest_count: usize, capacity: usize) -> u32 {
    let max_bytes = max_buffer_bytes(device);
    let mut degree = sh_degree_of(sh_rest_count);
    while degree > 0 && u64::from(sh_words(degree)) * 4 * capacity as u64 > max_bytes {
        degree -= 1;
    }
    degree
}

/// A storage buffer the splat vertex shader reads.
fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// `splat.wgsl`'s group 0, as `cs_project` and the pipelines drawing the
/// splats themselves (`vs_main`) bind it.
fn splat_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(1),
            storage_entry(2),
            storage_entry(3),
            storage_entry(4),
            storage_entry(5),
            storage_entry(6),
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(8),
        ],
    })
}

/// The main draw's group 0 (`vs_projected`).
fn draw_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat draw layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(3),
            storage_entry(11),
            storage_entry(16),
        ],
    })
}

/// Group 1, the meshes' view depth, and what's bound when there are no
/// meshes.
fn no_occluder(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::BindGroup) {
    let depth_texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("splat occluder layout"),
        entries: &[depth_texture(0), depth_texture(1)],
    });
    let no_occluder_view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("no occluder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("no occluder"),
        layout: &layout,
        entries: &[0, 1].map(|binding| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(&no_occluder_view),
        }),
    });
    (layout, group)
}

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

/// The layer table: storage for most shaders, a uniform for `splat.wgsl`.
fn layers_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("splat layers"),
        size: (MAX_LAYERS * size_of::<LayerGpu>()) as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::UNIFORM
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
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

/// Splits a 1D workgroup count into 2D to respect the 65535-per-dimension limit.
fn dispatch_size(groups: u32) -> (u32, u32) {
    let x = groups.clamp(1, 65535);
    (x, groups.div_ceil(x))
}

/// Splats [`pack_into`] packs at a time (~9 MB at SH degree 3).
const PACK_WINDOW: usize = 1 << 16;

/// Converts splats `start..` of `cloud` to the GPU layout straight into
/// the staging memory `centers`, `covs` and `sh` (as many splats as they
/// hold: 16, [`COV_BYTES`] and `sh_words(sh_degree) * 4` bytes each).
/// Packing everything into `Vec`s for `Queue::write_buffer`, which copies
/// them into staging memory, would hold the packed splats twice: on a big
/// upload, gigabytes. Here only a window of them is held.
fn pack_into(
    cloud: &SplatCloud,
    start: usize,
    sh_degree: u32,
    mut centers: wgpu::WriteOnly<'_, [u8]>,
    mut covs: wgpu::WriteOnly<'_, [u8]>,
    mut sh: wgpu::WriteOnly<'_, [u8]>,
) {
    let halves = sh_words(sh_degree) as usize * 2;
    let n = centers.len() / 16;
    let window = n.min(PACK_WINDOW);
    // Padding halves of SH are never written, so they stay zero.
    let mut packed_centers = vec![[0.0f32; 4]; window];
    let mut packed_covs = vec![[0.0f32; 6]; window];
    let mut packed_sh = vec![0u16; window * halves];
    let chunk = window.div_ceil(rayon::current_num_threads()).max(4096);
    for first in (0..n).step_by(PACK_WINDOW) {
        let len = (n - first).min(PACK_WINDOW);
        let c = &mut packed_centers[..len];
        let v = &mut packed_covs[..len];
        let s = &mut packed_sh[..len * halves];
        c.par_chunks_mut(chunk)
            .zip(v.par_chunks_mut(chunk))
            .zip(s.par_chunks_mut(chunk * halves))
            .enumerate()
            .for_each(|(k, ((c, v), s))| {
                pack_range(cloud, start + first + k * chunk, c, v, s, sh_degree)
            });
        // On this thread: wgpu 30's `WriteOnly` (a `&mut [u8]` that can't be
        // read, for write-combined memory) isn't `Send` for slices.
        let bytes = |per_splat: usize| first * per_splat..(first + len) * per_splat;
        centers
            .slice(bytes(16))
            .copy_from_slice(bytemuck::cast_slice(c));
        covs.slice(bytes(COV_BYTES as usize))
            .copy_from_slice(bytemuck::cast_slice(v));
        sh.slice(bytes(halves * 2))
            .copy_from_slice(bytemuck::cast_slice(s));
    }
}

/// Packs splats `start..start + centers.len()` into the given output slices.
fn pack_range(
    cloud: &SplatCloud,
    start: usize,
    centers: &mut [[f32; 4]],
    covs: &mut [[f32; 6]],
    sh: &mut [u16],
    sh_degree: u32,
) {
    let halves = sh_words(sh_degree) as usize * 2;
    let rest_per_channel = cloud.sh_rest_count / 3;
    let coeffs = ((sh_degree + 1) * (sh_degree + 1)) as usize;
    for (j, (center, cov)) in centers.iter_mut().zip(covs.iter_mut()).enumerate() {
        let i = start + j;
        let [x, y, z] = cloud.positions[i];
        let filter = cloud.filter_3d.as_ref().map_or(0.0, |f| f[i]);
        let (scale, opacity_scale) = apply_filter_3d(cloud.scales[i], filter);
        *center = [x, y, z, sigmoid(cloud.opacities[i]) * opacity_scale];
        *cov = covariance(scale, cloud.rotations[i]);

        let out = &mut sh[j * halves..][..coeffs * 3];
        let rest = &cloud.sh_rest[i * cloud.sh_rest_count..][..cloud.sh_rest_count];
        for c in 0..3 {
            out[c] = half::f16::from_f32(0.5 + SH_C0 * cloud.sh_dc[i][c]).to_bits();
            for k in 1..coeffs {
                // PLY stores f_rest channel-major: all red, then green, then blue.
                let value = rest[c * rest_per_channel + k - 1];
                out[k * 3 + c] = half::f16::from_f32(value).to_bits();
            }
        }
    }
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

/// Bind group entries binding whole buffers. (A function rather than a
/// closure: the entries borrow the buffers, which a closure's signature can't
/// say.)
fn entries<'a>(list: &[(u32, &'a wgpu::Buffer)]) -> Vec<wgpu::BindGroupEntry<'a>> {
    list.iter()
        .map(|&(binding, buffer)| wgpu::BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        })
        .collect()
}

fn make_bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    buffers: &[&wgpu::Buffer],
) -> wgpu::BindGroup {
    let entries: Vec<_> = buffers
        .iter()
        .enumerate()
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

impl SplatRenderer {
    /// Whether `device` can run the splat pipeline. WebGL2 has no storage
    /// buffers or compute shaders; the vertex shader binds 8 storage buffers.
    pub fn is_supported(device: &wgpu::Device) -> bool {
        device.limits().max_storage_buffers_per_shader_stage >= 8
    }

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let source = concat!(
            include_str!("project.wgsl"),
            include_str!("scene/tonemap.wgsl"),
            include_str!("splat.wgsl")
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("splat.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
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
            sky::OCCLUDER_FORMAT,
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

        Self {
            pipeline,
            marked_pipeline,
            surface_pipeline,
            occluder_pipeline,
            sky: sky::SkyPipelines::new(device),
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
        }
    }

    /// Converts `cloud` to the GPU layout and uploads it, in buffers that fit
    /// it exactly. State is all zero; see [`GpuSplats::write_state`].
    ///
    /// If the SH coefficients don't fit in one buffer, lower degrees are kept
    /// and the rest dropped; see [`GpuSplats::sh_degree`].
    pub fn upload(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cloud: &SplatCloud,
    ) -> Result<GpuSplats, UploadError> {
        let n = cloud.len();
        let max_splats = max_splats(device);
        if n > max_splats {
            return Err(UploadError::TooLarge {
                splats: n,
                max_splats,
            });
        }
        let sh_degree = sh_degree_for(device, cloud.sh_rest_count, n);
        let mut splats = self.allocate(device, n as u32, cloud.sh_rest_count, sh_degree);
        splats.set_count(n as u32);
        splats.write_splats(queue, cloud, &[0..n]);
        Ok(splats)
    }

    /// Fits `splats` to `cloud`'s splat count after edits, keeping what is
    /// already uploaded: fewer splats only lowers the count; more reallocates
    /// with some headroom (copying the old contents on the GPU) if they don't
    /// fit. Data and state of added splats are *not* written; the caller
    /// writes them with the other changes.
    ///
    /// Returns `true` if everything was uploaded again instead (the SH layout
    /// changed), in which case the caller must rewrite all of the state.
    pub fn resize(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        splats: &mut GpuSplats,
        cloud: &SplatCloud,
    ) -> Result<bool, UploadError> {
        let n = cloud.len();
        if cloud.sh_rest_count != splats.sh_rest_count {
            *splats = self.upload(device, queue, cloud)?;
            return Ok(true);
        }
        if n <= splats.capacity as usize {
            splats.set_count(n as u32);
            return Ok(false);
        }
        let max_splats = max_splats(device);
        if n > max_splats {
            return Err(UploadError::TooLarge {
                splats: n,
                max_splats,
            });
        }
        // Headroom, so pasting again doesn't reallocate again right away.
        let capacity = (n + n / 4).min(max_splats);
        let sh_degree = sh_degree_for(device, cloud.sh_rest_count, capacity);
        if sh_degree != splats.sh_degree {
            // Bigger buffers would need fewer SH degrees: start over at the
            // exact size instead.
            *splats = self.upload(device, queue, cloud)?;
            return Ok(true);
        }
        // Lower memory peaks on big scenes: old and new buffers both exist
        // while the data is copied, but the working buffers aren't copied,
        // so they go before the new ones are made. wgpu frees a buffer only
        // once the GPU is done with it, so the waits here and after the
        // copy let it free them right away rather than at a later frame,
        // after the added splats' staging memory has been made too. (On the
        // web the waits are no-ops and the browser frees them itself.)
        splats.free_working_buffers();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut grown = self.allocate(device, capacity as u32, cloud.sh_rest_count, sh_degree);
        let old = u64::from(splats.count);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("grow splat buffers"),
        });
        for (from, to, bytes_per_splat) in [
            (&splats.centers, &grown.centers, 16),
            (&splats.covs, &grown.covs, COV_BYTES),
            (&splats.sh, &grown.sh, u64::from(splats.sh_words) * 4),
            (&splats.state, &grown.state, 4),
        ] {
            if old > 0 {
                encoder.copy_buffer_to_buffer(from, 0, to, 0, old * bytes_per_splat);
            }
        }
        // Contact shadows keep showing until they're worked out again
        // (one byte per splat, copied in whole words).
        if old > 0 {
            encoder.copy_buffer_to_buffer(
                &splats.sky_shade,
                0,
                &grown.sky_shade,
                0,
                old.div_ceil(4) * 4,
            );
        }
        grown.sky_strength = splats.sky_strength;
        // Submitted now, so the copies run before the writes of the added
        // splats, which go out with the next submission.
        queue.submit([encoder.finish()]);
        grown.set_count(n as u32);
        *splats = grown;
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        Ok(false)
    }

    /// Creates buffers for up to `capacity` splats, with none drawn yet.
    fn allocate(
        &self,
        device: &wgpu::Device,
        capacity: u32,
        sh_rest_count: usize,
        sh_degree: u32,
    ) -> GpuSplats {
        let words = sh_words(sh_degree);
        let n64 = u64::from(capacity);
        let centers = storage_buffer(device, "splat centers", n64 * 16);
        let covs = storage_buffer(device, "splat covariances", n64 * COV_BYTES);
        let sh = storage_buffer(device, "splat SH", n64 * u64::from(words) * 4);
        let sort = self.sorter.create_buffers(
            device,
            capacity,
            SORT_KEY_BITS,
            wgpu::BufferUsages::empty(),
        );
        // One word per splat: state flags and layer index.
        let state = storage_buffer(device, "splat state", n64 * 4);
        let layers = layers_buffer(device);
        let selection = SelectionBuffers::new(
            device,
            &self.select,
            &centers,
            &covs,
            &state,
            &layers,
            capacity,
        );
        let pick = PickBuffers::new(device, &self.pick, &centers, &covs, &state, &layers);
        let attributes = AttributeBuffers::new(
            device,
            &self.attributes,
            AttributeInputs {
                centers: &centers,
                covs: &covs,
                sh: &sh,
                state: &state,
                layers: &layers,
                hits: &selection.hits,
            },
        );
        let sky_shade = storage_buffer(device, "splat contact shadows", n64.div_ceil(4) * 4);
        let projected = storage_buffer(device, "splat projected", n64 * PROJECTED_BYTES);
        let (groups_x, groups_y) = dispatch_size(capacity.div_ceil(256));
        // Per workgroup a count, then the least and greatest depth keys
        // (`splat.wgsl`), and the frame's two after them.
        let group_counts = storage_buffer(
            device,
            "splat group counts",
            (3 * u64::from(groups_x * groups_y) + 2) * 4,
        );
        let draw_args = draw_args_buffer(device);

        let [
            bind_group,
            project_bind_group,
            offsets_bind_group,
            compact_bind_group,
            draw_bind_group,
        ] = self.pass_bind_groups(
            device,
            &PassBuffers {
                centers: &centers,
                covs: &covs,
                sh: &sh,
                state: &state,
                hits: &selection.hits,
                layers: &layers,
                sky_shade: &sky_shade,
                projected: &projected,
                group_counts: &group_counts,
                draw_args: &draw_args,
                sort: &sort,
            },
        );

        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        GpuSplats {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            sky_shade,
            sky_strength: 0.0,
            sky: None,
            sun: None,
            sky_light: None,
            relight_group: None,
            soft: None,
            relight_list: None,
            count: 0,
            capacity,
            sh_rest_count,
            sh_degree,
            sh_words: words,
            centers,
            covs,
            sh,
            bind_group,
            sort,
            project_bind_group,
            offsets_bind_group,
            compact_bind_group,
            draw_args,
            draw_bind_group,
            projected,
            projected_for: None,
            generation: 0,
            placement: 0,
            state_hashes: StateHashes::default(),
            state,
            layers,
            selection,
            pick,
            attributes,
            values: None,
        }
    }

    /// The bind groups of a [`GpuSplats`]'s passes over `b`: the splat
    /// shader's, then projection's, the list offsets', the list's and the
    /// draw's.
    fn pass_bind_groups(&self, device: &wgpu::Device, b: &PassBuffers<'_>) -> [wgpu::BindGroup; 5] {
        let bind_group = make_bind_group(
            device,
            "splat bind group",
            &self.bind_group_layout,
            &[
                &self.uniforms,
                b.centers,
                b.covs,
                &b.sort.values,
                b.sh,
                b.state,
                b.hits,
                b.layers,
                b.sky_shade,
            ],
        );
        let bind = |label, pipeline: &wgpu::ComputePipeline, list: &[(u32, &wgpu::Buffer)]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries(list),
            })
        };
        let project_bind_group = bind(
            "splat projection",
            &self.project_pipeline,
            &[
                (0, &self.uniforms),
                (1, b.centers),
                (2, b.covs),
                (4, b.sh),
                (5, b.state),
                (6, b.hits),
                (7, b.layers),
                (8, b.sky_shade),
                (9, b.projected),
                (10, b.group_counts),
            ],
        );
        let offsets_bind_group = bind(
            "splat list offsets",
            &self.offsets_pipeline,
            &[
                (0, &self.uniforms),
                (10, b.group_counts),
                (14, &b.sort.len),
                (15, b.draw_args),
            ],
        );
        let compact_bind_group = bind(
            "splat list",
            &self.compact_pipeline,
            &[
                (0, &self.uniforms),
                (10, b.group_counts),
                (11, b.projected),
                (12, &b.sort.keys),
                (13, &b.sort.values),
            ],
        );
        let draw_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat draw"),
            layout: &self.draw_layout,
            entries: &entries(&[
                (0, &self.uniforms),
                (3, &b.sort.values),
                (11, b.projected),
                (16, &b.sort.len),
            ]),
        });
        [
            bind_group,
            project_bind_group,
            offsets_bind_group,
            compact_bind_group,
            draw_bind_group,
        ]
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
        splats.pick.start_readback();
        splats.attributes.start_readback();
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
        // A selection made this frame changes the hits, which the colors show.
        let key = ProjectKey {
            uniforms: bytemuck::bytes_of(&uniforms).to_vec(),
            layers,
            generation: splats.generation,
            colors: frame.colors.clone(),
        };
        if frame.selection.is_none() && splats.projected_for.as_ref() == Some(&key) {
            return;
        }
        splats.projected_for = Some(key);

        self.encode_projection(device, queue, encoder, splats, frame, groups);
        between(encoder);
        self.encode_list(encoder, splats, groups);
        between(encoder);
        self.sorter.encode(encoder, &splats.sort);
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
                    on(p.paint.recolor),
                    0.0,
                ]
            }),
            sky: [splats.sky_strength, 0.0, 0.0, 0.0],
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

    /// Records counting histograms of every attribute over the selectable
    /// splats of `layer` (every layer's for `None`; `gw_core::attributes`), to be read back with
    /// [`GpuSplats::poll_histograms`]. Ignored while the last ones are still
    /// being read back. Call after [`SplatRenderer::prepare`], which writes
    /// the layer table this uses.
    pub fn histograms(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        request: &HistogramRequest,
        layer: Option<u16>,
    ) {
        let layout = splats.layout();
        splats.attributes.encode_histograms(
            queue,
            encoder,
            &self.attributes,
            (request, layer),
            layout,
        );
    }

    /// Records working out `shader`'s value for every splat, to be read back
    /// with [`GpuSplats::poll_values`]. Returns `false` (and records
    /// nothing) while the last values are still being read back. Call after
    /// [`SplatRenderer::prepare`], which writes the layer table this uses.
    pub fn values(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        shader: &ShaderValues,
    ) -> bool {
        if splats.values.is_some() {
            return false;
        }
        if splats.count == 0 {
            // Still checked, so a broken shader says so on an empty scene too.
            let answer = filter::check_values(&shader.source).map(|()| Vec::new());
            splats.values = Some(SplatValues::answered(device, answer));
            return true;
        }
        let mut values = SplatValues::new(device, splats.count);
        let inputs = FilterInputs {
            centers: &splats.centers,
            covs: &splats.covs,
            sh: &splats.sh,
            state: &splats.state,
            layers: &splats.layers,
            output: values.output(),
        };
        let layout = splats.layout();
        match self
            .filters
            .encode_values(device, queue, encoder, shader, inputs, layout)
        {
            Ok(()) => values.copy(encoder),
            Err(e) => values = SplatValues::answered(device, Err(e)),
        }
        splats.values = Some(values);
        true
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
    /// Frees the per-splat buffers that are worked out again each frame or
    /// on first use, ahead of [`SplatRenderer::resize`] replacing these
    /// buffers. They can't be drawn with afterwards.
    ///
    /// The big ones are `destroy`ed rather than dropped: bind groups hold
    /// handles to them too (a `wgpu::Buffer` is reference counted), so
    /// dropping ours alone wouldn't free them.
    fn free_working_buffers(&mut self) {
        self.projected.destroy();
        self.sort.destroy();
        // Made again on first use, as the replacement starts without them.
        self.relight_group = None;
        self.sky = None;
        self.sun = None;
        self.sky_light = None;
        self.soft = None;
        self.relight_list = None;
        self.values = None;
    }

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

    fn set_count(&mut self, count: u32) {
        if count != self.count {
            self.count = count;
            self.moved();
        }
    }

    /// Re-uploads splats `ranges` of `cloud` after edits. The cloud must
    /// have the splat count last given to [`SplatRenderer::resize`].
    pub fn write_splats(
        &mut self,
        queue: &wgpu::Queue,
        cloud: &SplatCloud,
        ranges: &[Range<usize>],
    ) {
        assert_eq!(cloud.len(), self.len(), "splat count changed");
        // Whole u32 words per splat, so offsets and sizes stay 4-byte aligned.
        let sh_bytes = u64::from(self.sh_words) * 4;
        for range in ranges.iter().filter(|r| !r.is_empty()) {
            let (first, n) = (range.start as u64, range.len() as u64);
            // Staging memory, copied into the buffers at the next submit.
            let views = [
                (&self.centers, 16),
                (&self.covs, COV_BYTES),
                (&self.sh, sh_bytes),
            ]
            .map(|(buffer, bytes)| {
                let size = wgpu::BufferSize::new(n * bytes).expect("splats take bytes");
                queue.write_buffer_with(buffer, first * bytes, size)
            });
            let (mut centers, mut covs, mut sh) = match views {
                [Some(centers), Some(covs), Some(sh)] => (centers, covs, sh),
                partial => {
                    // wgpu has told the device's error handler why (out of
                    // memory?). What did get staging memory gets zeros:
                    // invisible splats rather than whatever it held.
                    for mut view in partial.into_iter().flatten() {
                        view.slice(..).fill(0);
                    }
                    log::error!("no staging memory for {n} splats");
                    continue;
                }
            };
            pack_into(
                cloud,
                range.start,
                self.sh_degree,
                centers.slice(..),
                covs.slice(..),
                sh.slice(..),
            );
            self.moved();
        }
    }

    /// Mirrors the document's per-splat state (selection, deletion, ...) and
    /// layer membership for splats `ranges` to the GPU: one word per splat,
    /// flags in the low byte.
    pub fn write_state(
        &mut self,
        queue: &wgpu::Queue,
        state: &[SplatState],
        layer_of: &[u16],
        ranges: &[Range<usize>],
    ) {
        for range in ranges.iter().filter(|r| !r.is_empty()) {
            assert!(range.end <= self.len(), "state beyond the splat count");
            let words: Vec<u32> = state[range.clone()]
                .par_iter()
                .zip(&layer_of[range.clone()])
                .map(|(s, &layer)| u32::from(s.bits()) | (u32::from(layer) << 8))
                .collect();
            queue.write_buffer(
                &self.state,
                range.start as u64 * 4,
                bytemuck::cast_slice(&words),
            );
            // Selected splats may sort differently while a transform is previewed.
            self.changed();
            if self
                .state_hashes
                .update(self.len(), state, layer_of, range.clone())
            {
                self.placement += 1;
            }
        }
    }

    /// The hit bitset of the last finished selection, once it has been read
    /// back (usually a frame or two after it finished). Call every frame.
    pub fn poll_selection(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        self.selection.poll(device)
    }

    /// Once a pick ([`FrameParams::pick`]) has been read back: the view-space
    /// depth of what's seen at that pixel, or `Some(None)` if nothing solid is
    /// there. Call every frame.
    pub fn poll_pick(&mut self, device: &wgpu::Device) -> Option<Option<f32>> {
        self.pick.poll(device)
    }

    /// Whether a pick is still being read back.
    pub fn pick_pending(&self) -> bool {
        self.pick.busy()
    }

    /// The histograms asked for with [`SplatRenderer::histograms`], once
    /// they have been read back. Call every frame.
    pub fn poll_histograms(&mut self, device: &wgpu::Device) -> Option<Histograms> {
        self.attributes.poll(device)
    }

    /// Whether histograms are still being counted or read back.
    pub fn histograms_pending(&self) -> bool {
        self.attributes.busy()
    }

    /// The values asked for with [`SplatRenderer::values`], once they have
    /// been read back: one per splat (NaN for those not asked about), or
    /// why the shader didn't compile. Call every frame.
    pub fn poll_values(&mut self, device: &wgpu::Device) -> Option<Result<Vec<f32>, String>> {
        let answer = self.values.as_mut()?.poll(device, self.count)?;
        self.values = None;
        Some(answer)
    }

    /// Whether values are being worked out or read back.
    pub fn values_pending(&self) -> bool {
        self.values.is_some()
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

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// 3D covariance `R S Sᵀ Rᵀ` (with `s` the linear scales) as its upper
/// triangle: xx, xy, xz, yy, yz, zz.
fn covariance(s: Vec3, rot_wxyz: [f32; 4]) -> [f32; 6] {
    let [w, x, y, z] = rot_wxyz;
    let q = Quat::from_xyzw(x, y, z, w).normalize();
    let q = if q.is_finite() { q } else { Quat::IDENTITY };
    // Scaling the rotation's columns gives M = R S, so M Mᵀ = R S Sᵀ Rᵀ.
    let r = Mat3::from_quat(q);
    let m = Mat3::from_cols(r.x_axis * s.x, r.y_axis * s.y, r.z_axis * s.z);
    let c = m * m.transpose();
    [
        c.x_axis.x, c.y_axis.x, c.z_axis.x, c.y_axis.y, c.z_axis.y, c.z_axis.z,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radix_sort::tests::{device, read_u32s};
    use gw_core::SelectionShape;

    #[test]
    fn covariance_of_axis_aligned_splat() {
        let c = covariance(Vec3::new(1.0, 2.0, 3.0), [1.0, 0.0, 0.0, 0.0]);
        let expected = [1.0, 0.0, 0.0, 4.0, 0.0, 9.0];
        for (a, b) in c.iter().zip(expected) {
            assert!((a - b).abs() < 1e-5, "{c:?}");
        }
    }

    #[test]
    fn covariance_of_rotated_splat() {
        // 90° about Z swaps the x and y extents.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let c = covariance(Vec3::new(2.0, 1.0, 1.0), [h, 0.0, 0.0, h]);
        assert!(
            (c[0] - 1.0).abs() < 1e-5 && (c[3] - 4.0).abs() < 1e-5,
            "{c:?}"
        );
    }

    #[test]
    fn state_hashes_ignore_selecting_and_locking() {
        // Two and a half chunks.
        let n = STATE_CHUNK * 5 / 2;
        let mut state = vec![SplatState::default(); n];
        let mut layer_of = vec![0u16; n];
        let mut hashes = StateHashes::default();
        assert!(hashes.update(n, &state, &layer_of, 0..n), "first write");
        assert!(!hashes.update(n, &state, &layer_of, 0..n), "same state");

        // What the app writes: whole chunks, the last one cut short.
        let last = 2 * STATE_CHUNK..n;
        state[n - 1].set(SplatState::SELECTED, true);
        state[n - 2].set(SplatState::LOCKED, true);
        assert!(!hashes.update(n, &state, &layer_of, last.clone()));
        state[n - 1].set(SplatState::HIDDEN, true);
        assert!(hashes.update(n, &state, &layer_of, last.clone()));
        state[0].set(SplatState::DELETED, true);
        assert!(hashes.update(n, &state, &layer_of, 0..STATE_CHUNK));
        layer_of[STATE_CHUNK] = 1;
        assert!(hashes.update(n, &state, &layer_of, STATE_CHUNK..2 * STATE_CHUNK));

        // Part of a chunk: its other splats may be written later, so it
        // counts as changed, and so does the next whole write of it.
        assert!(hashes.update(n, &state, &layer_of, 1..2));
        assert!(hashes.update(n, &state, &layer_of, 0..STATE_CHUNK));
        assert!(!hashes.update(n, &state, &layer_of, 0..STATE_CHUNK));
    }

    #[test]
    fn sh_layout() {
        assert_eq!(sh_degree_of(0), 0);
        assert_eq!(sh_degree_of(9), 1);
        assert_eq!(sh_degree_of(45), 3);
        assert_eq!(sh_words(0), 2);
        assert_eq!(sh_words(3), 24);
    }

    #[test]
    fn packing_into_staging_memory_matches_packing_each_splat() {
        // More than a window, from an offset, at an SH degree with a padding
        // half (2: 27 halves in 14 words) and one without (3).
        let n = PACK_WINDOW + 1000;
        let start = 7;
        let mut cloud = SplatCloud::with_capacity(start + n, 45);
        for i in 0..start + n {
            let f = i as f32;
            cloud.positions.push([f, -f, 0.5 * f]);
            cloud.scales.push([-1.0, -2.0, f * 1e-5]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(f * 1e-4);
            cloud.sh_dc.push([0.1, 0.2, 0.3]);
            cloud
                .sh_rest
                .extend((0..45).map(|k| k as f32 * 0.01 + f * 1e-6));
        }
        for degree in [2, 3] {
            let halves = sh_words(degree) as usize * 2;
            let mut centers = vec![0u8; n * 16];
            let mut covs = vec![0u8; n * COV_BYTES as usize];
            // Not zero, to see that padding halves are written.
            let mut sh = vec![0xAAu8; n * halves * 2];
            pack_into(
                &cloud,
                start,
                degree,
                wgpu::WriteOnly::from_mut(centers.as_mut_slice()),
                wgpu::WriteOnly::from_mut(covs.as_mut_slice()),
                wgpu::WriteOnly::from_mut(sh.as_mut_slice()),
            );

            let mut want_centers = vec![[0.0f32; 4]; n];
            let mut want_covs = vec![[0.0f32; 6]; n];
            let mut want_sh = vec![0u16; n * halves];
            pack_range(
                &cloud,
                start,
                &mut want_centers,
                &mut want_covs,
                &mut want_sh,
                degree,
            );
            assert!(centers == bytemuck::cast_slice::<_, u8>(&want_centers));
            assert!(covs == bytemuck::cast_slice::<_, u8>(&want_covs));
            assert!(
                sh == bytemuck::cast_slice::<_, u8>(&want_sh),
                "degree {degree}"
            );
        }
    }

    /// Camera at the origin looking down -Z; 90° FOV on a 100 px viewport
    /// puts the point (x, y, -10) at pixel (50 + 5x, 50 - 5y).
    fn test_perspective() -> Mat4 {
        glam::camera::rh::proj::directx::perspective(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 100.0)
    }

    /// Runs one finished selection on the GPU and returns the hit indices.
    #[expect(
        clippy::too_many_arguments,
        reason = "a test helper, taking what a selection pass does"
    )]
    fn select(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        proj: Mat4,
        shape: &gw_core::SelectionShape,
        whole_gaussian: bool,
        mip_filter: bool,
    ) -> Vec<usize> {
        let request = SelectionRequest {
            shape: shape.clone(),
            whole_gaussian,
            depth: DepthLimit::Off,
            begin: true,
            finish: true,
            layer: None,
        };
        select_request(
            device, queue, renderer, splats, proj, request, mip_filter, false,
        )
    }

    /// Runs `request` (which must finish) on the GPU and returns the hit
    /// indices, in the rings view if `rings`.
    #[expect(
        clippy::too_many_arguments,
        reason = "a test helper, taking what a selection pass does"
    )]
    fn select_request(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        proj: Mat4,
        request: SelectionRequest,
        mip_filter: bool,
        rings: bool,
    ) -> Vec<usize> {
        let mut frame = FrameParams {
            view: Mat4::IDENTITY,
            proj,
            viewport_px: [100.0, 100.0],
            max_sh_degree: 0,
            mip_filter,
            selection: Some(request),
            selection_preview: None,
            tint_locked: true,
            layers: vec![LayerParams::default()],
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: true,
            only_selected: false,
            rings,
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
        };
        // Frame 1 selects and copies; frame 2 starts the readback.
        for _ in 0..2 {
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer.prepare(device, queue, &mut encoder, splats, &frame);
            queue.submit([encoder.finish()]);
            frame.selection = None;
        }
        let hits = loop {
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            if let Some(hits) = splats.poll_selection(device) {
                break hits;
            }
        };
        (0..splats.len())
            .filter(|&i| hits[i / 32] & (1 << (i % 32)) != 0)
            .collect()
    }

    #[test]
    fn pick_finds_the_depth_of_what_is_seen() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // On the view axis: a faint splat at depth 3, a solid one at depth 8,
        // another solid one behind it at 12. Off to the side: a solid one at 2.
        let mut cloud = SplatCloud::with_capacity(4, 0);
        for (pos, opacity) in [
            ([0.0, 0.0, -3.0], -3.0),
            ([0.0, 0.0, -8.0], 5.0),
            ([0.0, 0.0, -12.0], 5.0),
            ([2.0, 0.0, -2.0], 5.0),
        ] {
            cloud.positions.push(pos);
            cloud.scales.push([-1.5; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(opacity);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default(); 4], &[0; 4], &[0..4]);
        let pick = |splats: &mut GpuSplats, pixel: [f32; 2]| {
            let mut frame = FrameParams {
                view: Mat4::IDENTITY,
                proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
                viewport_px: [100.0, 100.0],
                max_sh_degree: 0,
                mip_filter: false,
                selection: None,
                selection_preview: None,
                tint_locked: true,
                layers: vec![LayerParams::default()],
                selection_transform: None,
                selection_lattice: None,
                selection_soft: None,
                pick: Some(pixel),
                depth_range: None,
                paint_preview: None,
                tint_selected: true,
                only_selected: false,
                rings: false,
                mesh_occlusion: false,
                exposure: 1.0,
                relight: None,
                split_plane: None,
                colors: None,
            };
            // Frame 1 picks and copies; frame 2 starts the readback.
            for _ in 0..2 {
                let mut encoder = device.create_command_encoder(&Default::default());
                renderer.prepare(&device, &queue, &mut encoder, splats, &frame);
                queue.submit([encoder.finish()]);
                frame.pick = None;
            }
            loop {
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                if let Some(depth) = splats.poll_pick(&device) {
                    break depth;
                }
            }
        };
        let depth = pick(&mut splats, [50.0, 50.0]).expect("something solid");
        assert!((depth - 8.0).abs() < 1e-3, "{depth}");
        // A corner of the view with nothing in it.
        assert_eq!(pick(&mut splats, [2.0, 2.0]), None);
    }

    #[test]
    fn gpu_selection_center_vs_whole_gaussian() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // 0: tiny splat at pixel (50, 50). 1: tiny at (65, 50).
        // 2: big splat at (65, 50), about 5 px sigma, visible out to ~14 px.
        // 3: tiny at (50, 50) but locked, so never selectable.
        let mut cloud = SplatCloud::with_capacity(4, 0);
        for (x, log_scale) in [(0.0, -5.0), (3.0, -5.0), (3.0, 0.0), (0.0, -5.0)] {
            cloud.positions.push([x, 0.0, -10.0]);
            cloud.scales.push([log_scale; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(5.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut state = vec![SplatState::default(); 4];
        state[3].set(SplatState::LOCKED, true);
        splats.write_state(&queue, &state, &[0; 4], &[0..4]);

        let rect = gw_core::SelectionShape::Rect {
            min: [40.0, 40.0],
            max: [55.0, 60.0],
        };
        let proj = test_perspective();
        let mut run = |shape, whole| {
            select(
                &device,
                &queue,
                &renderer,
                &mut splats,
                proj,
                shape,
                whole,
                false,
            )
        };
        assert_eq!(run(&rect, false), [0]);
        // The big splat reaches into the rect; the tiny one at the same spot doesn't.
        assert_eq!(run(&rect, true), [0, 2]);

        let line = gw_core::SelectionShape::Capsule {
            a: [65.0, 30.0],
            b: [65.0, 70.0],
            radius: 1.0,
        };
        assert_eq!(run(&line, false), [1, 2]);
        let near = gw_core::SelectionShape::Capsule {
            a: [75.0, 50.0],
            b: [75.0, 50.0],
            radius: 2.0,
        };
        assert_eq!(run(&near, false), Vec::<usize>::new());
        assert_eq!(run(&near, true), [2]);
    }

    /// An opaque wall of 41 × 41 small splats at depth 5, 1 px apart and a
    /// quarter pixel off the pixel grid (pixel (50 + i, 49 - j) for splat
    /// (i, j), i and j in -20..=20), then: two splats hidden behind it (depth
    /// 8, pixels 50 and 56 across), a faint floater in front (depth 3) and an
    /// opaque splat seen beside it (depth 10).
    fn wall_scene() -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(41 * 41 + 4, 0);
        let mut push = |p: [f32; 3], log_scale: f32, opacity: f32| {
            cloud.positions.push(p);
            cloud.scales.push([log_scale; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(opacity);
            cloud.sh_dc.push([0.0; 3]);
        };
        for i in -20..=20 {
            for j in -20..=20 {
                let (x, y) = (0.1 * i as f32 + 0.025, 0.1 * j as f32 + 0.025);
                push([x, y, -5.0], 0.08f32.ln(), 5.0);
            }
        }
        push([0.0, 0.0, -8.0], 0.05f32.ln(), 5.0);
        push([1.0, 0.0, -8.0], 0.05f32.ln(), 5.0);
        push([0.5, 0.5, -3.0], 0.05f32.ln(), -2.5);
        push([6.0, 0.0, -10.0], 0.2f32.ln(), 5.0);
        cloud
    }

    #[test]
    fn depth_limits_keep_selections_off_what_is_behind() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let cloud = wall_scene();
        let wall = 41 * 41;
        let [behind1, behind2, floater, beside] = [wall, wall + 1, wall + 2, wall + 3];
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let n = cloud.len();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        let mut run = |shape: SelectionShape, depth| {
            let request = SelectionRequest {
                shape,
                whole_gaussian: false,
                depth,
                begin: true,
                finish: true,
                layer: None,
            };
            let proj = test_perspective();
            select_request(
                &device,
                &queue,
                &renderer,
                &mut splats,
                proj,
                request,
                false,
                false,
            )
        };
        let all = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [100.0, 100.0],
        };
        let surface = DepthLimit::Surface { tolerance: 0.05 };

        assert_eq!(run(all.clone(), DepthLimit::Off).len(), n);
        // What's behind the wall is out of reach; the faint floater in front
        // and the splat seen beside the wall aren't.
        let hits = run(all.clone(), surface);
        assert_eq!(hits.len(), n - 2);
        assert!(!hits.contains(&behind1) && !hits.contains(&behind2));
        assert!(hits.contains(&floater) && hits.contains(&beside));
        let range = DepthLimit::Range {
            near: 4.0,
            far: 6.0,
        };
        assert_eq!(run(all, range), (0..wall).collect::<Vec<_>>());

        // The brush on the surface: a ball of 5.5 px (0.55 at depth 5) around
        // the wall's middle. Without a depth limit it also hits the splat
        // behind the wall at that pixel.
        let brush = SelectionShape::Capsule {
            a: [50.0, 50.0],
            b: [50.0, 50.0],
            radius: 5.5,
        };
        let in_ball: Vec<usize> = (0..wall)
            .filter(|&k| {
                let p = cloud.positions[k];
                p[0] * p[0] + p[1] * p[1] <= 0.55 * 0.55
            })
            .collect();
        assert!(in_ball.len() > 50, "{}", in_ball.len());
        assert_eq!(run(brush.clone(), surface), in_ball);
        let hits = run(brush, DepthLimit::Off);
        assert!(hits.contains(&behind1) && hits.len() == in_ball.len() + 1);

        // A lasso around the pixel columns left of 48: the wall's i ≤ -3.
        let lasso = SelectionShape::Lasso(
            vec![[0.0, 0.0], [48.0, 0.0], [48.0, 100.0], [0.0, 100.0]].into(),
        );
        let left: Vec<usize> = (0..wall).filter(|k| k / 41 <= 17).collect();
        assert_eq!(run(lasso.clone(), DepthLimit::Off), left);
        assert_eq!(run(lasso, surface), left);
    }

    /// A brush click over a hole in the surface, whose pixel sees nothing,
    /// takes the surface around the hole within the brush.
    #[test]
    fn surface_brush_over_a_hole_selects_around_it() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // `wall_scene`'s wall (depth 5, 0.1 per pixel) with a hole of 4.5 px
        // around pixel (50, 50), and nothing behind it.
        let mut cloud = SplatCloud::with_capacity(41 * 41, 0);
        for i in -20..=20 {
            for j in -20..=20 {
                let (x, y) = (0.1 * i as f32 + 0.025, 0.1 * j as f32 + 0.025);
                if x * x + y * y < 0.45 * 0.45 {
                    continue;
                }
                cloud.positions.push([x, y, -5.0]);
                cloud.scales.push([0.08f32.ln(); 3]);
                cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
                cloud.opacities.push(5.0);
                cloud.sh_dc.push([0.0; 3]);
            }
        }
        let n = cloud.len();
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(
            &queue,
            &vec![SplatState::default(); n],
            &vec![0; n],
            &[0..n],
        );
        let mut brush = |radius: f32| {
            let request = SelectionRequest {
                shape: SelectionShape::Capsule {
                    a: [50.0, 50.0],
                    b: [50.0, 50.0],
                    radius,
                },
                whole_gaussian: false,
                depth: DepthLimit::Surface { tolerance: 0.05 },
                begin: true,
                finish: true,
                layer: None,
            };
            select_request(
                &device,
                &queue,
                &renderer,
                &mut splats,
                test_perspective(),
                request,
                false,
                false,
            )
        };
        // No surface within a pixel of the click: nothing to select.
        assert_eq!(brush(1.0), Vec::<usize>::new());
        // A brush of 8 px (0.8 at depth 5) reaches the wall around the hole.
        let around: Vec<usize> = (0..n)
            .filter(|&k| {
                let p = cloud.positions[k];
                p[0] * p[0] + p[1] * p[1] <= 0.8 * 0.8
            })
            .collect();
        assert!(around.len() > 20, "{}", around.len());
        assert_eq!(brush(8.0), around);
    }

    #[test]
    fn orthographic_selection_ignores_depth() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // 20 units across 100 px: (x, y, any z) lands at pixel (50 + 5x, 50 - 5y),
        // as at depth 10 in `test_perspective`. 0: tiny splat behind the eye,
        // at (50, 50). 1: big splat far away at (65, 50), still 5 px sigma.
        let mut cloud = SplatCloud::with_capacity(2, 0);
        for (pos, log_scale) in [([0.0, 0.0, 5.0], -5.0), ([3.0, 0.0, -40.0], 0.0)] {
            cloud.positions.push(pos);
            cloud.scales.push([log_scale; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(5.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default(); 2], &[0; 2], &[0..2]);
        let proj =
            glam::camera::rh::proj::directx::orthographic(-10.0, 10.0, -10.0, 10.0, -100.0, 100.0);
        let mut run = |shape, whole| {
            select(
                &device,
                &queue,
                &renderer,
                &mut splats,
                proj,
                shape,
                whole,
                false,
            )
        };
        let rect = gw_core::SelectionShape::Rect {
            min: [40.0, 40.0],
            max: [55.0, 60.0],
        };
        assert_eq!(run(&rect, false), [0]);
        // Only reaches into the rect if it keeps its size at depth 40.
        assert_eq!(run(&rect, true), [0, 1]);
    }

    /// With the Mip-Splatting filter, a far-away (sub-pixel) splat is drawn so
    /// faintly it's invisible, but it must still be selected when its center
    /// is inside the shape: zoomed in, it becomes visible again.
    #[test]
    fn whole_gaussian_selects_faint_splats_by_center() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([0.0, 0.0, -10.0]);
        // ~0.03 px wide; the filter scales its 12 % opacity down to ~0.1 %.
        cloud.scales.push([-6.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(-2.0);
        cloud.sh_dc.push([0.0; 3]);
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
        let rect = gw_core::SelectionShape::Rect {
            min: [40.0, 40.0],
            max: [60.0, 60.0],
        };
        let line = gw_core::SelectionShape::Capsule {
            a: [50.0, 30.0],
            b: [50.0, 70.0],
            radius: 2.0,
        };
        for shape in [rect, line] {
            for (whole, mip) in [(false, true), (true, false), (true, true)] {
                let hits = select(
                    &device,
                    &queue,
                    &renderer,
                    &mut splats,
                    test_perspective(),
                    &shape,
                    whole,
                    mip,
                );
                assert_eq!(hits, [0], "whole {whole}, mip {mip}, {shape:?}");
            }
        }
    }

    #[test]
    fn rings_make_faint_splats_selectable_to_their_edge() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        // σ = 1 at 10 units: 5 px, so its ring is about 14 px from the center.
        // Opacity 0.25 %: too faint to draw, except as a ring.
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        cloud.opacities[0] = -6.0;
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
        let center = gw_core::SelectionShape::Rect {
            min: [45.0, 45.0],
            max: [55.0, 55.0],
        };
        // Over the ring, not the center.
        let ring = gw_core::SelectionShape::Rect {
            min: [60.0, 40.0],
            max: [70.0, 60.0],
        };
        for (shape, whole, rings, hit) in [
            (&center, false, false, false),
            (&center, false, true, true),
            (&ring, true, false, false),
            (&ring, true, true, true),
            (&ring, false, true, false),
        ] {
            let request = SelectionRequest {
                shape: shape.clone(),
                whole_gaussian: whole,
                depth: DepthLimit::Off,
                begin: true,
                finish: true,
                layer: None,
            };
            let proj = test_perspective();
            let hits = select_request(
                &device,
                &queue,
                &renderer,
                &mut splats,
                proj,
                request,
                false,
                rings,
            );
            assert_eq!(
                !hits.is_empty(),
                hit,
                "whole {whole}, rings {rings}, {shape:?}"
            );
        }
    }

    #[test]
    fn a_click_selects_the_splat_seen_or_the_one_behind() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // Along the view axis: a faint splat (5 %) in front of two opaque ones.
        let mut cloud = SplatCloud::with_capacity(3, 0);
        for z in [-5.0, -10.0, -15.0] {
            push_gray_splat(&mut cloud, [0.0, 0.0, z]);
        }
        cloud.opacities[0] = (0.05f32 / 0.95).ln();
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let states = [SplatState::default(); 3];
        splats.write_state(&queue, &states, &[0; 3], &[0..3]);
        let mut click = |behind, rings, depth| {
            let request = SelectionRequest {
                shape: SelectionShape::Click {
                    at: [50.0, 50.0],
                    behind,
                },
                whole_gaussian: false,
                depth,
                begin: true,
                finish: true,
                layer: None,
            };
            let proj = test_perspective();
            select_request(
                &device,
                &queue,
                &renderer,
                &mut splats,
                proj,
                request,
                false,
                rings,
            )
        };
        let surface = DepthLimit::Surface { tolerance: 0.0 };
        // As drawn: the first opaque splat shows most, then the faint one in
        // front of it; the last is hidden behind both.
        assert_eq!(click(0, false, DepthLimit::Off), [1]);
        assert_eq!(click(0, false, surface), [1]);
        assert_eq!(click(1, false, DepthLimit::Off), [0]);
        assert_eq!(click(2, false, DepthLimit::Off), [2]);
        // Rings: front to back, wrapping around.
        assert_eq!(click(0, true, DepthLimit::Off), [0]);
        assert_eq!(click(1, true, DepthLimit::Off), [1]);
        assert_eq!(click(2, true, DepthLimit::Off), [2]);
        assert_eq!(click(3, true, DepthLimit::Off), [0]);
        // A range keeps the others out.
        let range = DepthLimit::Range {
            near: 12.0,
            far: 20.0,
        };
        assert_eq!(click(0, false, range), [2]);
        // Nothing there: nothing selected.
        let request = SelectionRequest {
            shape: SelectionShape::Click {
                at: [2.0, 2.0],
                behind: 0,
            },
            whole_gaussian: false,
            depth: DepthLimit::Off,
            begin: true,
            finish: true,
            layer: None,
        };
        let proj = test_perspective();
        let hits = select_request(
            &device,
            &queue,
            &renderer,
            &mut splats,
            proj,
            request,
            false,
            false,
        );
        assert!(hits.is_empty(), "{hits:?}");
    }

    /// Draws one big splat at the center of a 64 px target and returns the
    /// center pixel, with the splat selected or not.
    fn render_center_pixel(selected: bool) -> Option<[u8; 4]> {
        render_center_pixel_placed(selected, Mat4::IDENTITY, None)
    }

    fn render_center_pixel_placed(
        selected: bool,
        model: Mat4,
        selection_transform: Option<Mat4>,
    ) -> Option<[u8; 4]> {
        let layer = LayerParams {
            model,
            ..Default::default()
        };
        render_center_pixel_layer(selected, layer, selection_transform)
    }

    fn render_center_pixel_layer(
        selected: bool,
        layer: LayerParams,
        selection_transform: Option<Mat4>,
    ) -> Option<[u8; 4]> {
        let (device, queue) = device()?;
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut state = SplatState::default();
        state.set(SplatState::SELECTED, selected);
        splats.write_state(&queue, &[state], &[0], &[0..1]);
        Some(render_center(
            &device,
            &queue,
            &renderer,
            &mut splats,
            layer,
            selection_transform,
        ))
    }

    const TEST_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    /// An opaque, mid-gray splat.
    fn push_gray_splat(cloud: &mut SplatCloud, position: [f32; 3]) {
        cloud.positions.push(position);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(10.0);
        cloud.sh_dc.push([0.0; 3]);
        cloud
            .sh_rest
            .extend(std::iter::repeat_n(0.0, cloud.sh_rest_count));
    }

    /// Renders `splats` with an identity camera looking down -Z, and returns
    /// the center pixel.
    fn render_center(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        layer: LayerParams,
        selection_transform: Option<Mat4>,
    ) -> [u8; 4] {
        let previews = Previews {
            transform: selection_transform,
            ..Default::default()
        };
        render_center_with(device, queue, renderer, splats, layer, previews)
    }

    /// What a frame previews, for [`render_center_with`].
    #[derive(Default)]
    struct Previews {
        /// Moves the selected splats.
        transform: Option<Mat4>,
        /// Bends the selected splats.
        lattice: Option<Lattice>,
        /// A selection stroke in progress: its shape and mode.
        stroke: Option<(SelectionRequest, SelectionMode)>,
        /// Relights the splats.
        relight: Option<Relight>,
        /// Draws rings at the splats' edges.
        rings: bool,
        /// A plugin's colors.
        colors: Option<ShaderColors>,
        /// The SH degree drawn (0 unless set).
        sh_degree: u32,
    }

    /// Side of the image [`render_image`] draws, in pixels.
    const TEST_SIZE: u32 = 64;

    /// [`render_center`], with any of the [`Previews`].
    fn render_center_with(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        layer: LayerParams,
        previews: Previews,
    ) -> [u8; 4] {
        let pixels = render_image(device, queue, renderer, splats, layer, previews);
        let i = ((TEST_SIZE / 2 * TEST_SIZE + TEST_SIZE / 2) * 4) as usize;
        pixels[i..i + 4].try_into().unwrap()
    }

    /// Renders `splats` like [`render_center_with`], and returns the whole
    /// `TEST_SIZE`² image (RGBA, row by row).
    fn render_image(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SplatRenderer,
        splats: &mut GpuSplats,
        layer: LayerParams,
        previews: Previews,
    ) -> Vec<u8> {
        let Previews {
            transform: selection_transform,
            lattice: selection_lattice,
            stroke,
            relight,
            rings,
            colors,
            sh_degree,
        } = previews;
        let format = TEST_FORMAT;
        let size = TEST_SIZE;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let frame = FrameParams {
            view: Mat4::IDENTITY,
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
            viewport_px: [size as f32; 2],
            max_sh_degree: sh_degree,
            mip_filter: false,
            selection_preview: stroke.as_ref().map(|(_, mode)| *mode),
            selection: stroke.map(|(request, _)| request),
            tint_locked: true,
            layers: vec![layer],
            selection_transform,
            selection_lattice,
            selection_soft: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: true,
            only_selected: false,
            rings,
            mesh_occlusion: false,
            exposure: 1.0,
            relight,
            split_plane: None,
            colors,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(device, queue, &mut encoder, splats, &frame);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer.paint(&mut pass, splats, None);
        }
        // Rows of a texture copy must be 256-byte aligned: 64 px * 4 bytes = 256.
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(size * size * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([encoder.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        readback.get_mapped_range(..).unwrap().to_vec()
    }

    #[test]
    fn rings_show_the_edges_of_faint_splats() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        // Opacity 0.25 %: below what a pixel can show anywhere.
        cloud.opacities[0] = -6.0;
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        // The red channel of the middle row.
        let mut middle_row = |rings| {
            let previews = Previews {
                rings,
                ..Default::default()
            };
            let image = render_image(
                &device,
                &queue,
                &renderer,
                &mut splats,
                LayerParams::default(),
                previews,
            );
            let row = (TEST_SIZE / 2 * TEST_SIZE * 4) as usize;
            (0..TEST_SIZE as usize)
                .map(|x| image[row + 4 * x])
                .collect::<Vec<_>>()
        };
        let plain = middle_row(false);
        assert!(plain.iter().all(|&r| r == 0), "{plain:?}");
        let ringed = middle_row(true);
        let mid = TEST_SIZE as usize / 2;
        // σ = 1 at 10 units with a 1 rad field of view is about 5.9 px, so
        // the edge (|local| = 2, 2√2 σ) is about 16.6 px from the center.
        assert_eq!(ringed[mid], 0, "{ringed:?}");
        let (x, &peak) = ringed.iter().enumerate().max_by_key(|&(_, r)| *r).unwrap();
        assert!(peak > 40, "{ringed:?}");
        assert!(
            (13..=18).contains(&x.abs_diff(mid)),
            "ring at {x}: {ringed:?}"
        );
    }

    #[test]
    fn model_matrix_and_selection_preview_move_splats() {
        let away = Mat4::from_translation(Vec3::new(50.0, 0.0, 0.0));
        let (Some(moved), Some(previewed_back), Some(unselected)) = (
            render_center_pixel_placed(false, away, None),
            // The preview transform only applies to selected splats.
            render_center_pixel_placed(true, away, Some(away.inverse())),
            render_center_pixel_placed(false, away, Some(away.inverse())),
        ) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert_eq!(
            moved[..3],
            [0, 0, 0],
            "model matrix should move the splat away"
        );
        assert!(
            previewed_back[0] > 100,
            "preview should bring the selected splat back"
        );
        assert_eq!(
            unselected[..3],
            [0, 0, 0],
            "preview must not move unselected splats"
        );
    }

    /// The center pixel of a flat gray splat facing the camera, relit.
    fn render_relit(relight: Option<Relight>, layer: LayerParams) -> Option<[u8; 4]> {
        let (device, queue) = device()?;
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        // Thin along Z: it faces the camera.
        cloud.scales[0] = [0.0, 0.0, -5.0];
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
        let previews = Previews {
            relight,
            ..Default::default()
        };
        Some(render_center_with(
            &device,
            &queue,
            &renderer,
            &mut splats,
            layer,
            previews,
        ))
    }

    #[test]
    fn relighting_scales_the_diffuse_color_by_the_new_light() {
        use crate::relight::{eval, overcast_sh};
        use crate::scene::ToneMapping;
        use crate::scene::{Lighting, Sun};
        // Tone mapping None unless said otherwise: then relit colors are
        // just the light, sRGB-encoded.
        let lighting = |sun_toward: Option<Vec3>, intensity: f32, tone_mapping| Lighting {
            sun: sun_toward.map(|direction| Sun {
                direction,
                color: Vec3::ONE,
                intensity,
                shadows: false,
            }),
            tone_mapping,
            ..Default::default()
        };
        let sun =
            |direction: Vec3| lighting(Some(direction), std::f32::consts::PI, ToneMapping::None);
        let relight = |l: &Lighting| Some(Relight::new(l, overcast_sh(), 1.0));
        let not_relit = LayerParams {
            relit: false,
            ..Default::default()
        };
        let front = sun(Vec3::Z);
        // About 1.2 in linear light: past white, but not far.
        let bright = lighting(Some(Vec3::Z), 6.5, ToneMapping::None);
        let bright_neutral = lighting(Some(Vec3::Z), 6.5, ToneMapping::Neutral);
        let (Some(plain), Some(overcast), Some(lit), Some(behind), Some(opted_out)) = (
            render_relit(None, LayerParams::default()),
            render_relit(
                relight(&lighting(None, 0.0, ToneMapping::None)),
                LayerParams::default(),
            ),
            render_relit(relight(&front), LayerParams::default()),
            render_relit(relight(&sun(-Vec3::Z)), LayerParams::default()),
            render_relit(relight(&front), not_relit),
        ) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2);
        // The capture's own light gives the capture back.
        assert!(near(plain, overcast), "{plain:?} vs {overcast:?}");
        // The sun behind it lights its back, which isn't seen.
        assert!(near(plain, behind), "{plain:?} vs {behind:?}");
        assert!(near(plain, opted_out), "{plain:?} vs {opted_out:?}");
        // The sun in front adds its light to the sky's, in linear light.
        let decode = |c: f32| ((c + 0.055) / 1.055).powf(2.4);
        let encode = |c: f32| 1.055 * c.min(1.0).powf(1.0 / 2.4) - 0.055;
        let r = relight(&front).unwrap();
        let gain = (eval(&r.sky, Vec3::Z).x + 1.0) / eval(&r.captured, Vec3::Z).x;
        assert!(gain > 2.0, "{gain}");
        // The splat is 99 % opaque over black: 0.5 shows as 0.495.
        let expected = 0.99 * 255.0 * encode(decode(0.5) * gain);
        assert!(
            (f32::from(lit[0]) - expected).abs() < 3.0,
            "{lit:?}, expected {expected}"
        );
        // Tone mapped as meshes are: PBR Neutral takes 0.04 off mid tones...
        let neutral = render_relit(
            relight(&lighting(None, 0.0, ToneMapping::Neutral)),
            LayerParams::default(),
        )
        .unwrap();
        let expected = 0.99 * 255.0 * encode(decode(0.5) - 0.04);
        assert!(
            (f32::from(neutral[0]) - expected).abs() < 3.0,
            "{neutral:?}, expected {expected}"
        );
        // ... and rolls highlights off where None clips them.
        let clipped = render_relit(relight(&bright), LayerParams::default()).unwrap();
        let rolled = render_relit(relight(&bright_neutral), LayerParams::default()).unwrap();
        assert!(clipped[0] >= 250, "{clipped:?}");
        assert!(rolled[0] < clipped[0] - 5, "{rolled:?} vs {clipped:?}");
    }

    /// Relit splats baked (`bake_light`) and shown unrelit look as they
    /// did relit, from the front, at an angle and from behind.
    #[test]
    fn baked_light_looks_as_relit() {
        use crate::relight::overcast_sh;
        use crate::scene::{Lighting, Sun, ToneMapping};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let lighting = Lighting {
            sun: Some(Sun {
                direction: Vec3::new(0.3, 0.5, 1.0).normalize(),
                color: Vec3::new(1.0, 0.9, 0.8),
                intensity: 2.0,
                shadows: false,
            }),
            tone_mapping: ToneMapping::Neutral,
            ..Default::default()
        };
        let relight = Relight::new(&lighting, overcast_sh(), 1.0);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut worst = 0u8;
        let mut report = Vec::new();
        for log_thickness in [-5.0f32, -1.0, 0.0] {
            for degrees in [0.0f32, 30.0, 60.0, 75.0, 105.0, 150.0, 180.0] {
                // A colored splat with some view-dependent color, thin along
                // its Z, turned about Y: at 0° it faces the camera.
                let mut cloud = SplatCloud::with_capacity(1, 45);
                push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
                cloud.scales[0] = [0.0, 0.0, log_thickness];
                let half = degrees.to_radians() / 2.0;
                cloud.rotations[0] = [half.cos(), 0.0, half.sin(), 0.0];
                cloud.sh_dc[0] = [0.4, -0.3, 0.1];
                for (k, r) in cloud.sh_rest.iter_mut().enumerate() {
                    *r = 0.04 * (k as f32 * 1.7).sin();
                }
                let draw = |cloud: &SplatCloud, relight: Option<Relight>| {
                    let mut splats = renderer.upload(&device, &queue, cloud).unwrap();
                    splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
                    let previews = Previews {
                        relight,
                        sh_degree: 3,
                        ..Default::default()
                    };
                    let layer = LayerParams::default();
                    let pixel = render_center_with(
                        &device,
                        &queue,
                        &renderer,
                        &mut splats,
                        layer,
                        previews,
                    );
                    (pixel, splats)
                };
                let (relit, splats) = draw(&cloud, Some(relight));
                let frame = FrameParams {
                    view: Mat4::IDENTITY,
                    proj: Mat4::IDENTITY,
                    viewport_px: [1.0; 2],
                    max_sh_degree: 3,
                    mip_filter: false,
                    selection_preview: None,
                    selection: None,
                    tint_locked: false,
                    layers: vec![LayerParams::default()],
                    selection_transform: None,
                    selection_lattice: None,
                    selection_soft: None,
                    pick: None,
                    depth_range: None,
                    paint_preview: None,
                    tint_selected: false,
                    only_selected: false,
                    rings: false,
                    mesh_occlusion: false,
                    exposure: 1.0,
                    relight: Some(relight),
                    split_plane: None,
                    colors: None,
                };
                let baked = renderer
                    .start_light_bake(&device, &splats, &frame, &[0])
                    .finish(&device, &queue);
                assert_eq!(baked[48], 1.0);
                cloud.sh_dc[0] = [baked[0], baked[1], baked[2]];
                for c in 0..3 {
                    for k in 1..16 {
                        cloud.sh_rest[c * 15 + k - 1] = baked[3 * k + c];
                    }
                }
                let (unrelit, _) = draw(&cloud, None);
                let diff = relit[..3]
                    .iter()
                    .zip(&unrelit[..3])
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                worst = worst.max(diff);
                report.push(format!(
                    "thickness e^{log_thickness} at {degrees}°: relit {relit:?} baked {unrelit:?} (off by {diff})"
                ));
            }
        }
        eprintln!("{}", report.join("\n"));
        // Without sky occlusion the fit weighs both sides alike, and the
        // sun's edge between them costs a few percent.
        assert!(worst <= 10, "{}", report.join("\n"));
    }

    #[test]
    fn layer_visibility_and_color() {
        let hidden = LayerParams {
            visible: false,
            ..Default::default()
        };
        let darker = LayerParams {
            color: Mat3::from_diagonal(Vec3::splat(0.5)),
            ..Default::default()
        };
        let (Some(plain), Some(hidden), Some(darker)) = (
            render_center_pixel_layer(false, LayerParams::default(), None),
            render_center_pixel_layer(false, hidden, None),
            render_center_pixel_layer(false, darker, None),
        ) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        assert_eq!(hidden[..3], [0, 0, 0]);
        let ratio = darker[0] as f32 / plain[0] as f32;
        assert!((ratio - 0.5).abs() < 0.03, "{plain:?} vs {darker:?}");
    }

    #[test]
    fn plugin_colors_replace_the_drawn_color_and_keep_the_selection_tint() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut draw = |selected: bool, colors: Option<ShaderColors>| {
            let mut state = SplatState::default();
            state.set(SplatState::SELECTED, selected);
            splats.write_state(&queue, &[state], &[0], &[0..1]);
            let previews = Previews {
                colors,
                ..Default::default()
            };
            let layer = LayerParams::default();
            render_center_with(&device, &queue, &renderer, &mut splats, layer, previews)
        };
        // param(0): the color, and how much of it.
        let source: std::sync::Arc<str> =
            "fn color(i: u32) -> vec4<f32> { return param(0u); }".into();
        let colors = |c: [f32; 4]| {
            Some(ShaderColors {
                source: source.clone(),
                params: vec![c],
            })
        };
        let plain = draw(false, None);
        let red = draw(false, colors([1.0, 0.0, 0.0, 1.0]));
        assert!(red[0] > 240 && red[1] < 10 && red[2] < 10, "{red:?}");
        let half = draw(false, colors([1.0, 0.0, 0.0, 0.5]));
        assert!(
            half[0] > plain[0] && half[1] < plain[1],
            "{half:?} vs {plain:?}"
        );
        let kept = draw(false, colors([1.0, 0.0, 0.0, 0.0]));
        assert!(
            kept[..3]
                .iter()
                .zip(&plain)
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
        // Blue, but still tinted towards yellow when selected.
        let selected = draw(true, colors([0.0, 0.0, 1.0, 1.0]));
        assert!(
            selected[0] > 120 && selected[0] > selected[2],
            "{selected:?}"
        );
        assert!(renderer.take_filter_error().is_none());

        // One that doesn't compile draws the splats as they are, and says
        // why once, though it's shaded again.
        let broken = Some(ShaderColors {
            source: "fn color(i: u32) -> vec4<f32> { return nope; }".into(),
            params: vec![],
        });
        assert_eq!(draw(false, broken.clone()), plain);
        let error = renderer.take_filter_error().expect("an error");
        assert!(error.contains("nope"), "{error}");
        draw(true, broken);
        assert!(renderer.take_filter_error().is_none());
    }

    #[test]
    fn draws_splats_and_tints_selected_ones() {
        let (Some(plain), Some(selected)) = (render_center_pixel(false), render_center_pixel(true))
        else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // An opaque gray splat covers the center.
        assert!(
            plain[0] > 100 && plain[0] == plain[1] && plain[1] == plain[2],
            "{plain:?}"
        );
        // Selected splats are tinted towards yellow: more red than blue.
        assert!(selected[0] > selected[2] + 50, "{selected:?}");
    }

    #[test]
    fn subtract_and_intersect_strokes_show_what_they_would_drop() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut selected = SplatState::default();
        selected.set(SplatState::SELECTED, true);
        splats.write_state(&queue, &[selected], &[0], &[0..1]);
        // A box in the corner of the 64 px view: it misses the splat, or
        // one over the middle that hits it.
        let stroke = |hit: bool, mode: SelectionMode| {
            let (min, max) = if hit {
                ([24.0, 24.0], [40.0, 40.0])
            } else {
                ([0.0, 0.0], [4.0, 4.0])
            };
            let request = SelectionRequest {
                shape: gw_core::SelectionShape::Rect { min, max },
                whole_gaussian: false,
                depth: DepthLimit::Off,
                begin: true,
                finish: false,
                layer: None,
            };
            Some((request, mode))
        };
        let mut render = |stroke| {
            let layer = LayerParams::default();
            render_center_with(
                &device,
                &queue,
                &renderer,
                &mut splats,
                layer,
                Previews {
                    stroke,
                    ..Default::default()
                },
            )
        };
        let tinted = render(None);
        let kept = render(stroke(true, SelectionMode::Intersect));
        let dropped = render(stroke(false, SelectionMode::Intersect));
        let subtracted = render(stroke(true, SelectionMode::Subtract));
        let replaced = render(stroke(false, SelectionMode::Set));
        // Kept by the intersection: the full selection tint.
        assert_eq!(kept, tinted);
        // Dropped: still warm, but much less than the selection.
        let warmth = |p: [u8; 4]| i32::from(p[0]) - i32::from(p[2]);
        for p in [dropped, subtracted] {
            assert!(
                warmth(p) > 10 && warmth(p) < warmth(tinted) - 30,
                "{p:?} vs {tinted:?}"
            );
        }
        // Set mode doesn't show what it replaces: plain gray.
        assert_eq!(warmth(replaced), 0, "{replaced:?}");
    }

    #[test]
    fn tints_locked_splats_blue() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut locked = SplatState::default();
        locked.set(SplatState::LOCKED, true);
        splats.write_state(&queue, &[locked], &[0], &[0..1]);
        let layer = LayerParams::default();
        let pixel = render_center(&device, &queue, &renderer, &mut splats, layer, None);
        assert!(pixel[2] > pixel[0] + 50, "{pixel:?}");
    }

    #[test]
    fn lattice_preview_bends_only_selected_splats() {
        use gw_core::lattice::Interpolation;
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // The layer moves the splat out of view; a lattice around it, shifted
        // back, brings it into view again, but only if it's selected.
        let away = Vec3::new(50.0, 0.0, 0.0);
        let layer = LayerParams {
            model: Mat4::from_translation(away),
            ..Default::default()
        };
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        for interpolation in Interpolation::ALL {
            let center = away + Vec3::new(0.0, 0.0, -10.0);
            // A turned lattice: its bounds are in its own frame.
            let turn = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.4, 0.9, -0.3);
            let c = turn.inverse() * center;
            let mut lattice = Lattice::around(c, c, turn, [3, 2, 4], interpolation);
            for p in &mut lattice.points {
                *p -= away;
            }
            for selected in [true, false] {
                let mut state = SplatState::default();
                state.set(SplatState::SELECTED, selected);
                splats.write_state(&queue, &[state], &[0], &[0..1]);
                let pixel = render_center_with(
                    &device,
                    &queue,
                    &renderer,
                    &mut splats,
                    layer.clone(),
                    Previews {
                        lattice: Some(lattice.clone()),
                        ..Default::default()
                    },
                );
                if selected {
                    assert!(pixel[0] > 100, "{interpolation:?}: {pixel:?}");
                } else {
                    assert_eq!(pixel[..3], [0, 0, 0], "{interpolation:?}");
                }
            }
        }
    }

    /// Uploads splats along a line and checks the GPU order is back to front.
    #[test]
    fn gpu_sort_orders_back_to_front() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let n = 5000;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            // Scrambled depths along +Z, including negative ones.
            let z = ((i * 7919) % n) as f32 - 1000.0;
            cloud.positions.push([0.0, 0.0, z]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();

        // Camera at the origin looking down +Z (glam's look_to wants a direction).
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y);
        let frame = FrameParams {
            view,
            proj: Mat4::IDENTITY,
            viewport_px: [100.0, 100.0],
            max_sh_degree: 0,
            selection: None,
            selection_preview: None,
            tint_locked: true,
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
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
            mip_filter: false,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(&device, &queue, &mut encoder, &mut splats, &frame);
        queue.submit([encoder.finish()]);

        // All are in view (the identity projection is orthographic).
        let listed = read_u32s(&device, &queue, &splats.sort.len, 1)[0];
        assert_eq!(listed as usize, n, "not all listed");
        let order = read_u32s(&device, &queue, &splats.sort.values, n);
        // Looking down +Z, the view depth is z.
        let depths: Vec<f32> = order
            .iter()
            .map(|&i| cloud.positions[i as usize][2])
            .collect();
        assert!(depths.windows(2).all(|w| w[0] >= w[1]), "not back to front");
        let mut seen = order.clone();
        seen.sort_unstable();
        assert!(seen.iter().copied().eq(0..n as u32), "not a permutation");
    }

    /// In a perspective view, splats whose depths are a factor 1.001 apart,
    /// over 0.5 to 200 units, still sort back to front with the keys fitted
    /// into 16 bits.
    #[test]
    fn perspective_keys_keep_close_depths_apart() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let n = (400.0f32.ln() / 1.001f32.ln()) as usize;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            // Scrambled, so index order isn't depth order.
            let step = (i * 7919) % n;
            let z = 0.5 * 1.001f32.powi(step as i32);
            cloud.positions.push([0.0, 0.0, z]);
            cloud.scales.push([-5.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let frame = FrameParams {
            view: glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y),
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.01, 1000.0),
            viewport_px: [100.0, 100.0],
            max_sh_degree: 0,
            selection: None,
            selection_preview: None,
            tint_locked: true,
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
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
            mip_filter: false,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(&device, &queue, &mut encoder, &mut splats, &frame);
        queue.submit([encoder.finish()]);

        let listed = read_u32s(&device, &queue, &splats.sort.len, 1)[0];
        assert_eq!(listed as usize, n, "not all listed");
        let order = read_u32s(&device, &queue, &splats.sort.values, n);
        let depths: Vec<f32> = order
            .iter()
            .map(|&i| cloud.positions[i as usize][2])
            .collect();
        assert!(depths.windows(2).all(|w| w[0] > w[1]), "not back to front");
    }

    /// A faint splat's triangle, fitted to its opacity, still covers every
    /// pixel the splat shows in: the image is the Gaussian, out to where it
    /// falls under 1/255.
    #[test]
    fn faint_splats_cover_all_they_show() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (opacity, scale, depth) = (0.05f32, 2.0f32, 10.0f32);
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([0.0, 0.0, -depth]);
        cloud.scales.push([scale.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push((opacity / (1.0 - opacity)).ln());
        // White: 0.5 + SH_C0 * dc = 1.
        cloud.sh_dc.push([0.5 / 0.282_094_8; 3]);
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let layer = LayerParams::default();
        let pixels = render_image(
            &device,
            &queue,
            &renderer,
            &mut splats,
            layer,
            Previews::default(),
        );

        // `render_image`'s camera: a 1 rad field of view over TEST_SIZE px.
        let half = TEST_SIZE as f32 / 2.0;
        let px_per_unit = half / 0.5f32.tan() / depth;
        // The splat's variance in px², with the 0.3 px² low-pass dilation.
        let variance = (scale * px_per_unit).powi(2) + 0.3;
        let mut drawn = 0;
        for y in 0..TEST_SIZE {
            for x in 0..TEST_SIZE {
                let dx = x as f32 + 0.5 - half;
                let dy = y as f32 + 0.5 - half;
                let alpha = opacity * (-(dx * dx + dy * dy) / (2.0 * variance)).exp();
                let red = pixels[((y * TEST_SIZE + x) * 4) as usize];
                // Clear of the cut-off, where rounding could go either way.
                if alpha > 1.5 / 255.0 {
                    assert!(red > 0, "({x}, {y}) not drawn, alpha {alpha}");
                    drawn += 1;
                } else if alpha < 0.5 / 255.0 {
                    assert_eq!(red, 0, "({x}, {y}) drawn, alpha {alpha}");
                }
                assert!(
                    (f32::from(red) - alpha * 255.0).abs() < 3.0,
                    "({x}, {y}): {red}, not {}",
                    alpha * 255.0
                );
            }
        }
        // Most of the image: the splat reaches about 26 px from the center.
        assert!(drawn > 1500, "only {drawn} pixels drawn");
    }

    /// With a split plane, the splats beyond it are listed first and those on
    /// the camera's side after, each back to front, and the draw arguments
    /// cover the two runs, drawn from the list's end, whole and in chunks.
    #[test]
    fn split_plane_lists_far_side_first() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let n = 5000;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            // Scrambled depths along +Z, including negative ones.
            let z = ((i * 7919) % n) as f32 - 1000.0;
            cloud.positions.push([0.0, 0.0, z]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();

        // Camera at the origin looking down +Z; the plane is z = 1500.5, its
        // normal facing away from the camera (`prepare` flips it).
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y);
        let plane = 1500.5;
        let frame = FrameParams {
            view,
            proj: Mat4::IDENTITY,
            viewport_px: [100.0, 100.0],
            max_sh_degree: 0,
            selection: None,
            selection_preview: None,
            tint_locked: true,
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
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: Some(Vec4::new(0.0, 0.0, 1.0, -plane)),
            colors: None,
            mip_filter: false,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare(&device, &queue, &mut encoder, &mut splats, &frame);
        queue.submit([encoder.finish()]);

        let order = read_u32s(&device, &queue, &splats.sort.values, n);
        let depths: Vec<f32> = order
            .iter()
            .map(|&i| cloud.positions[i as usize][2])
            .collect();
        let beyond = depths.iter().filter(|&&z| z > plane).count();
        let (far, near) = depths.split_at(beyond);
        assert!(far.iter().all(|&z| z > plane), "near splats among the far");
        assert!(near.iter().all(|&z| z < plane), "far splats among the near");
        for run in [far, near] {
            assert!(run.windows(2).all(|w| w[0] >= w[1]), "not back to front");
        }

        let words = (draw_offset(Some(SplitPart::Front), Some(DRAW_CHUNKS)) / 4) as usize;
        let args = read_u32s(&device, &queue, &splats.draw_args, words);
        let (n, beyond) = (n as u32, beyond as u32);
        let front = n - beyond;
        let draw = |part, chunk| {
            let at = (draw_offset(part, chunk) / 4) as usize;
            <[u32; 4]>::try_from(&args[at..at + 4]).unwrap()
        };
        let parts = [
            (None, 0, n),
            (Some(SplitPart::Beyond), front, beyond),
            (Some(SplitPart::Front), 0, front),
        ];
        for (part, first, count) in parts {
            assert_eq!(draw(part, None), [3 * count, 1, 3 * first, 0], "{part:?}");
            // The chunks follow each other, as near equal as can be.
            let mut next = 3 * first;
            for k in 0..DRAW_CHUNKS {
                let [vertices, instances, start, _] = draw(part, Some(k));
                assert_eq!((instances, start), (1, next), "{part:?} chunk {k}");
                assert!(
                    vertices / 3 >= count / DRAW_CHUNKS as u32
                        && vertices / 3 <= count.div_ceil(DRAW_CHUNKS as u32),
                    "{part:?} chunk {k}: {vertices} vertices of {count} splats"
                );
                next += vertices;
            }
            assert_eq!(next, 3 * (first + count), "{part:?}");
        }
    }

    /// Splats at the same depth are drawn in index order, whatever order the
    /// GPU happened to shade them in, so they don't flicker between frames.
    #[test]
    fn equal_depths_keep_index_order() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // Enough splats for many workgroups, every other one hidden (so the
        // list has gaps), all at one depth.
        let n = 100_000;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            cloud.positions.push([(i % 300) as f32 * 0.001, 0.0, 5.0]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let renderer = SplatRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        let mut state = vec![SplatState::default(); n];
        for s in state.iter_mut().step_by(2) {
            s.set(SplatState::HIDDEN, true);
        }
        splats.write_state(&queue, &state, &vec![0; n], &[0..n]);
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y);
        let mut frame = FrameParams {
            view,
            proj: Mat4::IDENTITY,
            viewport_px: [100.0, 100.0],
            max_sh_degree: 0,
            selection: None,
            selection_preview: None,
            tint_locked: true,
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
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
            colors: None,
            mip_filter: false,
        };
        for exposure in [1.0, 2.0] {
            // A different exposure makes it shade again.
            frame.exposure = exposure;
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer.prepare(&device, &queue, &mut encoder, &mut splats, &frame);
            queue.submit([encoder.finish()]);
            let order = read_u32s(&device, &queue, &splats.sort.values, n / 2);
            let expected: Vec<u32> = (1..n as u32).step_by(2).collect();
            assert!(order == expected, "not in index order");
        }
    }

    #[test]
    fn resize_keeps_uploaded_splats() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let renderer = SplatRenderer::new(&device, TEST_FORMAT);
        let draw = |splats: &mut GpuSplats, shift_x: f32| {
            let layer = LayerParams {
                model: Mat4::from_translation(Vec3::new(shift_x, 0.0, 0.0)),
                ..Default::default()
            };
            render_center(&device, &queue, &renderer, splats, layer, None)[0]
        };
        // One splat off to the side.
        let mut cloud = SplatCloud::with_capacity(1, 0);
        push_gray_splat(&mut cloud, [5.0, 0.0, -10.0]);
        let mut splats = renderer.upload(&device, &queue, &cloud).unwrap();
        splats.write_state(&queue, &[SplatState::default()], &[0], &[0..1]);
        assert_eq!(draw(&mut splats, 0.0), 0);

        // Append one in the middle: the buffers grow.
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        let state = [SplatState::default(); 2];
        assert!(
            !renderer
                .resize(&device, &queue, &mut splats, &cloud)
                .unwrap()
        );
        splats.write_splats(&queue, &cloud, &[1..2]);
        splats.write_state(&queue, &state, &[0, 0], &[1..2]);
        assert_eq!(splats.len(), 2);
        assert!(draw(&mut splats, 0.0) > 50);
        // The first splat was copied over (shifted into the middle here).
        assert!(draw(&mut splats, -5.0) > 50);

        // Undoing the append only lowers the count.
        let capacity = splats.capacity();
        cloud.truncate(1);
        assert!(
            !renderer
                .resize(&device, &queue, &mut splats, &cloud)
                .unwrap()
        );
        assert_eq!((splats.len(), splats.capacity()), (1, capacity));
        assert_eq!(draw(&mut splats, 0.0), 0);
        push_gray_splat(&mut cloud, [0.0, 0.0, -10.0]);
        assert!(
            !renderer
                .resize(&device, &queue, &mut splats, &cloud)
                .unwrap()
        );
        splats.write_splats(&queue, &cloud, &[1..2]);
        splats.write_state(&queue, &state, &[0, 0], &[1..2]);
        assert!(draw(&mut splats, 0.0) > 50);

        // A different SH layout needs a full upload.
        cloud.set_sh_rest_count(9);
        assert!(
            renderer
                .resize(&device, &queue, &mut splats, &cloud)
                .unwrap()
        );
        assert_eq!((splats.len(), splats.sh_degree()), (2, 1));
    }
}
