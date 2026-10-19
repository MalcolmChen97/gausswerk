//! GPU selection: a compute pass marks splats hit by a screen-space shape in a
//! bitset, which is read back once per stroke so the app can turn it into an
//! undoable command.
//!
//! Two viewport-sized images help: the surface (view depth of the nearest
//! fairly opaque splat per pixel, drawn by `SplatRenderer::prepare` for the
//! Surface depth limit) and the lasso's mask (filled on the CPU).

use gw_core::{DepthLimit, SelectionShape};

use crate::placement::{LatticePoints, LayerGpu, Placement};
use crate::readback::Readback;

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
    mip: u32,
    count: u32,
    groups_x: u32,
    depth_mode: u32,
    tolerance: f32,
    near: f32,
    far: f32,
    place: Placement,
    lattice: LatticePoints,
}

/// Format of the surface image: view depths.
pub(crate) const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Format of the depth buffer that keeps the nearest fragment in the surface pass.
pub(crate) const SURFACE_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Mirrors `NO_SURFACE` in `project.wgsl`.
pub(crate) const NO_SURFACE: f64 = 3.0e38;

pub(crate) struct SelectPipeline {
    pipeline: wgpu::ComputePipeline,
}

impl SelectPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let source = concat!(include_str!("project.wgsl"), include_str!("select.wgsl"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("select.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("splat selection"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { pipeline }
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
    mask: wgpu::Texture,
    bind_group: wgpu::BindGroup,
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
        Self {
            size,
            surface,
            surface_depth,
            mask,
            bind_group,
            surface_for: None,
        }
    }
}

/// Per-cloud selection buffers.
pub(crate) struct SelectionBuffers {
    /// Bitset of hit splats; also read by the render shader for the live preview.
    pub hits: wgpu::Buffer,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// Made for the viewport size of the first selection, remade when it changes.
    targets: Option<SelectTargets>,
    readback: Readback,
    /// A selection finished with no splats to test: report no hits.
    empty: bool,
}

/// Inputs for [`SelectionBuffers::encode`] that come from the frame.
pub(crate) struct SelectFrame<'a> {
    pub view: &'a glam::Mat4,
    pub proj: &'a glam::Mat4,
    pub viewport_px: [f32; 2],
    pub mip: bool,
    pub place: Placement,
    pub lattice: &'a LatticePoints,
}

impl SelectFrame<'_> {
    /// The viewport size in whole pixels, at least 1 × 1.
    pub fn size(&self) -> [u32; 2] {
        self.viewport_px.map(|v| (v.round() as u32).max(1))
    }
}

impl SelectionBuffers {
    pub fn new(
        device: &wgpu::Device,
        pipeline: &SelectPipeline,
        centers: &wgpu::Buffer,
        covs: &wgpu::Buffer,
        state: &wgpu::Buffer,
        layers: &wgpu::Buffer,
        count: u32,
    ) -> Self {
        let size = u64::from(count.div_ceil(32).max(1)) * 4;
        let hits = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("selection hits"),
            size,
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
        let entries = [&params, centers, covs, state, &hits, layers]
            .into_iter()
            .enumerate()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: buffer.as_entire_binding(),
            })
            .collect::<Vec<_>>();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat selection"),
            layout: &pipeline.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        Self {
            hits,
            params,
            bind_group,
            targets: None,
            readback: Readback::new(device, "selection readback", size),
            empty: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.empty || self.readback.busy()
    }

    /// The viewport-sized images, made (or remade) for `size`.
    pub fn targets(
        &mut self,
        device: &wgpu::Device,
        pipeline: &SelectPipeline,
        size: [u32; 2],
    ) -> &mut SelectTargets {
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            self.targets = Some(SelectTargets::new(device, pipeline, size));
        }
        self.targets.as_mut().expect("made above")
    }

    /// Starts mapping the staging buffer if last frame copied into it. Must run
    /// after that frame's commands were submitted, hence one frame later.
    pub fn start_readback(&mut self) {
        self.readback.start();
    }

    /// Makes the next poll report a finished selection without hits (there
    /// are no splats to test).
    pub fn answer_empty(&mut self) {
        if !self.readback.busy() {
            self.empty = true;
        }
    }

    /// Records one selection dispatch (and the readback copy if `finish`).
    /// With the Surface depth limit, the surface image must have been drawn
    /// into [`SelectionBuffers::targets`] already.
    #[expect(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &SelectPipeline,
        frame: &SelectFrame<'_>,
        request: &SelectionRequest,
        count: u32,
        groups: (u32, u32),
    ) {
        let targets = self.targets(device, pipeline, frame.size());
        let (p0, p1, radius, kind) = match &request.shape {
            SelectionShape::Rect { min, max } => (*min, *max, 0.0, 0),
            SelectionShape::Capsule { a, b, radius } => (*a, *b, *radius, 1),
            SelectionShape::Lasso(points) => {
                let (min, max) = fill_lasso(queue, targets, points);
                (min, max, 0.0, 2)
            }
            // Filters are evaluated by the attribute shader (see `begin`).
            SelectionShape::Attributes(_) => return,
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
            mip: frame.mip as u32,
            count,
            groups_x: groups.0,
            depth_mode,
            tolerance,
            near,
            far,
            place: frame.place,
            lattice: *frame.lattice,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        {
            let targets = self.targets.as_ref().expect("made above");
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat selection"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_bind_group(1, &targets.bind_group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        self.end(encoder, request);
    }

    /// Starts recording a selection step: clears the hits if it begins a
    /// stroke. Returns `false` (record nothing) while the previous stroke
    /// is still being read back.
    pub fn begin(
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
        }
        true
    }

    /// Ends recording a selection step whose hits were added after
    /// [`SelectionBuffers::begin`]: copies them for readback if it finishes the stroke.
    pub fn end(&mut self, encoder: &mut wgpu::CommandEncoder, request: &SelectionRequest) {
        if request.finish {
            self.readback.copy(encoder, &self.hits);
        }
    }

    /// Returns the hit bitset once a finished stroke has been read back.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        if std::mem::take(&mut self.empty) {
            return Some(Vec::new());
        }
        let bytes = self.readback.poll(device)?;
        // Copied: a byte vector isn't necessarily aligned for `u32`.
        Some(bytemuck::pod_collect_to_vec::<u8, u32>(&bytes))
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

/// The first and last pixel (column, row) of a region.
pub(crate) type PixelBounds = ([u32; 2], [u32; 2]);

/// The pixels of a `w` × `h` image whose centers are inside the closed
/// polygon `points` (even-odd rule): 1 inside, 0 outside, row by row. Also
/// the first and last pixel (column, row) of their bounds, if any is inside.
pub(crate) fn rasterize_polygon(
    points: &[[f32; 2]],
    w: u32,
    h: u32,
) -> (Vec<u8>, Option<PixelBounds>) {
    let mut mask = vec![0u8; (w * h) as usize];
    let (mut min, mut max) = ([u32::MAX; 2], [0u32; 2]);
    let mut crossings = Vec::new();
    for y in 0..h {
        let cy = y as f32 + 0.5;
        crossings.clear();
        // Where each edge crosses the row's center line; half-open in y, so a
        // vertex on the line counts once.
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            if (a[1] <= cy) != (b[1] <= cy) {
                let t = (cy - a[1]) / (b[1] - a[1]);
                crossings.push(a[0] + t * (b[0] - a[0]));
            }
        }
        crossings.sort_by(f32::total_cmp);
        for &[lo, hi] in crossings.as_chunks::<2>().0 {
            // Pixels whose center x + 0.5 lies in [lo, hi).
            let x0 = ((lo - 0.5).ceil().max(0.0) as u32).min(w);
            let x1 = ((hi - 0.5).ceil().max(0.0) as u32).min(w);
            if x0 >= x1 {
                continue;
            }
            let row = (y * w) as usize;
            mask[row + x0 as usize..row + x1 as usize].fill(1);
            min = [min[0].min(x0), min[1].min(y)];
            max = [max[0].max(x1 - 1), max[1].max(y)];
        }
    }
    let bounds = (min[0] != u32::MAX).then_some((min, max));
    (mask, bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_polygons_by_pixel_centers() {
        // Pixels with centers inside [2, 6) × [1, 4).
        let square = [[2.0, 1.0], [6.0, 1.0], [6.0, 4.0], [2.0, 4.0]];
        let (mask, bounds) = rasterize_polygon(&square, 8, 6);
        assert_eq!(bounds, Some(([2, 1], [5, 3])));
        assert_eq!(mask.iter().filter(|&&m| m == 1).count(), 4 * 3);
        assert_eq!((mask[2 * 8 + 2], mask[2 * 8 + 6]), (1, 0));

        // A bow tie: by the even-odd rule, the two triangles left and right
        // of the crossing are inside, the ones above and below aren't.
        let bow = [[0.0, 0.0], [8.0, 8.0], [8.0, 0.0], [0.0, 8.0]];
        let (mask, _) = rasterize_polygon(&bow, 8, 8);
        assert_eq!(&mask[3 * 8..4 * 8], &[1, 1, 1, 0, 1, 1, 1, 1]);
        assert_eq!(mask[4], 0);

        // Too small to hold a pixel center.
        let (_, bounds) = rasterize_polygon(&[[0.1, 0.1], [0.4, 0.1], [0.4, 0.4]], 4, 4);
        assert_eq!(bounds, None);
    }
}
