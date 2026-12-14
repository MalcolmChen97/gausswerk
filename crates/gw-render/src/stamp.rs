//! Stamp's preview on the GPU (`stamp.wgsl`, which says how it works): a
//! paint stroke with [`PaintPreview::stamp`] draws each splat it reaches
//! moving toward the colors of the splat seen that far off on screen, as
//! the Paint tool's edit will leave it. The splats it copies from are found
//! once per stroke, in cells across the viewport, which are read back when
//! it ends ([`StampCells`]).
//!
//! [`PaintPreview::stamp`]: gw_core::paint::PaintPreview::stamp

use glam::{Mat4, Vec2};
use gw_core::paint::StampCells;

use crate::blend::{PreviewInputs, PreviewParams};
use crate::compute::{buffer_entry, dispatch_size};
use crate::readback::Readback;

/// The WGSL of the stamp passes.
pub(crate) const SOURCE: &str = concat!(
    include_str!("project.wgsl"),
    include_str!("paint_preview.wgsl"),
    include_str!("stamp.wgsl")
);

/// The stamp passes, made once per renderer.
pub(crate) struct StampPipelines {
    nearest: wgpu::ComputePipeline,
    owners: wgpu::ComputePipeline,
    colors: wgpu::ComputePipeline,
}

impl StampPipelines {
    /// The passes, on Blend's bind group layout (`BlendPipelines::layout`).
    pub(crate) fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stamp.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stamp"),
            bind_group_layouts: &[Some(layout)],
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
            nearest: pass("nearest"),
            owners: pass("owners"),
            colors: pass("colors"),
        }
    }
}

/// What a frame stamps: a stroke's offset, and what the sources and the
/// colors seen depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StampFrame {
    /// From a splat to its source, viewport pixels.
    pub offset: Vec2,
    pub view: Mat4,
    pub proj: Mat4,
    pub viewport_px: [f32; 2],
    /// The SH degree drawn.
    pub degree: u32,
    pub only_selected: bool,
    /// The layer whose splats are sources (the one the stroke hits);
    /// `None`: any.
    pub layer: Option<u16>,
}

/// A stroke's cells (`grid` in `stamp.wgsl`), for a viewport size.
pub(crate) struct StampGrid {
    grid: wgpu::Buffer,
    /// Cells across and down.
    size: [u32; 2],
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// What the cells hold sources for; `None` until filled.
    filled_for: Option<StampFrame>,
}

/// Cells across and down a viewport `viewport_px` big.
fn cells_for(viewport_px: [f32; 2]) -> [u32; 2] {
    viewport_px.map(|v| ((v / StampCells::CELL).ceil() as u32).max(1))
}

impl StampGrid {
    /// Cells for `inputs` across a viewport `viewport_px` big.
    pub(crate) fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        inputs: &PreviewInputs<'_>,
        viewport_px: [f32; 2],
    ) -> Self {
        let size = cells_for(viewport_px);
        let cells = u64::from(size[0]) * u64::from(size[1]);
        let grid = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stamp cells"),
            size: (2 * cells + u64::from(inputs.hit_words())) * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stamp params"),
            size: size_of::<PreviewParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stamp"),
            layout,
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
            size,
            params,
            bind_group,
            filled_for: None,
        }
    }

    /// Whether the cells are for a viewport `viewport_px` big.
    pub(crate) fn fits(&self, viewport_px: [f32; 2]) -> bool {
        self.size == cells_for(viewport_px)
    }

    /// The layer the cells were last filled from, if they were.
    pub(crate) fn layer(&self) -> Option<Option<u16>> {
        self.filled_for.map(|f| f.layer)
    }

    /// Records this frame's stamp passes, if there's anything to do: on a
    /// frame that took a stroke's step (`stepped`), or that fills the
    /// cells again (a new stroke, `begin`, or another offset, view or
    /// layer). Returns whether it recorded them.
    #[expect(
        clippy::too_many_arguments,
        reason = "the GPU handles, the splats' buffers and the frame's stamp"
    )]
    pub(crate) fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &StampPipelines,
        inputs: &PreviewInputs<'_>,
        stamp: StampFrame,
        stepped: bool,
        begin: bool,
    ) -> bool {
        let fills = begin || self.filled_for != Some(stamp);
        if !fills && !stepped {
            return false;
        }
        if fills {
            // (Also forgets which splats have colors: the hits' are theirs.)
            encoder.clear_buffer(&self.grid, 0, None);
            self.filled_for = Some(stamp);
        }
        let [vw, vh] = stamp.viewport_px;
        let params = PreviewParams {
            stamp: [stamp.offset.x, stamp.offset.y, vw, vh],
            screen: [
                self.size[0],
                self.size[1],
                stamp.layer.map_or(u32::MAX, u32::from),
                0,
            ],
            ..PreviewParams::new(
                inputs,
                stamp.view,
                stamp.proj,
                stamp.degree,
                stamp.only_selected,
            )
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let splats = dispatch_size(inputs.count.div_ceil(256));
        let words = dispatch_size(inputs.hit_words().div_ceil(256));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("stamp"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        let fill = [(&pipelines.nearest, splats), (&pipelines.owners, splats)];
        let colors = (&pipelines.colors, words);
        let passes = fill.into_iter().filter(|_| fills).chain([colors]);
        for (pipeline, (x, y)) in passes {
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(x, y, 1);
        }
        true
    }

    /// Records reading back the cells' splats, which a finished stroke's
    /// edit copies from.
    pub(crate) fn read_cells(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Option<StampReadback> {
        self.filled_for?;
        let cells = u64::from(self.size[0]) * u64::from(self.size[1]) * 4;
        let mut readback = Readback::new(device, "stamp cells readback", cells);
        readback.copy_part(encoder, &self.grid, cells, 0, cells);
        Some(StampReadback {
            readback,
            size: self.size,
        })
    }
}

/// A finished stroke's cells being read back ([`StampGrid::read_cells`]).
pub(crate) struct StampReadback {
    readback: Readback,
    size: [u32; 2],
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
        // The GPU keeps `u32::MAX - index`, 0 for none (`stamp.wgsl`).
        let splats = bytemuck::pod_collect_to_vec::<u8, u32>(&bytes)
            .into_iter()
            .map(|v| if v == 0 { u32::MAX } else { u32::MAX - v })
            .collect();
        Some(Some(StampCells {
            size: self.size,
            splats,
            ..Default::default()
        }))
    }
}
