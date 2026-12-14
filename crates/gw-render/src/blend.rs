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

use crate::compute::{buffer_entry, dispatch_size, max_binding_bytes};
use crate::readback::Readback;

/// The WGSL of the blend passes.
pub(crate) const SOURCE: &str = concat!(
    include_str!("project.wgsl"),
    include_str!("paint_preview.wgsl"),
    include_str!("blend.wgsl")
);

/// Mirrors `PreviewParams` in `paint_preview.wgsl`, which Blend's and
/// Stamp's passes share (as they do their bind group's layout).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct PreviewParams {
    pub(crate) view: [[f32; 4]; 4],
    pub(crate) proj: [[f32; 4]; 4],
    pub(crate) eye: [f32; 4],
    pub(crate) cell: [f32; 4],
    pub(crate) origin: [i32; 4],
    pub(crate) splats: [u32; 4],
    pub(crate) table: [u32; 4],
    pub(crate) hits_at: [u32; 4],
    pub(crate) stamp: [f32; 4],
    pub(crate) screen: [u32; 4],
}

impl PreviewParams {
    /// What both previews' passes read: the camera, the splats and where
    /// `hits`'s parts are.
    pub(crate) fn new(
        inputs: &PreviewInputs<'_>,
        view: Mat4,
        proj: Mat4,
        degree: u32,
        only_selected: bool,
    ) -> Self {
        let [weights, colors, bases] = inputs.hits_at;
        Self {
            view: view.to_cols_array_2d(),
            proj: proj.to_cols_array_2d(),
            eye: view.inverse().w_axis.to_array(),
            cell: [0.0; 4],
            origin: [0; 4],
            splats: [
                inputs.count,
                inputs.sh_words,
                (inputs.sh_degree + 1).pow(2),
                degree.min(inputs.sh_degree),
            ],
            table: [0, 0, 0, only_selected as u32],
            hits_at: [weights, colors, bases, inputs.hit_words()],
            stamp: [0.0; 4],
            screen: [0; 4],
        }
    }
}

/// Words before the table's slots (`HEADER` in `blend.wgsl`).
const HEADER_WORDS: u64 = 16;

/// Cells across the blend radius (`CELLS_PER_RADIUS` in the Paint plugin).
const CELLS_PER_RADIUS: f32 = 4.0;

/// The size a new table aims at; it grows (×4) when it's half full.
const FIRST_BYTES: u64 = 8 << 20;

/// The blend passes, made once per renderer.
pub(crate) struct BlendPipelines {
    /// Stamp's passes bind the same.
    pub(crate) layout: wgpu::BindGroupLayout,
    take: wgpu::ComputePipeline,
    reach: wgpu::ComputePipeline,
    stale: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
    colors: wgpu::ComputePipeline,
}

impl BlendPipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blend.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let storage = |read_only| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let uniform = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blend"),
            entries: &[
                entry(0, uniform),
                entry(1, storage(true)),
                entry(2, storage(true)),
                entry(3, storage(true)),
                entry(4, storage(true)),
                entry(5, storage(false)),
                entry(6, storage(false)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blend"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pass = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            take: pass("take"),
            reach: pass("reach"),
            stale: pass("stale"),
            blur: pass("blur"),
            colors: pass("colors"),
            layout,
        }
    }
}

/// The buffers the paint previews' passes read and write, and the splats
/// in them.
pub(crate) struct PreviewInputs<'a> {
    pub layers: &'a wgpu::Buffer,
    pub centers: &'a wgpu::Buffer,
    pub sh: &'a wgpu::Buffer,
    pub state: &'a wgpu::Buffer,
    pub hits: &'a wgpu::Buffer,
    pub count: u32,
    /// Splats the buffers have room for.
    pub capacity: u32,
    pub sh_words: u32,
    pub sh_degree: u32,
    /// Where `hits`'s weights, colors seen and base colors start, in words.
    pub hits_at: [u32; 3],
}

impl PreviewInputs<'_> {
    /// Floats a cell sums: opacity, and three per SH coefficient.
    fn width(&self) -> u64 {
        1 + 3 * u64::from((self.sh_degree + 1).pow(2))
    }

    /// Words of hit bits.
    pub(crate) fn hit_words(&self) -> u32 {
        self.capacity.div_ceil(32).max(1)
    }

    /// The table's size in bytes with `slots` slots.
    fn bytes(&self, slots: u32) -> u64 {
        let per_slot = 4 + 2 * self.width();
        (HEADER_WORDS + per_slot * u64::from(slots) + 2 * u64::from(self.hit_words())) * 4
    }
}

/// What a frame blends: a stroke's blend radius, and what the colors seen
/// depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlendFrame {
    /// World units.
    pub radius: f32,
    pub view: Mat4,
    pub proj: Mat4,
    /// The SH degree drawn.
    pub degree: u32,
    pub only_selected: bool,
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
    /// A table for `inputs` with `slots` slots (a power of two), or fewer
    /// if that much doesn't fit in a binding.
    fn new(
        device: &wgpu::Device,
        pipelines: &BlendPipelines,
        inputs: &PreviewInputs<'_>,
        slots: u32,
    ) -> Self {
        let max = max_binding_bytes(device);
        let mut slots = slots.max(256);
        while slots > 256 && inputs.bytes(slots) > max {
            slots /= 2;
        }
        let grid = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blend table"),
            size: inputs.bytes(slots),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blend params"),
            size: size_of::<PreviewParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blend"),
            layout: &pipelines.layout,
            entries: &[
                buffer_entry(0, &params),
                buffer_entry(1, inputs.layers),
                buffer_entry(2, inputs.centers),
                buffer_entry(3, inputs.sh),
                buffer_entry(4, inputs.state),
                buffer_entry(5, inputs.hits),
                buffer_entry(6, &grid),
            ],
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

    /// A first table for `inputs`.
    pub(crate) fn first(
        device: &wgpu::Device,
        pipelines: &BlendPipelines,
        inputs: &PreviewInputs<'_>,
    ) -> Self {
        let per_slot = inputs.bytes(1) - inputs.bytes(0);
        let slots = (FIRST_BYTES / per_slot).max(256) as u32;
        Self::new(device, pipelines, inputs, 1 << slots.ilog2())
    }

    /// Starts reading the header back, if last frame copied it.
    pub(crate) fn start_readback(&mut self) {
        self.readback.start();
    }

    /// Records this frame's blend passes, if there's anything to do: on a
    /// frame that took a stroke's step (`stepped`), or that starts the
    /// table over (a new stroke, `begin`, or another radius or view).
    /// Returns whether it recorded them. May replace `self` with a bigger
    /// table, which starts over.
    #[expect(
        clippy::too_many_arguments,
        reason = "the GPU handles, the splats' buffers and the frame's blend"
    )]
    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &BlendPipelines,
        inputs: &PreviewInputs<'_>,
        blend: BlendFrame,
        stepped: bool,
        begin: bool,
    ) -> bool {
        if let Some(header) = self.readback.poll(device) {
            let words: &[u32] = &bytemuck::pod_collect_to_vec::<u8, u32>(&header);
            let (used, full) = (words[0], words[1] != 0);
            if (full || used > self.slots / 2)
                && inputs.bytes(self.slots * 4) <= max_binding_bytes(device)
            {
                *self = Self::new(device, pipelines, inputs, self.slots * 4);
            }
        }
        let cell = blend.radius / CELLS_PER_RADIUS;
        // Keys count cells from the camera's, so they reach far enough.
        let eye = blend.view.inverse().w_axis.truncate();
        let origin = (eye / cell).floor().as_ivec3();
        let starts_over = begin || self.filled_for.is_none_or(|(f, _)| f != blend);
        if !starts_over && !stepped {
            return false;
        }
        if starts_over {
            encoder.clear_buffer(&self.grid, 0, None);
            self.filled_for = Some((blend, origin));
        }
        let origin = self.filled_for.map_or(origin, |(_, o)| o);
        // Never 0: a cell's frame number is 0 until it's blurred.
        self.frame = self.frame.wrapping_add(1).max(1);
        let params = PreviewParams {
            cell: [cell, 0.0, 0.0, 0.0],
            origin: origin.extend(0).to_array(),
            table: [self.slots, 0, self.frame, blend.only_selected as u32],
            ..PreviewParams::new(
                inputs,
                blend.view,
                blend.proj,
                blend.degree,
                blend.only_selected,
            )
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let words = dispatch_size(inputs.hit_words().div_ceil(256));
        let slots = dispatch_size(self.slots.div_ceil(256));
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("blend"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            for (pipeline, (x, y)) in [
                (&pipelines.take, words),
                (&pipelines.reach, words),
                (&pipelines.stale, slots),
                (&pipelines.blur, slots),
                (&pipelines.colors, words),
            ] {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(x, y, 1);
            }
        }
        if !self.readback.busy() {
            self.readback.copy(encoder, &self.grid);
        }
        true
    }

    /// Records reading back the table as the passes this frame left it: a
    /// finished stroke's, which its edit takes the averages from.
    pub(crate) fn read_cells(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        inputs: &PreviewInputs<'_>,
    ) -> Option<CellsReadback> {
        let (blend, origin) = self.filled_for?;
        let slots = u64::from(self.slots);
        let width = inputs.width();
        let keys = (HEADER_WORDS + 2 * slots) * 4;
        let sums = width * slots * 4;
        let mut readback = Readback::new(device, "blend cells readback", keys + sums);
        readback.copy_part(encoder, &self.grid, 0, 0, keys);
        let blurred = (HEADER_WORDS + (4 + width) * slots) * 4;
        readback.copy_part(encoder, &self.grid, blurred, keys, sums);
        Some(CellsReadback {
            readback,
            slots: self.slots,
            coeffs: (inputs.sh_degree + 1).pow(2),
            origin,
            cell: blend.radius / CELLS_PER_RADIUS,
        })
    }
}
