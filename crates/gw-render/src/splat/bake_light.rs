//! Baking relit splats' light into their colors (`bake_light.wgsl`): each
//! splat of the chosen layers gets SH (of the degree the splats have) that
//! show it, from every side, as relighting shows it now (the scene's light,
//! its sun shadows, sky occlusion and contact shadows, exposure and tone
//! mapping), so that it looks the same unrelit, in the app or in any splat
//! viewer.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use wgpu::util::DeviceExt;

use super::{FrameParams, GpuSplats, MAX_LAYERS, SplatRenderer, dispatch_size, entries, soft, sun};
use crate::placement::{LayerGpu, Placement, layer_table};
use crate::scene::bake::{MAP_FAILED, MAP_PENDING, directions, fit_table_sided};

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

/// Relit splats' light being baked on the GPU, a batch at a time
/// ([`SplatRenderer::start_light_bake`]): step it until it hands back the
/// colors.
pub struct LightBakeJob {
    pipeline: wgpu::ComputePipeline,
    groups: [wgpu::BindGroup; 4],
    params: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
    directions: u32,
    layers: [u32; 8],
    count: u32,
    /// The first splat of the next batch to send.
    next: u32,
    /// The batch on the GPU (its first splat and count) and its mapping.
    in_flight: Option<(u32, u32, Arc<AtomicU8>)>,
    baked: Vec<f32>,
}

impl SplatRenderer {
    /// Starts baking the light of the splats of `layers` (indices into
    /// `frame.layers`; relit ones) as `frame` relights them, with the sun
    /// shadow and sky occlusion `splats` has now. The uniforms and layer
    /// table are the job's own, so the frames drawn meanwhile don't change
    /// what it bakes.
    pub fn start_light_bake(
        &self,
        device: &wgpu::Device,
        splats: &GpuSplats,
        frame: &FrameParams,
        layers: &[usize],
    ) -> LightBakeJob {
        let source = concat!(
            include_str!("../project.wgsl"),
            include_str!("../scene/tonemap.wgsl"),
            include_str!("../splat.wgsl"),
            include_str!("../bake_light.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bake_light.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("splat light bake"),
            layout: None,
            module: &module,
            entry_point: Some("cs_bake_light"),
            compilation_options: Default::default(),
            cache: None,
        });

        // The frame's uniforms and layer table, placed without previews.
        let (place, lattice) = Placement::new(None, None, None);
        let groups = dispatch_size(splats.count.div_ceil(256));
        let uniforms = self.frame_uniforms(splats, frame, place, lattice, groups);
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat light bake uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        // The shader binds the whole table, used entries or not.
        let mut table = layer_table(&frame.layers, MAX_LAYERS);
        table.resize(MAX_LAYERS, bytemuck::Zeroable::zeroed());
        let layer_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat light bake layers"),
            contents: bytemuck::cast_slice::<LayerGpu, u8>(&table),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        // The splats' SH degree: the fit has as many coefficients as they hold.
        let degree = frame.max_sh_degree.min(splats.sh_degree) as usize;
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
        let batch = BATCH.min(splats.count.max(1));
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

        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat light bake"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries(&[
                (0, &uniforms),
                (1, &splats.centers),
                (2, &splats.covs),
                (4, &splats.sh),
                (5, &splats.state),
                (7, &layer_buffer),
                (8, &splats.sky_shade),
            ]),
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat light bake io"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &entries(&[(2, &params), (3, &fit), (4, &output)]),
        });
        let sky = splats.sky_light.as_ref().and_then(|s| s.shown());
        let group2 = sun::relight_group(
            device,
            &pipeline.get_bind_group_layout(2),
            splats.sun.as_ref().map_or(&self.stand_ins.sun, |s| &s.view),
            &self.sun_sampler,
            sky.unwrap_or(&self.stand_ins.sky),
        );
        let (_, group3) = soft::stand_ins(device, &soft::layout(device), &pipeline);

        let mut mask = [0u32; 8];
        for &layer in layers.iter().filter(|&&l| l < 256) {
            mask[layer / 32] |= 1 << (layer % 32);
        }
        LightBakeJob {
            pipeline,
            groups: [group0, group1, group2, group3],
            params,
            output,
            staging,
            directions: directions.len() as u32,
            layers: mask,
            count: splats.count,
            next: 0,
            in_flight: None,
            baked: vec![0.0; splats.count as usize * LIGHT_BAKED_FLOATS],
        }
    }
}

impl LightBakeJob {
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
        if let Some((first, count, status)) = &self.in_flight {
            // Natively, mapping callbacks only run when the device is
            // polled; on the web the browser runs them between frames.
            let _ = device.poll(wgpu::PollType::Poll);
            match status.load(Ordering::Acquire) {
                MAP_PENDING => return Ok(None),
                MAP_FAILED => return Err("Reading the bake back from the GPU failed.".into()),
                _ => {}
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
        let count = (self.count - first).min(BATCH);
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
            for (i, group) in self.groups.iter().enumerate() {
                pass.set_bind_group(i as u32, group, &[]);
            }
            pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
        }
        let bytes = (count as usize * LIGHT_BAKED_FLOATS * 4) as u64;
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.staging, 0, bytes);
        queue.submit([encoder.finish()]);
        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        // The callback may run on another thread (natively), so it gets its
        // own reference-counted handle to the status.
        let callback_status = Arc::clone(&status);
        self.staging
            .map_async(wgpu::MapMode::Read, ..bytes, move |result| {
                let value = if result.is_ok() {
                    crate::scene::bake::MAP_OK
                } else {
                    MAP_FAILED
                };
                callback_status.store(value, Ordering::Release);
            });
        self.in_flight = Some((first, count, status));
    }

    /// Runs the job to its end, waiting for the GPU: for tests.
    #[cfg(test)]
    pub(crate) fn finish(mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<f32> {
        loop {
            if let Some(baked) = self.step(device, queue).unwrap() {
                return baked;
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    }
}
