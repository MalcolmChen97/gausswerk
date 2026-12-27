//! Stamp's preview on the GPU (`stamp.wgsl`, which says how it works): a
//! paint stroke with [`PaintPreview::stamp`] draws each splat it reaches
//! moving toward the colors of the splat seen that far off on screen, as
//! the Paint tool's edit will leave it. The splats it copies from are those
//! the selection's surface image shows at each pixel, copied once per stroke
//! into cells, which are read back when it ends ([`StampCells`]).
//!
//! [`PaintPreview::stamp`]: gw_core::paint::PaintPreview::stamp

use glam::{Mat4, Vec2};
use gw_core::paint::StampCells;
use gw_gpu::compute::{buffer_entries, dispatch_size, max_binding_bytes};
use gw_gpu::readback::{Readback, padded_row};
use gw_render::splat::preview::{self, PreviewStage};

use crate::passes::{own_layout, pipelines};

/// The WGSL of the stamp passes.
pub(crate) fn source() -> String {
    [
        preview::SOURCE,
        include_str!("coefficients.wgsl"),
        include_str!("stamp.wgsl"),
    ]
    .concat()
}

/// Mirrors `StampParams` in `stamp.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct StampParams {
    offset: [f32; 4],
    screen: [u32; 4],
}

/// The stamp passes, made once per renderer.
pub(crate) struct StampPipelines {
    layout: wgpu::BindGroupLayout,
    keep: wgpu::ComputePipeline,
    colors: wgpu::ComputePipeline,
}

impl StampPipelines {
    /// The passes, on the renderer's group 0 (`SplatRenderer::preview_layout`).
    pub(crate) fn new(device: &wgpu::Device, stage: &wgpu::BindGroupLayout) -> Self {
        let layout = own_layout(device, "stamp");
        let entries = ["keep", "colors"];
        let [keep, colors] = pipelines(device, "stamp.wgsl", source(), [stage, &layout], entries);
        Self {
            layout,
            keep,
            colors,
        }
    }
}

/// What a frame stamps: a stroke's offset, and what the sources and the
/// colors seen depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StampFrame {
    /// From a splat to its source, viewport pixels.
    offset: Vec2,
    view: Mat4,
    proj: Mat4,
    viewport_px: [f32; 2],
    /// The SH degree drawn.
    degree: u32,
    only_selected: bool,
    /// The layer whose splats are sources (the one the stroke hits);
    /// `None`: any.
    layer: Option<u16>,
}

/// A stroke's cells (`grid` in `stamp.wgsl`), a pixel of the
/// viewport each.
pub(crate) struct StampGrid {
    grid: wgpu::Buffer,
    /// Cells across and down.
    size: [u32; 2],
    /// Cells a row holds in `grid`: `size[0]` padded as a texture copy's
    /// rows are.
    stride: u32,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// What the cells hold sources for; `None` until filled.
    filled_for: Option<StampFrame>,
}

impl StampGrid {
    /// Cells across the viewport of `stage`; `None` if they don't fit in one
    /// binding, a word per pixel (with WebGPU's default limits, a render
    /// area past about 33M pixels).
    pub(crate) fn new(passes: &StampPipelines, stage: &PreviewStage<'_>) -> Option<Self> {
        let (device, size) = (stage.device, stage.size());
        let stride = padded_row(size[0], 4) / 4;
        let cells = u64::from(stride) * u64::from(size[1]);
        let bytes = (cells + u64::from(stage.hit_words())) * 4;
        if bytes > max_binding_bytes(device) {
            log::warn!("no stamp preview: {size:?} cells don't fit in a binding");
            return None;
        }
        let grid = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stamp cells"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stamp params"),
            size: size_of::<StampParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stamp"),
            layout: &passes.layout,
            entries: &buffer_entries(&[(0, &params), (1, &grid)]),
        });
        Some(Self {
            grid,
            size,
            stride,
            params,
            bind_group,
            filled_for: None,
        })
    }

    /// Whether the cells are for a viewport `size` big.
    pub(crate) fn fits(&self, size: [u32; 2]) -> bool {
        self.size == size
    }

    /// Records this frame's passes for stamping from `offset`, if there's
    /// anything to do: on a frame that took a stroke's step, or that fills
    /// the cells again (a new stroke, or another offset, view or layer) from
    /// the splats seen at each pixel. Returns whether it recorded them.
    pub(crate) fn encode(
        &mut self,
        passes: &StampPipelines,
        stage: &mut PreviewStage<'_>,
        offset: Vec2,
    ) -> bool {
        let frame = stage.frame;
        let step = frame.selection.as_ref();
        let stamp = StampFrame {
            offset,
            view: frame.view,
            proj: frame.proj,
            viewport_px: frame.viewport_px,
            degree: frame.max_sh_degree,
            only_selected: frame.recolor.is_some_and(|r| r.only_selected),
            // A step says which layer the stroke hits; between steps, the
            // last one's.
            layer: match step {
                Some(step) => step.layer,
                None => self.filled_for.and_then(|f| f.layer),
            },
        };
        let fills = step.is_some_and(|s| s.begin) || self.filled_for != Some(stamp);
        if !fills && step.is_none() {
            return false;
        }
        if fills {
            let seen = stage.seen();
            // (Also forgets which splats have colors: the hits' are theirs.)
            stage.encoder.clear_buffer(&self.grid, 0, None);
            stage.encoder.copy_texture_to_buffer(
                seen.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.grid,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(self.stride * 4),
                        rows_per_image: None,
                    },
                },
                seen.size(),
            );
            self.filled_for = Some(stamp);
        }
        let params = StampParams {
            offset: [offset.x, offset.y, 0.0, 0.0],
            screen: [
                self.size[0],
                self.size[1],
                stamp.layer.map_or(u32::MAX, u32::from),
                self.stride,
            ],
        };
        stage
            .queue
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let inputs = stage.inputs();
        let cells = dispatch_size((self.stride * self.size[1]).div_ceil(256));
        let words = dispatch_size(stage.hit_words().div_ceil(256));
        let mut pass = stage
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("stamp"),
                timestamp_writes: None,
            });
        pass.set_bind_group(1, &self.bind_group, &[]);
        if fills {
            pass.set_pipeline(&passes.keep);
            pass.set_bind_group(0, inputs.any(), &[]);
            pass.dispatch_workgroups(cells.0, cells.1, 1);
        }
        // Reads the SH of the splats' sources, wherever those are.
        pass.set_pipeline(&passes.colors);
        for part in inputs.parts() {
            pass.set_bind_group(0, part, &[]);
            pass.dispatch_workgroups(words.0, words.1, 1);
        }
        true
    }

    /// Records reading back the cells' splats, which a finished stroke's
    /// edit copies from.
    pub(crate) fn read_cells(&self, stage: &mut PreviewStage<'_>) -> Option<StampReadback> {
        self.filled_for?;
        let cells = u64::from(self.stride) * u64::from(self.size[1]) * 4;
        let mut readback = Readback::new(stage.device, "stamp cells readback", cells);
        readback.copy_part(stage.encoder, &self.grid, 0, 0, cells);
        Some(StampReadback {
            readback,
            size: self.size,
            stride: self.stride,
        })
    }
}

/// A finished stroke's cells being read back ([`StampGrid::read_cells`]).
pub(crate) struct StampReadback {
    readback: Readback,
    size: [u32; 2],
    /// Cells a row holds in the readback (`StampGrid::stride`).
    stride: u32,
}

impl StampReadback {
    /// Starts mapping, if last frame copied.
    pub(crate) fn start(&mut self) {
        self.readback.start();
    }

    /// Once read back: the cells, or `None` if the readback failed.
    /// `None` while it's under way.
    pub(crate) fn poll(&mut self, device: &wgpu::Device) -> Option<Option<StampCells>> {
        let Some(bytes) = self.readback.poll(device) else {
            return (!self.readback.busy()).then_some(None);
        };
        // The GPU keeps `u32::MAX - index`, 0 for none (`stamp.wgsl`),
        // in rows padded to `stride`.
        let words = bytemuck::pod_collect_to_vec::<u8, u32>(&bytes);
        let splats = words
            .chunks(self.stride as usize)
            .flat_map(|row| &row[..self.size[0] as usize])
            .map(|&v| if v == 0 { u32::MAX } else { u32::MAX - v })
            .collect();
        Some(Some(StampCells {
            size: self.size,
            splats,
            ..Default::default()
        }))
    }
}
