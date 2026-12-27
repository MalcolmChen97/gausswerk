//! Baking relit splats' light into their colors (`light.wgsl`): each
//! splat of the chosen layers gets SH (of the degree the splats have) that
//! show it, from every side, as relighting shows it now (the scene's light,
//! its sun shadows, sky occlusion and contact shadows, exposure and tone
//! mapping), so that it looks the same unrelit, in the app or in any splat
//! viewer.

use gw_gpu::compute::buffer_entries;
use gw_gpu::readback::Mapping;
use gw_render::splat::shading::{self, ShadingGroups};
use gw_render::{FrameParams, GpuSplats, SplatRenderer};
use wgpu::util::DeviceExt as _;

use crate::fit::{directions, fit_table_sided};

/// The WGSL of the splat light bake.
pub(crate) fn shader_source() -> String {
    shading::SOURCE.to_owned() + include_str!("light.wgsl")
}

/// Floats per splat in a [`LightBakeJob`]'s result: 16 RGB SH
/// coefficients (coefficient-major; the first is the DC term, those past
/// the splats' degree 0), then 1 if the splat was baked, 0 if it's left as
/// it is.
pub const LIGHT_BAKED_FLOATS: usize = 49;
/// Splats per dispatch.
const BATCH: u32 = 1 << 16;
/// Thickness classes of the fit's weights, 0 (flat) to 1 (round) evenly.
const THICKNESS_CLASSES: usize = 9;
/// How much the inner side of a splat weighs in the fit next to the side
/// facing the open sky: little, as the inner side of a captured surface is
/// rarely seen. Without higher SH, a splat has one color for both sides, and
/// it's the outer side's.
const INNER_SIDE: f64 = 0.005;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeLightParams {
    range: [u32; 4],
    layers: [u32; 8],
}

/// Relit splats' light being baked on the GPU, a batch at a time: step it
/// until it hands back the colors.
pub struct LightBakeJob {
    pipeline: wgpu::ComputePipeline,
    /// Groups 0, 2 and 3.
    shading: ShadingGroups,
    /// Group 1.
    io: wgpu::BindGroup,
    params: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
    directions: u32,
    layers: [u32; 8],
    count: u32,
    /// The first splat of the next batch to send.
    next: u32,
    /// The batch on the GPU (its first splat and count) and its mapping.
    in_flight: Option<(u32, u32, Mapping)>,
    baked: Vec<f32>,
}

impl LightBakeJob {
    /// Starts baking the light of the splats of `layers` (indices into
    /// `frame.layers`; relit ones) as `frame` relights them, with the sun
    /// shadow and sky occlusion `splats` has now. The frames drawn meanwhile
    /// don't change what it bakes.
    pub fn new(
        device: &wgpu::Device,
        renderer: &SplatRenderer,
        splats: &GpuSplats,
        frame: &FrameParams,
        layers: &[usize],
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light.wgsl"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("splat light bake"),
            layout: None,
            module: &module,
            entry_point: Some("cs_bake_light"),
            compilation_options: Default::default(),
            cache: None,
        });

        // The splats' SH degree: the fit has as many coefficients as they hold.
        let degree = frame.max_sh_degree.min(splats.sh_degree()) as usize;
        let coefficients = (degree + 1) * (degree + 1);
        let directions = directions();
        let mut fit: Vec<f32> = directions.iter().flatten().copied().collect();
        let inner = if degree == 0 { 0.0 } else { INNER_SIDE };
        for back in [1.0, inner] {
            for class in 0..THICKNESS_CLASSES {
                let thickness = class as f32 / (THICKNESS_CLASSES - 1) as f32;
                fit.extend(fit_table_sided(thickness, back, coefficients));
            }
        }
        let fit = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat light bake fit"),
            contents: bytemuck::cast_slice(&fit),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat light bake params"),
            size: size_of::<BakeLightParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let count = splats.len() as u32;
        let batch = BATCH.min(count.max(1));
        let out_bytes = (batch as usize * LIGHT_BAKED_FLOATS * 4) as u64;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat light bake output"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat light bake staging"),
            size: out_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let shading = renderer.shading_groups(device, &pipeline, splats, frame);
        let io = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat light bake io"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &buffer_entries(&[(2, &params), (3, &fit), (4, &output)]),
        });
        let mut mask = [0u32; 8];
        for &layer in layers.iter().filter(|&&l| l < 256) {
            mask[layer / 32] |= 1 << (layer % 32);
        }
        Self {
            pipeline,
            shading,
            io,
            params,
            output,
            staging,
            directions: directions.len() as u32,
            layers: mask,
            count,
            next: 0,
            in_flight: None,
            baked: vec![0.0; count as usize * LIGHT_BAKED_FLOATS],
        }
    }

    /// The share of the splats baked.
    pub fn fraction(&self) -> f32 {
        let done = self.next - self.in_flight.as_ref().map_or(0, |(_, n, _)| *n);
        done as f32 / self.count.max(1) as f32
    }

    /// Advances the bake without waiting: reads back the batch on the GPU if
    /// it's done and sends the next one. Returns [`LIGHT_BAKED_FLOATS`] per
    /// uploaded splat once all are back.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Option<Vec<f32>>, String> {
        if let Some((first, count, mapping)) = &self.in_flight {
            match mapping.poll(device) {
                None => return Ok(None),
                Some(false) => return Err("Reading the bake back from the GPU failed.".into()),
                Some(true) => {}
            }
            let start = *first as usize * LIGHT_BAKED_FLOATS;
            let len = *count as usize * LIGHT_BAKED_FLOATS;
            {
                let view = self
                    .staging
                    .get_mapped_range(..(len * 4) as u64)
                    .map_err(|e| e.to_string())?;
                self.baked[start..start + len].copy_from_slice(bytemuck::cast_slice(&view));
            }
            self.staging.unmap();
            self.in_flight = None;
        }
        if self.next < self.count {
            self.send(device, queue);
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut self.baked)))
    }

    /// Sends the next batch to the GPU and starts mapping its output.
    fn send(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let first = self.next;
        let (splats, end) = self.shading.splats_from(first);
        let count = (self.count.min(end) - first).min(BATCH);
        self.next += count;
        let params = BakeLightParams {
            range: [first, count, self.directions, THICKNESS_CLASSES as u32],
            layers: self.layers,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            let groups = [splats, &self.io, &self.shading.relight, &self.shading.soft];
            for (i, group) in groups.into_iter().enumerate() {
                pass.set_bind_group(i as u32, group, &[]);
            }
            pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
        }
        let bytes = (count as usize * LIGHT_BAKED_FLOATS * 4) as u64;
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.staging, 0, bytes);
        queue.submit([encoder.finish()]);
        self.in_flight = Some((first, count, Mapping::read(&self.staging, ..bytes)));
    }

    /// Runs the job to its end, waiting for the GPU: for tests.
    #[cfg(test)]
    fn finish(mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<f32> {
        loop {
            if let Some(baked) = self.step(device, queue).unwrap() {
                return baked;
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    }
}

#[cfg(test)]
mod tests;
