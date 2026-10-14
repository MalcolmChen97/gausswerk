//! Picking the depth under the cursor: a compute pass lists the splats drawn
//! at that pixel, and the CPU composites them front to back, as the
//! rasterizer blends them, to find the depth where what's seen becomes solid.

use crate::placement::{LatticePoints, Placement};
use crate::readback::Readback;
use crate::selection::SelectFrame;

/// Most splats recorded at the pixel. Dense scenes rarely stack more there
/// with visible opacity; beyond this, the farthest ones may be missed.
const MAX_PICKS: u32 = 16384;

/// Mirrors `PickParams` in `pick.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PickParams {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    viewport: [f32; 2],
    cursor: [f32; 2],
    count: u32,
    groups_x: u32,
    _pad: [u32; 2],
    flags: [u32; 4],
    place: Placement,
    lattice: LatticePoints,
}

pub(crate) struct PickPipeline {
    pipeline: wgpu::ComputePipeline,
}

impl PickPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let source = concat!(include_str!("project.wgsl"), include_str!("pick.wgsl"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pick.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("splat pick"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { pipeline }
    }
}

/// Per-cloud pick buffers.
pub(crate) struct PickBuffers {
    picks: wgpu::Buffer,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    readback: Readback,
    /// A pick was asked for with no splats to look at: answer "nothing seen".
    nothing: bool,
}

impl PickBuffers {
    pub fn new(
        device: &wgpu::Device,
        pipeline: &PickPipeline,
        centers: &wgpu::Buffer,
        covs: &wgpu::Buffer,
        state: &wgpu::Buffer,
        layers: &wgpu::Buffer,
    ) -> Self {
        let size = u64::from(1 + 2 * MAX_PICKS) * 4;
        let picks = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick entries"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick params"),
            size: size_of::<PickParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entries = [&params, centers, covs, state, &picks, layers]
            .into_iter()
            .enumerate()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: buffer.as_entire_binding(),
            })
            .collect::<Vec<_>>();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat pick"),
            layout: &pipeline.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        Self {
            picks,
            params,
            bind_group,
            readback: Readback::new(device, "pick readback", size),
            nothing: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.nothing || self.readback.busy()
    }

    pub fn start_readback(&mut self) {
        self.readback.start();
    }

    /// Makes the next poll report that nothing is seen (there are no splats
    /// to pick from).
    pub fn answer_nothing(&mut self) {
        if !self.readback.busy() {
            self.nothing = true;
        }
    }

    /// Records the pass for the pixel `cursor` (viewport pixels, y down) and
    /// the copy for reading it back.
    #[expect(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &PickPipeline,
        frame: &SelectFrame<'_>,
        cursor: [f32; 2],
        count: u32,
        groups: (u32, u32),
    ) {
        if self.busy() {
            log::warn!("pick ignored: previous readback still pending");
            return;
        }
        let params = PickParams {
            view: frame.view.to_cols_array_2d(),
            proj: frame.proj.to_cols_array_2d(),
            viewport: frame.viewport_px,
            cursor,
            count,
            groups_x: groups.0,
            _pad: [0; 2],
            flags: [MAX_PICKS, frame.mip as u32, 0, 0],
            place: frame.place,
            lattice: *frame.lattice,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        // Only the counter needs resetting; entries past it are ignored.
        encoder.clear_buffer(&self.picks, 0, Some(4));
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat pick"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        self.readback.copy(encoder, &self.picks);
    }

    /// Once a pick has been read back: the view depth of what's seen at the
    /// pixel, or `Some(None)` if nothing solid is there.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Option<f32>> {
        if std::mem::take(&mut self.nothing) {
            return Some(None);
        }
        let bytes = self.readback.poll(device)?;
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(&bytes);
        let n = words[0].min(MAX_PICKS) as usize;
        // `as_chunks` views the words as `[u32; 2]` pairs (plus a remainder,
        // empty here).
        let (pairs, _) = words[1..1 + 2 * n].as_chunks::<2>();
        let entries = pairs
            .iter()
            .map(|[depth, alpha]| (f32::from_bits(*depth), f32::from_bits(*alpha)));
        Some(seen_depth(entries))
    }
}

/// Below this total opacity at the pixel, nothing counts as seen there.
const MIN_OPACITY: f32 = 0.25;

/// Blends `(depth, opacity)` entries front to back, as the rasterizer does,
/// and returns the depth where the eye sees a surface: where the blend gets
/// half opaque, or, at a sparse spot that never does, half as opaque as it
/// gets in total. `None` if it stays faint (haze, sky).
pub(crate) fn seen_depth(entries: impl Iterator<Item = (f32, f32)>) -> Option<f32> {
    let mut entries: Vec<(f32, f32)> = entries.filter(|(d, _)| d.is_finite()).collect();
    entries.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total = 1.0 - entries.iter().map(|(_, a)| 1.0 - a).product::<f32>();
    if total < MIN_OPACITY {
        return None;
    }
    let wanted = (total * 0.5).min(0.5);
    let mut transmittance = 1.0;
    for (depth, alpha) in entries {
        transmittance *= 1.0 - alpha;
        if 1.0 - transmittance >= wanted {
            return Some(depth);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_depth_skips_haze() {
        // Faint haze in front, then a solid surface at depth 5.
        let entries = [(5.2, 0.9), (1.0, 0.1), (2.0, 0.1), (5.0, 0.6)];
        assert_eq!(seen_depth(entries.into_iter()), Some(5.0));
        // Haze alone: nothing.
        assert_eq!(seen_depth([(1.0, 0.1), (3.0, 0.1)].into_iter()), None);
        // A sparse surface that never gets half opaque still counts.
        let sparse = [(1.0, 0.05), (4.0, 0.2), (4.1, 0.2)];
        assert_eq!(seen_depth(sparse.into_iter()), Some(4.0));
    }
}
