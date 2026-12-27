//! GPU selection: a compute pass marks splats hit by a screen-space shape in a
//! bitset, which is read back once per stroke so the app can turn it into an
//! undoable command.
//!
//! A click (`SelectionShape::Click`) lists the splats under its pixel instead,
//! and a second pass (`choose`, one workgroup) marks the one seen there. A
//! brush step on the surface has a pass before (`brush_ends`) that finds the
//! surface at its two ends.
//!
//! Two viewport-sized images help: the surface (view depth of the nearest
//! fairly opaque splat per pixel, drawn by `SplatRenderer::prepare` for the
//! Surface depth limit and previews, with the splat it is of beside it) and the
//! lasso's mask (filled on the CPU).

use gw_core::{DepthLimit, SelectionShape, rasterize_polygon};
use gw_gpu::readback::Readback;

use crate::placement::{LatticePoints, LayerGpu, Placement};

/// The WGSL of the selection passes.
pub(crate) const SOURCE: &str = concat!(include_str!("project.wgsl"), include_str!("select.wgsl"));

/// One frame's selection work, part of [`crate::FrameParams`].
#[derive(Debug, Clone)]
pub struct SelectionRequest {
    pub shape: SelectionShape,
    /// Hit splats whose visible footprint touches the shape, not just their center.
    pub whole_gaussian: bool,
    /// How deep the selection reaches.
    pub depth: DepthLimit,
    /// Clear the hit set before adding this shape (start of a stroke, or every
    /// frame for a box being dragged).
    pub begin: bool,
    /// Read the hit set back after this shape; see [`crate::GpuSplats::poll_selection`].
    pub finish: bool,
    /// Read the hits so far back too, while the stroke lasts, for a stroke
    /// whose hits are used before it ends; see
    /// [`crate::GpuSplats::poll_live_selection`].
    pub live: bool,
    /// Only splats of this layer are hit (the active one, where the selection
    /// lies); `None`: any layer's.
    pub layer: Option<u16>,
    /// For a stroke whose hits are recolored: a capsule also gives each splat it hits
    /// a weight, the brush falloff at its center's distance from the
    /// segment, the highest of the stroke's steps. The render shader reads
    /// it ([`SelectionBuffers::hits`]).
    pub falloff: Option<Falloff>,
}

/// How a stroke's capsule weighs the splats it hits
/// ([`SelectionRequest::falloff`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Falloff {
    /// The fraction of `span` the weight stays 1 within, easing to 0 at its
    /// edge.
    pub hardness: f32,
    /// The fraction of the capsule's radius the falloff spans: splats hit
    /// farther out get weight 0.
    pub span: f32,
}

/// Mirrors `SelectParams` in `select.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SelectParams {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    viewport: [f32; 2],
    p0: [f32; 2],
    p1: [f32; 2],
    radius: f32,
    kind: u32,
    whole: u32,
    // Bit 0: Mip-Splatting filter; bit 1: rings view.
    projection: u32,
    count: u32,
    groups_x: u32,
    depth_mode: u32,
    tolerance: f32,
    near: f32,
    far: f32,
    behind: u32,
    // `u32::MAX`: any layer.
    layer: u32,
    // The falloff's hardness, or < 0 to weigh no hits.
    hardness: f32,
    // Where the weights start in `hits`, in words.
    weights: u32,
    span: f32,
    // WGSL aligns `place` to 16 bytes.
    _pad: [u32; 3],
    place: Placement,
    lattice: LatticePoints,
}

/// Most splats a click weighs up at its pixel; beyond them, further ones
/// may be missed. Must match `MAX_CANDIDATES` in `select.wgsl`.
const MAX_CANDIDATES: u64 = 4096;

/// Format of the surface image: view depths.
pub const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Format of the image of the splat each pixel shows (`fs_surface_ids`).
pub(crate) const SURFACE_IDS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
/// Format of the depth buffer that keeps the nearest fragment in the surface pass.
pub const SURFACE_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Mirrors `NO_SURFACE` in `project.wgsl`.
pub const NO_SURFACE: f64 = 3.0e38;

pub(crate) struct SelectPipeline {
    pipeline: wgpu::ComputePipeline,
    /// Picks a click's splat from the candidates `pipeline` listed.
    choose: wgpu::ComputePipeline,
    /// Finds the surface at a brush step's ends, before `pipeline`.
    brush_ends: wgpu::ComputePipeline,
}

impl SelectPipeline {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("select.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let entry = |label, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            pipeline: entry("splat selection", "main"),
            choose: entry("splat click choice", "choose"),
            brush_ends: entry("brush surface ends", "brush_ends"),
        }
    }
}

/// Everything the surface image depends on: while it's unchanged (e.g.
/// during a brush stroke), the image isn't drawn again.
#[derive(Clone, PartialEq)]
pub(crate) struct SurfaceKey {
    pub view: glam::Mat4,
    pub proj: glam::Mat4,
    pub place: Placement,
    pub lattice: LatticePoints,
    pub layers: Vec<LayerGpu>,
    /// `GpuSplats::generation`: bumped whenever splats or their state change.
    pub generation: u64,
}

/// The viewport-sized images the selection shader reads (group 1).
pub(crate) struct SelectTargets {
    pub size: [u32; 2],
    pub surface: wgpu::TextureView,
    pub surface_depth: wgpu::TextureView,
    /// The splat each pixel of the surface shows, as `u32::MAX - index`
    /// (0: none), drawn with it (`PreviewStage::seen`).
    pub ids: wgpu::Texture,
    mask: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    /// The surface alone, for `brush_ends` (its derived layout has only
    /// the bindings it uses).
    ends_bind_group: wgpu::BindGroup,
    /// What the surface image was drawn for; `None` = not drawn yet.
    pub surface_for: Option<SurfaceKey>,
}

impl SelectTargets {
    fn new(device: &wgpu::Device, pipeline: &SelectPipeline, size: [u32; 2]) -> Self {
        let texture = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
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
        use wgpu::TextureUsages as U;
        let surface = texture(
            "selection surface",
            SURFACE_FORMAT,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let surface_depth = texture(
            "selection surface depth",
            SURFACE_DEPTH_FORMAT,
            U::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let ids = texture(
            "selection surface ids",
            SURFACE_IDS_FORMAT,
            U::RENDER_ATTACHMENT | U::COPY_SRC,
        );
        let mask = texture(
            "lasso mask",
            wgpu::TextureFormat::R8Uint,
            U::TEXTURE_BINDING | U::COPY_DST,
        );
        let mask_view = mask.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("selection images"),
            layout: &pipeline.pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&surface),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&mask_view),
                },
            ],
        });
        let ends_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush surface ends image"),
            layout: &pipeline.brush_ends.get_bind_group_layout(1),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&surface),
            }],
        });
        Self {
            size,
            surface,
            surface_depth,
            ids,
            mask,
            bind_group,
            ends_bind_group,
            surface_for: None,
        }
    }
}

/// Per-cloud selection buffers.
pub(crate) struct SelectionBuffers {
    /// Bitset of hit splats, then a byte per splat: its brush weight
    /// ([`SelectionRequest::falloff`]), 0 if not weighed. The render shader
    /// reads both for the live preview; only the bits are read back. After
    /// the weights, from word `colors_at`, a word per splat: the color a
    /// preview moves it toward, as seen, then from `bases_at` its base color
    /// (`splat/preview.wgsl`).
    pub hits: wgpu::Buffer,
    /// Where the weights start in `hits`, in words.
    pub weights_at: u32,
    /// Where the colors seen start in `hits`, in words.
    pub colors_at: u32,
    /// Where the base colors start in `hits`, in words.
    pub bases_at: u32,
    params: wgpu::Buffer,
    /// A click's candidates (`candidates` in `select.wgsl`).
    candidates: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// For `choose`, whose (derived) layout has only the bindings it uses.
    choose_bind_group: wgpu::BindGroup,
    /// For `brush_ends`, likewise.
    ends_bind_group: wgpu::BindGroup,
    /// Made for the viewport size of the first selection, remade when it changes.
    targets: Option<SelectTargets>,
    readback: Readback,
    /// A selection finished with no splats to test: report no hits.
    empty: bool,
    /// The hits so far of a live stroke ([`SelectionRequest::live`]),
    /// apart from `readback` so that the stroke goes on while they're read.
    live: LiveHits,
    live_readback: Readback,
}

/// Where reading a live stroke's hits so far is.
#[derive(Default)]
struct LiveHits {
    /// Counts the strokes begun, to tell this stroke's hits from an
    /// earlier one's still being read.
    stroke: u64,
    /// The stroke the readback in progress is of.
    reading: u64,
    /// The stroke has finished: its hits come from the final readback.
    finished: bool,
    /// Hits were added since the last copy, which waits for the readback
    /// to be free.
    owed: bool,
}

/// Inputs for [`SelectionBuffers::encode`] that come from the frame.
pub(crate) struct SelectFrame<'a> {
    pub view: &'a glam::Mat4,
    pub proj: &'a glam::Mat4,
    pub viewport_px: [f32; 2],
    pub mip: bool,
    /// The rings view ([`crate::FrameParams::rings`]).
    pub rings: bool,
    pub place: Placement,
    pub lattice: &'a LatticePoints,
    /// The splats in the buffers, and the workgroups covering them.
    pub count: u32,
    pub groups: (u32, u32),
}

impl SelectFrame<'_> {
    /// The viewport size in whole pixels, at least 1 × 1.
    pub(crate) fn size(&self) -> [u32; 2] {
        self.viewport_px.map(|v| (v.round() as u32).max(1))
    }
}

impl SelectionBuffers {
    pub(crate) fn new(
        device: &wgpu::Device,
        pipeline: &SelectPipeline,
        centers: &wgpu::Buffer,
        covs: &wgpu::Buffer,
        state: &wgpu::Buffer,
        layers: &wgpu::Buffer,
        count: u32,
    ) -> Self {
        // Must match `brush_weight`, `own_color` and `own_base` in splat.wgsl.
        // The colors are made for every cloud, though only some previews'
        // passes write them: made on the first such stroke, in a buffer of
        // their own, they'd take another binding in the draw passes, and remaking
        // this one would remake every bind group that holds it (the draw
        // passes', the selection's, the attributes', the occluders'). They
        // add 8 bytes a splat to the tens its own buffers take (hundreds
        // with SH).
        let weights_at = count.div_ceil(32).max(1);
        let colors_at = weights_at + count.div_ceil(4);
        let bases_at = colors_at + count;
        let size = u64::from(weights_at) * 4;
        let hits = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("selection hits"),
            size: (u64::from(bases_at) + u64::from(count)) * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("selection params"),
            size: size_of::<SelectParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Count, three words per candidate, then a key per candidate.
        let candidates = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("click candidates"),
            size: (1 + 4 * MAX_CANDIDATES) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The brush step's surface depth at its two ends (`ends`).
        let ends = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("brush surface ends"),
            size: 8,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let entries = [
            &params,
            centers,
            covs,
            state,
            &hits,
            layers,
            &candidates,
            &ends,
        ]
        .into_iter()
        .enumerate()
        .map(|(binding, buffer)| gw_gpu::compute::buffer_entry(binding as u32, buffer))
        .collect::<Vec<_>>();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat selection"),
            layout: &pipeline.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let choose_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat click choice"),
            layout: &pipeline.choose.get_bind_group_layout(0),
            entries: &[0, 4, 6].map(|i| entries[i].clone()),
        });
        let ends_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush surface ends"),
            layout: &pipeline.brush_ends.get_bind_group_layout(0),
            entries: &[0, 7].map(|i| entries[i].clone()),
        });
        Self {
            hits,
            weights_at,
            colors_at,
            bases_at,
            params,
            candidates,
            bind_group,
            choose_bind_group,
            ends_bind_group,
            targets: None,
            readback: Readback::new(device, "selection readback", size),
            empty: false,
            live: LiveHits::default(),
            live_readback: Readback::new(device, "live selection readback", size),
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.empty || self.readback.busy()
    }

    /// The viewport-sized images, made (or remade) for `size`.
    pub(crate) fn targets(
        &mut self,
        device: &wgpu::Device,
        pipeline: &SelectPipeline,
        size: [u32; 2],
    ) -> &mut SelectTargets {
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            if let Some(old) = self.targets.take() {
                crate::target::free_images([&old.surface, &old.surface_depth]);
                old.ids.destroy();
                old.mask.destroy();
            }
            self.targets = Some(SelectTargets::new(device, pipeline, size));
        }
        self.targets.as_mut().expect("made above")
    }

    /// Starts mapping the staging buffer if last frame copied into it. Must run
    /// after that frame's commands were submitted, hence one frame later.
    pub(crate) fn start_readback(&mut self) {
        self.readback.start();
        self.live_readback.start();
    }

    /// Records copying a live stroke's hits so far for reading back, if
    /// steps added some since the last copy and the readback is free.
    pub(crate) fn copy_live(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let live = &mut self.live;
        if live.owed && !live.finished && !self.live_readback.busy() {
            self.live_readback.copy(encoder, &self.hits);
            live.reading = live.stroke;
            live.owed = false;
        }
    }

    /// Makes the next poll report a finished selection without hits (there
    /// are no splats to test).
    pub(crate) fn answer_empty(&mut self) {
        if !self.readback.busy() {
            self.empty = true;
        }
    }

    /// Records one selection dispatch (and the readback copy if `finish`).
    /// With the Surface depth limit, the surface image must have been drawn
    /// into [`SelectionBuffers::targets`] already.
    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &SelectPipeline,
        frame: &SelectFrame<'_>,
        request: &SelectionRequest,
    ) {
        let (count, groups) = (frame.count, frame.groups);
        let targets = self.targets(device, pipeline, frame.size());
        let (p0, p1, radius, kind) = match &request.shape {
            SelectionShape::Rect { min, max } => (*min, *max, 0.0, 0),
            SelectionShape::Click { at, .. } => (*at, *at, 0.0, 3),
            SelectionShape::Capsule { a, b, radius } => (*a, *b, *radius, 1),
            SelectionShape::Lasso(points) => {
                let (min, max) = fill_lasso(queue, targets, points);
                (min, max, 0.0, 2)
            }
            // Filters are evaluated by their own shaders (see `begin`).
            SelectionShape::Attributes(_) | SelectionShape::Shader(_) => return,
        };
        if !self.begin(encoder, request) {
            return;
        }
        let (depth_mode, tolerance, near, far) = match request.depth {
            DepthLimit::Off => (0, 0.0, 0.0, 0.0),
            DepthLimit::Surface { tolerance } => (1, tolerance, 0.0, 0.0),
            DepthLimit::Range { near, far } => (2, 0.0, near, far),
        };
        let params = SelectParams {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            viewport: frame.viewport_px,
            p0,
            p1,
            radius,
            kind,
            whole: request.whole_gaussian as u32,
            projection: frame.mip as u32 | (frame.rings as u32) << 1,
            count,
            groups_x: groups.0,
            depth_mode,
            tolerance,
            near,
            far,
            behind: match request.shape {
                SelectionShape::Click { behind, .. } => behind,
                _ => 0,
            },
            layer: request.layer.map_or(u32::MAX, u32::from),
            hardness: request.falloff.map_or(-1.0, |f| f.hardness),
            weights: self.weights_at,
            span: request.falloff.map_or(1.0, |f| f.span),
            _pad: [0; 3],
            place: frame.place,
            lattice: *frame.lattice,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let click = kind == 3;
        if click {
            // Only the counter: entries past it are ignored.
            encoder.clear_buffer(&self.candidates, 0, Some(4));
        }
        {
            let targets = self.targets.as_ref().expect("made above");
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat selection"),
                timestamp_writes: None,
            });
            if kind == 1 && depth_mode == 1 {
                pass.set_pipeline(&pipeline.brush_ends);
                pass.set_bind_group(0, &self.ends_bind_group, &[]);
                pass.set_bind_group(1, &targets.ends_bind_group, &[]);
                pass.dispatch_workgroups(2, 1, 1);
            }
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_bind_group(1, &targets.bind_group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
            if click {
                pass.set_pipeline(&pipeline.choose);
                pass.set_bind_group(0, &self.choose_bind_group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
        self.end(encoder, request);
    }

    /// Starts recording a selection step: clears the hits if it begins a
    /// stroke. Returns `false` (record nothing) while the previous stroke
    /// is still being read back.
    pub(crate) fn begin(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        request: &SelectionRequest,
    ) -> bool {
        if self.busy() {
            // The app waits for the readback before starting another stroke,
            // so this only drops stray requests.
            log::warn!("selection request ignored: previous readback still pending");
            return false;
        }
        if request.begin {
            encoder.clear_buffer(&self.hits, 0, None);
            self.live.stroke += 1;
            self.live.finished = false;
            self.live.owed = false;
        }
        true
    }

    /// Ends recording a selection step whose hits were added after
    /// [`SelectionBuffers::begin`]: copies them for readback if it finishes the stroke.
    pub(crate) fn end(&mut self, encoder: &mut wgpu::CommandEncoder, request: &SelectionRequest) {
        if request.finish {
            self.readback.copy(encoder, &self.hits);
            self.live.finished = true;
        } else if request.live {
            self.live.owed = true;
            self.copy_live(encoder);
        } else {
            // A step that stops reading hits back drops a copy still owed.
            self.live.owed = false;
        }
    }

    /// Returns the hit bitset once a finished stroke has been read back.
    pub(crate) fn poll(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        if std::mem::take(&mut self.empty) {
            return Some(Vec::new());
        }
        let bytes = self.readback.poll(device)?;
        // Copied: a byte vector isn't necessarily aligned for `u32`.
        Some(bytemuck::pod_collect_to_vec::<u8, u32>(&bytes))
    }

    /// Returns the hits so far of the live stroke in progress, when a copy
    /// of them has been read back; a copy of a stroke that has finished, or
    /// was followed by another, is dropped.
    pub(crate) fn poll_live(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        let bytes = self.live_readback.poll(device)?;
        let live = &self.live;
        (live.reading == live.stroke && !live.finished)
            .then(|| bytemuck::pod_collect_to_vec::<u8, u32>(&bytes))
    }
}

/// Fills the lasso into the mask and returns the pixel bounds it covers
/// (the shader only reads the mask inside them).
fn fill_lasso(
    queue: &wgpu::Queue,
    targets: &SelectTargets,
    points: &[[f32; 2]],
) -> ([f32; 2], [f32; 2]) {
    let [w, h] = targets.size;
    let (mask, bounds) = rasterize_polygon(points, w, h);
    let Some((min, max)) = bounds else {
        // Nothing inside: bounds that hold no point.
        return ([1.0, 1.0], [0.0, 0.0]);
    };
    // Only the rows the lasso covers are written: the bounds keep the shader
    // from reading the stale rest.
    let rows = (min[1] * w) as usize..((max[1] + 1) * w) as usize;
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &targets.mask,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: 0,
                y: min[1],
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        &mask[rows],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: w,
            height: max[1] - min[1] + 1,
            depth_or_array_layers: 1,
        },
    );
    (
        [min[0] as f32, min[1] as f32],
        [max[0] as f32 + 1.0, max[1] as f32 + 1.0],
    )
}
