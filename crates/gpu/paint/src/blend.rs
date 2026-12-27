//! Blend's preview on the GPU (`blend.wgsl`, which says how it works): a
//! paint stroke with [`PaintPreview::blend`] draws each splat it reaches
//! moving toward the average of the splats around it, as the Paint tool's
//! edit will leave it. The averages live in a hash table of cells filled
//! as the stroke's hits come in, a frame's new hits at a time.
//!
//! [`PaintPreview::blend`]: gw_core::paint::PaintPreview::blend

use glam::{IVec3, Mat4};
use gw_core::encoding::SH_C0;
use gw_core::paint::BlendCells;
use gw_gpu::compute::{buffer_entries, dispatch_size, max_binding_bytes};
use gw_gpu::readback::Readback;
use gw_render::splat::preview::{self, PreviewStage};

use crate::passes::{own_layout, pipelines};

/// The WGSL of the blend passes.
pub(crate) fn source() -> String {
    [
        preview::SOURCE,
        include_str!("coefficients.wgsl"),
        include_str!("blend.wgsl"),
    ]
    .concat()
}

/// Mirrors `BlendParams` in `blend.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlendParams {
    cell: [f32; 4],
    origin: [i32; 4],
    table: [u32; 4],
}

/// Words before the table's slots (`HEADER` in `blend.wgsl`).
const HEADER_WORDS: u64 = 16;

/// The size a new table aims at; it grows (×4) when it's half full.
const FIRST_BYTES: u64 = 8 << 20;

/// The blend passes, made once per renderer.
pub(crate) struct BlendPipelines {
    layout: wgpu::BindGroupLayout,
    take: wgpu::ComputePipeline,
    reach: wgpu::ComputePipeline,
    stale: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
    colors: wgpu::ComputePipeline,
}

impl BlendPipelines {
    /// The passes, on the renderer's group 0 (`SplatRenderer::preview_layout`).
    pub(crate) fn new(device: &wgpu::Device, stage: &wgpu::BindGroupLayout) -> Self {
        let layout = own_layout(device, "blend");
        let entries = ["take", "reach", "stale", "blur", "colors"];
        let [take, reach, stale, blur, colors] =
            pipelines(device, "blend.wgsl", source(), [stage, &layout], entries);
        Self {
            layout,
            take,
            reach,
            stale,
            blur,
            colors,
        }
    }
}

/// What the table's size depends on besides its slots.
#[derive(Clone, Copy)]
struct Sizes {
    /// SH coefficients per splat.
    coeffs: u32,
    /// Words of hit bits.
    hit_words: u32,
}

impl Sizes {
    fn of(stage: &PreviewStage<'_>) -> Self {
        Self {
            coeffs: (stage.sh_degree() + 1).pow(2),
            hit_words: stage.hit_words(),
        }
    }

    /// Floats a cell sums: opacity, and three per SH coefficient.
    fn width(self) -> u64 {
        1 + 3 * u64::from(self.coeffs)
    }

    /// The table's size in bytes with `slots` slots.
    fn bytes(self, slots: u32) -> u64 {
        let per_slot = 4 + 2 * self.width();
        (HEADER_WORDS + per_slot * u64::from(slots) + 2 * u64::from(self.hit_words)) * 4
    }
}

/// What a frame blends: a stroke's blend radius, and what the colors seen
/// depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlendFrame {
    /// World units.
    radius: f32,
    view: Mat4,
    proj: Mat4,
    /// The SH degree drawn.
    degree: u32,
    only_selected: bool,
}

/// A stroke's blend table (`grid` in `blend.wgsl`).
pub(crate) struct BlendGrid {
    grid: wgpu::Buffer,
    slots: u32,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// The header (slots in use, full), read back to tell when to grow.
    readback: Readback,
    /// What the table holds averages for; `None` until filled.
    filled_for: Option<(BlendFrame, IVec3)>,
    /// This frame's number, which marks the cells blurred in it.
    frame: u32,
}

/// A finished stroke's table being read back: its header, keys and
/// blurred sums ([`BlendGrid::read_cells`]).
pub(crate) struct CellsReadback {
    readback: Readback,
    slots: u32,
    /// SH coefficients a cell sums, three floats each.
    coeffs: u32,
    origin: IVec3,
    cell: f32,
}

impl CellsReadback {
    /// Starts mapping, if last frame copied.
    pub(crate) fn start(&mut self) {
        self.readback.start();
    }

    /// Once read back: the cells, or `None` if the table had no room for
    /// all of them (or the readback failed). `None` while it's under way.
    pub(crate) fn poll(&mut self, device: &wgpu::Device) -> Option<Option<BlendCells>> {
        match self.readback.poll(device) {
            Some(bytes) => Some(self.cells(&bytemuck::pod_collect_to_vec::<u8, u32>(&bytes))),
            None => (!self.readback.busy()).then_some(None),
        }
    }

    /// The cells in `words` (header, keys, blurred sums), with their sums
    /// as `SplatCloud` holds coefficients: the base color's as SH, the rest
    /// a channel at a time (the GPU's three floats per coefficient).
    fn cells(&self, words: &[u32]) -> Option<BlendCells> {
        let header = HEADER_WORDS as usize;
        if words[1] != 0 {
            return None;
        }
        let slots = self.slots as usize;
        let coeffs = self.coeffs as usize;
        let width = 1 + 3 * coeffs;
        let (keys, blurred) = words[header..].split_at(2 * slots);
        let rest = 3 * (coeffs - 1);
        let mut out = BlendCells {
            cell: self.cell,
            sh_rest_count: rest,
            ..Default::default()
        };
        for (key, sums) in keys
            .as_chunks::<2>()
            .0
            .iter()
            .zip(blurred.chunks_exact(width))
        {
            if key[0] == 0 {
                continue;
            }
            out.cells.push(key_cell(key[0], key[1]) + self.origin);
            let sums: Vec<f32> = sums.iter().map(|&w| f32::from_bits(w)).collect();
            // The GPU holds coefficient 0 as the base color (`upload.rs`).
            let alpha = sums[0];
            out.sums.push(alpha);
            out.sums
                .extend(sums[1..4].iter().map(|c| (c - 0.5 * alpha) / SH_C0));
            for channel in 0..3 {
                out.sums
                    .extend((1..coeffs).map(|k| sums[1 + 3 * k + channel]));
            }
        }
        Some(out)
    }
}

/// The cell a key (`cell_key` in `blend.wgsl`) stands for, from the origin.
fn key_cell(a: u32, b: u32) -> IVec3 {
    let (a, b) = (a & 0x7fff_ffff, b & 0x7fff_ffff);
    let x = (b & 0x1f_ffff) as i32 - (1 << 20);
    let y = ((b >> 21) | ((a & 1023) << 10)) as i32 - (1 << 19);
    let z = (a >> 10) as i32 - (1 << 20);
    IVec3::new(x, y, z)
}

impl BlendGrid {
    /// A table with `slots` slots (a power of two), or fewer if that much
    /// doesn't fit in a binding.
    fn new(passes: &BlendPipelines, stage: &PreviewStage<'_>, slots: u32) -> Self {
        let (device, sizes) = (stage.device, Sizes::of(stage));
        let max = max_binding_bytes(device);
        let mut slots = slots.max(256);
        while slots > 256 && sizes.bytes(slots) > max {
            slots /= 2;
        }
        let grid = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blend table"),
            size: sizes.bytes(slots),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blend params"),
            size: size_of::<BlendParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blend"),
            layout: &passes.layout,
            entries: &buffer_entries(&[(0, &params), (1, &grid)]),
        });
        Self {
            grid,
            slots,
            params,
            bind_group,
            readback: Readback::new(device, "blend table header", HEADER_WORDS * 4),
            filled_for: None,
            frame: 0,
        }
    }

    /// A first table for the splats of `stage`.
    pub(crate) fn first(passes: &BlendPipelines, stage: &PreviewStage<'_>) -> Self {
        let sizes = Sizes::of(stage);
        let per_slot = sizes.bytes(1) - sizes.bytes(0);
        let slots = (FIRST_BYTES / per_slot).max(256) as u32;
        Self::new(passes, stage, 1 << slots.ilog2())
    }

    /// Starts reading the header back, if last frame copied it.
    pub(crate) fn start_readback(&mut self) {
        self.readback.start();
    }

    /// Records this frame's passes for blending over `radius`, if there's
    /// anything to do: on a frame that took a stroke's step, or that starts
    /// the table over (a new stroke, or another radius or view). Returns
    /// whether it recorded them. May replace `self` with a bigger table,
    /// which starts over.
    pub(crate) fn encode(
        &mut self,
        passes: &BlendPipelines,
        stage: &mut PreviewStage<'_>,
        radius: f32,
    ) -> bool {
        let (sizes, frame) = (Sizes::of(stage), stage.frame);
        if let Some(header) = self.readback.poll(stage.device) {
            let words: &[u32] = &bytemuck::pod_collect_to_vec::<u8, u32>(&header);
            let (used, full) = (words[0], words[1] != 0);
            if (full || used > self.slots / 2)
                && sizes.bytes(self.slots * 4) <= max_binding_bytes(stage.device)
            {
                *self = Self::new(passes, stage, self.slots * 4);
            }
        }
        let blend = BlendFrame {
            radius,
            view: frame.view,
            proj: frame.proj,
            degree: frame.max_sh_degree,
            only_selected: frame.recolor.is_some_and(|r| r.only_selected),
        };
        let step = frame.selection.as_ref();
        let cell = radius / BlendCells::CELLS_PER_RADIUS;
        // Keys count cells from the camera's, so they reach far enough.
        let eye = blend.view.inverse().w_axis.truncate();
        let origin = (eye / cell).floor().as_ivec3();
        let starts_over =
            step.is_some_and(|s| s.begin) || self.filled_for.is_none_or(|(f, _)| f != blend);
        if !starts_over && step.is_none() {
            return false;
        }
        if starts_over {
            stage.encoder.clear_buffer(&self.grid, 0, None);
            self.filled_for = Some((blend, origin));
        }
        let origin = self.filled_for.map_or(origin, |(_, o)| o);
        // Never 0: a cell's frame number is 0 until it's blurred.
        self.frame = self.frame.wrapping_add(1).max(1);
        let params = BlendParams {
            cell: [cell, 0.0, 0.0, 0.0],
            origin: origin.extend(0).to_array(),
            table: [self.slots, self.frame, 0, 0],
        };
        stage
            .queue
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let inputs = stage.inputs();
        let words = dispatch_size(sizes.hit_words.div_ceil(256));
        let slots = dispatch_size(self.slots.div_ceil(256));
        {
            let mut pass = stage
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("blend"),
                    timestamp_writes: None,
                });
            pass.set_bind_group(1, &self.bind_group, &[]);
            // The one that reads the splats' SH. The rest go with any part.
            pass.set_pipeline(&passes.take);
            for part in inputs.parts() {
                pass.set_bind_group(0, part, &[]);
                pass.dispatch_workgroups(words.0, words.1, 1);
            }
            for (pipeline, (x, y)) in [
                (&passes.reach, words),
                (&passes.stale, slots),
                (&passes.blur, slots),
                (&passes.colors, words),
            ] {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(x, y, 1);
            }
        }
        if !self.readback.busy() {
            self.readback.copy(stage.encoder, &self.grid);
        }
        true
    }

    /// Records reading back the table as the passes this frame left it: a
    /// finished stroke's, which its edit takes the averages from.
    pub(crate) fn read_cells(&self, stage: &mut PreviewStage<'_>) -> Option<CellsReadback> {
        let (blend, origin) = self.filled_for?;
        let sizes = Sizes::of(stage);
        let slots = u64::from(self.slots);
        let width = sizes.width();
        let keys = (HEADER_WORDS + 2 * slots) * 4;
        let sums = width * slots * 4;
        let mut readback = Readback::new(stage.device, "blend cells readback", keys + sums);
        readback.copy_part(stage.encoder, &self.grid, 0, 0, keys);
        let blurred = (HEADER_WORDS + (4 + width) * slots) * 4;
        readback.copy_part(stage.encoder, &self.grid, blurred, keys, sums);
        Some(CellsReadback {
            readback,
            slots: self.slots,
            coeffs: sizes.coeffs,
            origin,
            cell: blend.radius / BlendCells::CELLS_PER_RADIUS,
        })
    }
}
