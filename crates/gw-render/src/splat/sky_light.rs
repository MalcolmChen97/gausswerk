//! The splats' sky occlusion for relighting (`sky_light.wgsl`;
//! `scene::sky_light` runs it): per splat, how much of the sky is open
//! around it and in which direction, worked out over a run of sky
//! directions and kept in a texture the splat shader reads (`cs_project`
//! can't bind another storage buffer). Also the list of splats relighting's
//! maps draw ([`RelightList`]).

use glam::Vec3;
use gw_gpu::compute::{buffer_entry, dispatch_size};

use super::{FrameParams, GpuSplats, SkyView, SplatRenderer};
use crate::placement::{LatticePoints, Placement};

/// The WGSL of the sky-light passes.
pub(crate) const SOURCE: &str = concat!(
    include_str!("../project.wgsl"),
    include_str!("../sky_light.wgsl")
);

/// Most directions [`SplatRenderer::accumulate_sky_light`] takes at once.
pub(crate) const MAX_BATCH: usize = 4;
/// Texels per row of the result texture.
const WIDTH: u32 = 4096;

/// Mirrors `SkyLightParams` in `sky_light.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SkyLightParams {
    matrices: [[[f32; 4]; 4]; MAX_BATCH],
    dirs: [[f32; 4]; MAX_BATCH],
    texels: [f32; MAX_BATCH],
    counts: [u32; 4],
    run: [u32; 4],
    up: [f32; 4],
    place: Placement,
    lattice: LatticePoints,
}

/// The entry points of `sky_light.wgsl`.
pub(super) struct SkyLightPipeline {
    pipeline: wgpu::ComputePipeline,
    list: wgpu::ComputePipeline,
    args: wgpu::ComputePipeline,
}

impl SkyLightPipeline {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky_light.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        // Each gets a layout of just the bindings its entry point uses.
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            pipeline: pipeline("accumulate"),
            list: pipeline("list"),
            args: pipeline("args"),
        }
    }
}

/// The splats relighting's maps draw (the sun's and the sky directions'):
/// the shown ones of casting or relit layers, listed by `sky_light.wgsl`'s
/// `list`, so hidden splats cast nothing and cost nothing.
/// Made on first use (4 bytes per splat).
pub(super) struct RelightList {
    pub listed: wgpu::Buffer,
    count: wgpu::Buffer,
    params: wgpu::Buffer,
    /// Indirect draw (bytes 0–15) and dispatch (16–27) arguments.
    pub indirect: wgpu::Buffer,
    /// Uniforms and bind group for drawing the listed splats into a depth
    /// map (`sun::draw_casting_occluders`), one per map of a submission.
    pub occluders: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
}

impl SplatRenderer {
    /// Records listing the splats relighting's maps draw, as `frame` shows
    /// them. Call it when the splats or their layers change, before drawing
    /// the maps; the list is kept (in the same order) until the next call.
    pub(crate) fn list_relight_splats(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) {
        super::write_layers(queue, splats, frame);
        let capacity = u64::from(splats.capacity);
        let list = splats.relight_list.get_or_insert_with(|| {
            let buffer = |label, size, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            use wgpu::BufferUsages as U;
            RelightList {
                listed: super::storage_buffer(device, "splat relight list", capacity * 4),
                count: buffer("splat relight list count", 16, U::STORAGE | U::COPY_DST),
                params: buffer("splat relight list params", 16, U::UNIFORM | U::COPY_DST),
                indirect: buffer("splat relight indirect", 32, U::STORAGE | U::INDIRECT),
                occluders: Vec::new(),
            }
        });
        let (groups_x, groups_y) = dispatch_size(splats.count.div_ceil(256));
        queue.write_buffer(
            &list.params,
            0,
            bytemuck::cast_slice(&[splats.count, groups_x, 0, 0]),
        );
        encoder.clear_buffer(&list.count, 0, None);
        let list_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat relight list"),
            layout: &self.sky_light.list.get_bind_group_layout(0),
            entries: &[
                buffer_entry(1, &splats.centers),
                buffer_entry(3, &splats.state),
                buffer_entry(4, &splats.layers),
                buffer_entry(9, &list.listed),
                buffer_entry(10, &list.count),
                buffer_entry(11, &list.params),
            ],
        });
        let args_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat relight args"),
            layout: &self.sky_light.args.get_bind_group_layout(0),
            entries: &[
                buffer_entry(10, &list.count),
                buffer_entry(12, &list.indirect),
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("splat relight list"),
            timestamp_writes: None,
        });
        if splats.count > 0 {
            pass.set_pipeline(&self.sky_light.list);
            pass.set_bind_group(0, &list_group, &[]);
            pass.dispatch_workgroups(groups_x, groups_y, 1);
        }
        pass.set_pipeline(&self.sky_light.args);
        pass.set_bind_group(0, &args_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

/// One [`GpuSplats`]' sky occlusion, made on first use (12 bytes per splat).
pub(super) struct SplatSkyLight {
    /// The run in progress's sums (`sky_light.wgsl`), two words per splat.
    sums: wgpu::Buffer,
    /// The last batch's result, a word per splat, copied into `texture`.
    result: wgpu::Buffer,
    params: wgpu::Buffer,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Bumped by every finished run; `None` before the first.
    pub version: Option<u32>,
}

impl SplatSkyLight {
    /// The texture the splat shader reads, once a run has finished.
    pub(super) fn shown(&self) -> Option<&wgpu::TextureView> {
        self.version.map(|_| &self.view)
    }
}

/// A batch of sky directions to add to the splats' sums.
pub(crate) struct SkyLightBatch<'a> {
    pub views: &'a [SkyView],
    /// Start the sums from zero.
    pub first: bool,
    /// Turn the sums into the result the splats read.
    pub last: bool,
    /// Directions in the whole run.
    pub run: u32,
    /// The scene's up axis.
    pub up: Vec3,
    /// A depth array with a map per view, of the casting splats and meshes.
    pub maps: &'a wgpu::TextureView,
    /// A comparison sampler (`LessEqual`).
    pub sampler: &'a wgpu::Sampler,
}

impl SplatRenderer {
    /// Records adding `batch`'s directions to each splat's sky occlusion;
    /// after the last batch, relit splats are shaded with the new result.
    /// Returns false (and does nothing) if `splats` don't fit in the result
    /// texture on this device.
    pub(crate) fn accumulate_sky_light(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        batch: &SkyLightBatch<'_>,
    ) -> bool {
        let rows = splats.capacity.div_ceil(WIDTH).max(1);
        if rows > device.limits().max_texture_dimension_2d {
            return false;
        }
        // Normally written by `prepare` later this frame, which may not run.
        super::write_layers(queue, splats, frame);
        let capacity = u64::from(splats.capacity);
        let gpu = splats.sky_light.get_or_insert_with(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("splat sky light"),
                size: wgpu::Extent3d {
                    width: WIDTH,
                    height: rows,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            SplatSkyLight {
                sums: super::storage_buffer(device, "splat sky light sums", capacity * 8),
                // Whole rows, for the copy into the texture.
                result: super::storage_buffer(
                    device,
                    "splat sky light result",
                    u64::from(rows * WIDTH) * 4,
                ),
                params: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("splat sky light params"),
                    size: size_of::<SkyLightParams>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                view: texture.create_view(&Default::default()),
                texture,
                version: None,
            }
        });

        let (place, lattice) = Placement::new(
            frame.selection_transform,
            frame.selection_lattice.as_ref(),
            frame.selection_soft.as_deref(),
        );
        let n = batch.views.len().min(MAX_BATCH);
        let mut params = SkyLightParams {
            matrices: [[[0.0; 4]; 4]; MAX_BATCH],
            dirs: [[0.0; 4]; MAX_BATCH],
            texels: [0.0; MAX_BATCH],
            counts: [
                n as u32,
                batch.first as u32 | (batch.last as u32) << 1,
                0,
                0,
            ],
            run: [batch.run, 0, 0, 0],
            up: batch.up.extend(0.0).to_array(),
            place,
            lattice,
        };
        for (j, view) in batch.views.iter().take(n).enumerate() {
            params.matrices[j] = view.matrix().to_cols_array_2d();
            params.dirs[j] = view.dir.extend(1.0 / view.far).to_array();
            params.texels[j] = view.texel;
        }
        queue.write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
        // Listed by `list_relight_splats`, which the scene runs first.
        let Some(list) = &splats.relight_list else {
            return true;
        };
        if batch.last {
            // Splats no longer listed aren't worked out.
            encoder.clear_buffer(&gpu.result, 0, None);
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat sky light"),
            layout: &self.sky_light.pipeline.get_bind_group_layout(0),
            entries: &[
                buffer_entry(0, &gpu.params),
                buffer_entry(1, &splats.centers),
                buffer_entry(2, &splats.covs),
                buffer_entry(3, &splats.state),
                buffer_entry(4, &splats.layers),
                buffer_entry(5, &gpu.sums),
                buffer_entry(6, &gpu.result),
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(batch.maps),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::Sampler(batch.sampler),
                },
                buffer_entry(9, &list.listed),
                buffer_entry(10, &list.count),
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat sky light"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.sky_light.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups_indirect(&list.indirect, 16);
        }
        if batch.last {
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &gpu.result,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(WIDTH * 4),
                        rows_per_image: None,
                    },
                },
                gpu.texture.as_image_copy(),
                gpu.texture.size(),
            );
            // The version is in the uniforms, so the splats are shaded again.
            gpu.version = Some(gpu.version.map_or(0, |v| v.wrapping_add(1)));
            self.rebind_relight(device, splats);
        }
        true
    }

    /// Forgets `splats`' sky occlusion (and frees its memory).
    pub(crate) fn drop_sky_light(&self, device: &wgpu::Device, splats: &mut GpuSplats) {
        if splats.sky_light.take().is_some() {
            self.rebind_relight(device, splats);
        }
    }
}
