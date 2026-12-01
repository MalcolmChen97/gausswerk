//! Baking relit splats' light into their colors (`bake_light.wgsl`): each
//! splat of the chosen layers gets degree-3 SH that show it, from every
//! side, as relighting shows it now (the scene's light, its sun shadows,
//! sky occlusion and contact shadows, exposure and tone mapping), so that
//! it looks the same unrelit, in the app or in any splat viewer.

use super::{FrameParams, GpuSplats, SplatRenderer, dispatch_size, entries, soft, sun};
use crate::placement::Placement;

/// Floats per splat in [`SplatRenderer::bake_light`]'s result: 16 RGB SH
/// coefficients (coefficient-major; the first is the DC term), then 1 if
/// the splat was baked, 0 if it's left as it is.
pub const LIGHT_BAKED_FLOATS: usize = 49;
/// Splats per dispatch.
const BATCH: u32 = 1 << 16;
/// Thickness classes of the fit's weights, 0 (flat) to 1 (round) evenly.
const THICKNESS_CLASSES: usize = 9;
/// How much the inner side of a splat weighs in the fit next to the side
/// facing the open sky: little, as the inner side of a captured surface is
/// rarely seen.
const INNER_SIDE: f64 = 0.02;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeLightParams {
    range: [u32; 4],
    layers: [u32; 8],
}

impl SplatRenderer {
    /// Bakes the light of the splats of `layers` (indices into
    /// `frame.layers`; relit ones) as `frame` relights them, with the sun
    /// shadow and sky occlusion `splats` has now: [`LIGHT_BAKED_FLOATS`]
    /// per uploaded splat. Waits for the GPU.
    pub fn bake_light(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        splats: &GpuSplats,
        frame: &FrameParams,
        layers: &[usize],
    ) -> Vec<f32> {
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
        super::write_layers(queue, splats, frame);
        let uniforms = self.frame_uniforms(splats, frame, place, lattice, groups);
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        let directions = crate::scene::bake::directions();
        let mut fit: Vec<f32> = directions.iter().flatten().copied().collect();
        for back in [1.0, INNER_SIDE] {
            for class in 0..THICKNESS_CLASSES {
                let thickness = class as f32 / (THICKNESS_CLASSES - 1) as f32;
                fit.extend(crate::scene::bake::fit_table_sided(thickness, back));
            }
        }
        use wgpu::util::DeviceExt;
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
        let out_bytes = (BATCH as usize * LIGHT_BAKED_FLOATS * 4) as u64;
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat light bake out"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat light bake readback"),
            size: out_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat light bake"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries(&[
                (0, &self.uniforms),
                (1, &splats.centers),
                (2, &splats.covs),
                (4, &splats.sh),
                (5, &splats.state),
                (7, &splats.layers),
                (8, &splats.sky_shade),
            ]),
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat light bake io"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &entries(&[(2, &params), (3, &fit), (4, &out)]),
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
        let mut baked = vec![0.0f32; splats.count as usize * LIGHT_BAKED_FLOATS];
        for first in (0..splats.count).step_by(BATCH as usize) {
            let count = (splats.count - first).min(BATCH);
            let p = BakeLightParams {
                range: [
                    first,
                    count,
                    directions.len() as u32,
                    THICKNESS_CLASSES as u32,
                ],
                layers: mask,
            };
            queue.write_buffer(&params, 0, bytemuck::bytes_of(&p));
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group0, &[]);
                pass.set_bind_group(1, &group1, &[]);
                pass.set_bind_group(2, &group2, &[]);
                pass.set_bind_group(3, &group3, &[]);
                pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
            }
            let bytes = (count as usize * LIGHT_BAKED_FLOATS * 4) as u64;
            encoder.copy_buffer_to_buffer(&out, 0, &readback, 0, bytes);
            queue.submit([encoder.finish()]);
            readback.map_async(wgpu::MapMode::Read, ..bytes, |r| r.unwrap());
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the light bake's readback");
            {
                let view = readback.get_mapped_range(..bytes).unwrap();
                let start = first as usize * LIGHT_BAKED_FLOATS;
                baked[start..start + count as usize * LIGHT_BAKED_FLOATS]
                    .copy_from_slice(bytemuck::cast_slice(&view));
            }
            readback.unmap();
        }
        baked
    }
}
