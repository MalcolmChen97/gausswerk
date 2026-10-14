//! GPU selection: a compute pass marks splats hit by a screen-space shape in a
//! bitset, which is read back once per stroke so the app can turn it into an
//! undoable command.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use gw_core::SelectionShape;

use crate::placement::{LatticePoints, Placement};

/// One frame's selection work, part of [`crate::FrameParams`].
#[derive(Debug, Clone, Copy)]
pub struct SelectionRequest {
    pub shape: SelectionShape,
    /// Hit splats whose visible footprint touches the shape, not just their center.
    pub whole_gaussian: bool,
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
    focal: [f32; 2],
    p0: [f32; 2],
    p1: [f32; 2],
    radius: f32,
    kind: u32,
    whole: u32,
    mip: u32,
    count: u32,
    groups_x: u32,
    _pad: [u32; 2],
    place: Placement,
    lattice: LatticePoints,
}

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

/// Where the hit-set readback is.
enum Readback {
    Idle,
    /// The copy into `staging` was recorded; map it once that frame is submitted.
    Copied,
    /// Mapping requested; the shared byte becomes `MAP_OK` or `MAP_FAILED`.
    Mapping(Arc<AtomicU8>),
}

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// Per-cloud selection buffers.
pub(crate) struct SelectionBuffers {
    /// Bitset of hit splats; also read by the render shader for the live preview.
    pub hits: wgpu::Buffer,
    staging: wgpu::Buffer,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    readback: Readback,
}

/// Inputs for [`SelectionBuffers::encode`] that come from the frame.
pub(crate) struct SelectFrame<'a> {
    pub view: &'a glam::Mat4,
    pub proj: &'a glam::Mat4,
    pub viewport_px: [f32; 2],
    pub focal: f32,
    pub mip: bool,
    pub place: Placement,
    pub lattice: &'a LatticePoints,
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
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("selection readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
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
            staging,
            params,
            bind_group,
            readback: Readback::Idle,
        }
    }

    pub fn busy(&self) -> bool {
        !matches!(self.readback, Readback::Idle)
    }

    /// Starts mapping the staging buffer if last frame copied into it. Must run
    /// after that frame's commands were submitted, hence one frame later.
    pub fn start_readback(&mut self) {
        if !matches!(self.readback, Readback::Copied) {
            return;
        }
        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        // The callback may run on another thread (natively), so it gets its
        // own reference-counted handle to the status.
        let callback_status = Arc::clone(&status);
        self.staging
            .map_async(wgpu::MapMode::Read, .., move |result| {
                let value = if result.is_ok() { MAP_OK } else { MAP_FAILED };
                callback_status.store(value, Ordering::Release);
            });
        self.readback = Readback::Mapping(status);
    }

    /// Records one selection dispatch (and the readback copy if `finish`).
    #[expect(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &SelectPipeline,
        frame: &SelectFrame<'_>,
        request: &SelectionRequest,
        count: u32,
        groups: (u32, u32),
    ) {
        if self.busy() {
            // The previous stroke is still being read back; the app waits for
            // it before starting another, so this only drops stray requests.
            log::warn!("selection request ignored: previous readback still pending");
            return;
        }
        let (p0, p1, radius, kind) = match request.shape {
            SelectionShape::Rect { min, max } => (min, max, 0.0, 0),
            SelectionShape::Capsule { a, b, radius } => (a, b, radius, 1),
        };
        let params = SelectParams {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            viewport: frame.viewport_px,
            focal: [frame.focal; 2],
            p0,
            p1,
            radius,
            kind,
            whole: request.whole_gaussian as u32,
            mip: frame.mip as u32,
            count,
            groups_x: groups.0,
            _pad: [0; 2],
            place: frame.place,
            lattice: *frame.lattice,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        if request.begin {
            encoder.clear_buffer(&self.hits, 0, None);
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat selection"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        if request.finish {
            encoder.copy_buffer_to_buffer(&self.hits, 0, &self.staging, 0, self.hits.size());
            self.readback = Readback::Copied;
        }
    }

    /// Returns the hit bitset once a finished stroke has been read back.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        let Readback::Mapping(status) = &self.readback else {
            return None;
        };
        // Natively, mapping callbacks only run when the device is polled. On the
        // web this does nothing and the browser runs them.
        let _ = device.poll(wgpu::PollType::Poll);
        match status.load(Ordering::Acquire) {
            MAP_PENDING => None,
            MAP_OK => {
                let hits = {
                    let view = self.staging.get_mapped_range(..).ok()?;
                    bytemuck::cast_slice::<u8, u32>(&view).to_vec()
                };
                self.staging.unmap();
                self.readback = Readback::Idle;
                Some(hits)
            }
            _ => {
                log::error!("selection readback failed");
                self.readback = Readback::Idle;
                None
            }
        }
    }
}
