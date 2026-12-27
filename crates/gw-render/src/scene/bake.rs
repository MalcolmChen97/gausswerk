//! Baking lit meshes into splat colors on the GPU (`bake.wgsl`): each
//! sample placed by `gw_core::bake::place` is shaded with the mesh pass's own
//! lighting from many directions and fitted with degree-3 spherical
//! harmonics.

mod fit;
mod maps;

use std::ops::Range;

use glam::Vec3;
use gw_core::SplatCloud;
use gw_core::bake::{BAKED_FLOATS, Placement, Sample, to_cloud};
use gw_core::mesh::Id;
use gw_core::primitive::SplatStyle;
use gw_core::views::ViewCamera;
use gw_gpu::readback::Mapping;

use self::fit::fit_table;
pub(crate) use self::fit::{directions, fit_table_sided};
use self::maps::{BakeMaps, MAP_FORMAT, SUN_SAMPLES};
use super::bake_views::{MeshViews, ViewLight, ViewPipeline};
use super::contact_shadows::merge_pipeline;
use super::frame::{FrameBindings, FrameCamera, FrameUniform};
use super::shadows::{CasterPipelines, ShadowMap};
use super::{Lighting, MeshDraw, SceneRenderer, lighting_source, mat3_padded};
use crate::LayerParams;
use crate::splat::{FrameParams, GpuSplats, OCCLUDER_FORMAT, SplatRenderer};

/// Samples per dispatch batch (and the size of the batch buffers).
const BATCH: usize = 1 << 16;
/// Dispatches (parts) per batch.
const MAX_JOBS: usize = 64;

/// The occluder uniforms the splats are drawn into the bake's maps with:
/// each map is sent on its own, so one serves them all.
const SPLAT_SLOT: usize = 0;

/// What [`SceneRenderer::start_bake`] bakes, and the light it bakes in.
pub struct BakeInput<'a> {
    /// The surface samples to bake, from `gw_core::bake::place` on a layer
    /// drawn with `layer`.
    pub placement: Placement,
    pub layer: &'a LayerParams,
    /// The meshes casting the sun's shadows.
    pub shadow_casters: &'a [MeshDraw],
    /// The light, as the mesh pass lights the meshes.
    pub lighting: &'a Lighting,
    pub settings: &'a BakeSettings,
    /// Cameras to draw `drawn` from, lit as the splats are baked
    /// ([`Baked::views`]): for training the splats against.
    pub views: &'a [ViewCamera],
    /// The baked layer's meshes, for `views`.
    pub drawn: &'a [MeshDraw],
    /// The scene's splats, to block the sun and the sky as they do for
    /// meshes in the viewport: those of shown layers casting contact
    /// shadows. The sun's maps reach out to `lighting`'s
    /// [`Lighting::splat_shadow_region`], the sky's as far as its
    /// [`Lighting::contact_shadows`] reach (their default's if off).
    pub splats: Option<BakeSplats<'a>>,
}

/// The splats around a bake ([`BakeInput::splats`]).
pub struct BakeSplats<'a> {
    pub renderer: &'a SplatRenderer,
    pub splats: &'a mut GpuSplats,
    /// How they're shown: their layers, and where they are.
    pub frame: &'a FrameParams,
}

impl BakeSplats<'_> {
    /// Whether any of them block light: there are some, in a shown layer
    /// that casts contact shadows.
    fn cast(&self) -> bool {
        !self.splats.is_empty()
            && self
                .frame
                .layers
                .iter()
                .any(|l| l.visible && l.contact_shadows.casts)
    }
}

/// How a bake turns light into splats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeSettings {
    /// Materials are shaded at least this rough: sharper highlights than
    /// degree-3 SH can hold ring, so they're blurred instead.
    pub min_roughness: f32,
    /// The environment's light is blocked by the meshes and splats around
    /// (casting layers'), as contact shadows block it in the viewport but
    /// from more directions: corners, gaps and the ground under things get
    /// darker, and diffuse light comes from where the sky is open (bent
    /// normals).
    pub sky_occlusion: bool,
    /// The sun's angular diameter in degrees: its shadows' edges get as soft
    /// as a disc that size makes them (0 = a point, hard edges). The real
    /// sun is 0.53°; haze makes it look bigger.
    pub sun_size: f32,
    pub style: SplatStyle,
}

impl Default for BakeSettings {
    fn default() -> Self {
        Self {
            min_roughness: 0.5,
            sky_occlusion: true,
            sun_size: 0.53,
            style: SplatStyle::default(),
        }
    }
}

/// Mirrors `BakeSample` in `bake.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuSample {
    position: [f32; 4],
    rotation: [f32; 4],
    normal: [f32; 4],
    tangent: [f32; 4],
    uv: [f32; 4],
    footprint0: [f32; 4],
    footprint1: [f32; 4],
    color: [f32; 4],
}

impl From<&Sample> for GpuSample {
    fn from(s: &Sample) -> Self {
        let pair = |a: glam::Vec2, b: glam::Vec2| [a.x, a.y, b.x, b.y];
        Self {
            position: s
                .position
                .extend(f32::from(u8::from(s.two_sided)))
                .to_array(),
            rotation: s.rotation.to_array(),
            normal: s.normal.extend(0.0).to_array(),
            tangent: s.tangent.to_array(),
            uv: pair(s.uv[0], s.uv[1]),
            footprint0: pair(s.uv_footprint[0][0], s.uv_footprint[0][1]),
            footprint1: pair(s.uv_footprint[1][0], s.uv_footprint[1][1]),
            color: s.color.to_array(),
        }
    }
}

/// Mirrors `Bake` in `bake.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeUniform {
    color: [[f32; 4]; 3],
    params: [f32; 4],
    range: [u32; 4],
}

/// Mirrors `BakeSun` in `bake_sun.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct SunUniform {
    matrices: [[[f32; 4]; 4]; SUN_SAMPLES],
    params: [f32; 4],
}

/// The bake pipeline and its fixed buffers, made on the first bake.
pub(super) struct Baker {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
    directions: wgpu::Buffer,
    direction_count: u32,
    /// Draws meshes' depth into the bake's sun and sky maps.
    map_pipeline: CasterPipelines,
    /// Merge maps of meshes and of splats into [`MAP_FORMAT`] maps and
    /// [`OCCLUDER_FORMAT`] ones.
    merge: wgpu::RenderPipeline,
    merge_precise: wgpu::RenderPipeline,
    /// Bound as the frame's shadow map, which the bake doesn't use (its sun
    /// has maps of its own).
    pub(super) no_shadow: wgpu::TextureView,
    /// Draws the bake's views, made on the first bake that asks for them.
    pub(super) views: Option<ViewPipeline>,
}

/// `bake_sun.wgsl` with its bindings in group `group`.
pub(super) fn bake_sun_source(group: u32) -> String {
    include_str!("bake_sun.wgsl").replace("BAKE_GROUP", &group.to_string())
}

/// The full source of `bake.wgsl`.
pub(crate) fn bake_shader_source() -> String {
    lighting_source()
        + include_str!("tonemap.wgsl")
        + &bake_sun_source(2)
        + include_str!("bake.wgsl")
}

impl Baker {
    pub(super) fn new(device: &wgpu::Device, renderer: &SceneRenderer) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bake.wgsl"),
            source: wgpu::ShaderSource::Wgsl(bake_shader_source().into()),
        });
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bake"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(size_of::<BakeUniform>() as u64),
                    },
                    count: None,
                },
                storage(1, true),
                storage(2, true),
                storage(3, false),
                storage(6, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<SunUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bake"),
            bind_group_layouts: &[
                Some(&renderer.frame.layout),
                Some(&renderer.cache.material_layout),
                Some(&layout),
            ],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("bake"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("bake_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bake frame"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let table = directions();
        let directions = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("bake directions"),
                contents: bytemuck::cast_slice(&table),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        let no_shadow = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("bake: no frame shadow map"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: super::DEPTH_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        Self {
            pipeline,
            layout,
            frame_buffer,
            directions,
            direction_count: table.len() as u32,
            map_pipeline: renderer.shadow.pipelines_for(device, MAP_FORMAT),
            merge: merge_pipeline(device, MAP_FORMAT),
            merge_precise: merge_pipeline(device, OCCLUDER_FORMAT),
            no_shadow,
            views: None,
        }
    }
}

/// One dispatch: a run of a part's samples.
struct Dispatch {
    /// Index into `Placement::parts`.
    part: usize,
    /// Samples in `Placement::samples`.
    start: usize,
    end: usize,
}

/// Dispatches sent to the GPU together: they cover `samples`, which fit in
/// the batch buffers.
struct Batch {
    samples: Range<usize>,
    dispatches: Vec<Dispatch>,
}

/// Splits the parts with uploaded materials into batches of dispatches.
fn batches(placement: &Placement, materials: impl Fn(Id) -> bool) -> Vec<Batch> {
    let mut dispatches = Vec::new();
    for (i, part) in placement.parts.iter().enumerate() {
        if !materials(part.material.id) {
            continue;
        }
        let mut start = part.samples.start;
        while start < part.samples.end {
            let end = (start + BATCH).min(part.samples.end);
            dispatches.push(Dispatch {
                part: i,
                start,
                end,
            });
            start = end;
        }
    }
    let mut batches = Vec::new();
    let mut dispatches = dispatches.into_iter().peekable();
    // `next_if` takes as many consecutive dispatches as fit.
    while let Some(first) = dispatches.next() {
        let start = first.start;
        let mut batch = vec![first];
        while batch.len() < MAX_JOBS
            && let Some(next) = dispatches.next_if(|d| d.end - start <= BATCH)
        {
            batch.push(next);
        }
        batches.push(Batch {
            samples: start..batch[batch.len() - 1].end,
            dispatches: batch,
        });
    }
    batches
}

/// A bake in progress, from [`SceneRenderer::start_bake`]. Each
/// [`BakeJob::step`] reads back a finished batch and sends the next one, so
/// the UI keeps running while the GPU works; it also works on the web, where
/// waiting for the GPU isn't possible.
pub struct BakeJob {
    placement: Placement,
    layer: LayerParams,
    settings: BakeSettings,
    /// Exposure factor and tone mapping mode, as `bake.wgsl` takes them.
    exposure: f32,
    tone: f32,
    batches: Vec<Batch>,
    /// The next batch to send.
    next: usize,
    /// The batch on the GPU and the status of mapping its output.
    in_flight: Option<(usize, Mapping)>,
    /// Samples read back so far, for progress.
    done: usize,
    total: usize,
    /// `BAKED_FLOATS` per sample, filled in as batches come back.
    baked: Vec<f32>,
    frame_group: wgpu::BindGroup,
    gpu: BakeBuffers,
    /// What draws the views asked for.
    views: Option<MeshViews>,
}

/// A bake job's buffers and the bind group of them, with its parameters
/// one every `stride` bytes of `uniforms`, a batch's samples in, and its
/// output read back through `staging`.
struct BakeBuffers {
    stride: u64,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    samples: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
}

impl BakeBuffers {
    /// Bound with `baker`'s directions and the sun's maps a bake lights
    /// by, for `settings`' style.
    fn new(
        device: &wgpu::Device,
        baker: &Baker,
        settings: &BakeSettings,
        sun_buffer: &wgpu::Buffer,
        sun_maps: &wgpu::TextureView,
    ) -> Self {
        let stride = u64::from(device.limits().min_uniform_buffer_offset_alignment)
            .max(size_of::<BakeUniform>() as u64);
        let buffer = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as U;
        let uniforms = buffer(
            "bake params",
            stride * MAX_JOBS as u64,
            U::UNIFORM | U::COPY_DST,
        );
        let samples = buffer(
            "bake samples",
            (BATCH * size_of::<GpuSample>()) as u64,
            U::STORAGE | U::COPY_DST,
        );
        let out_size = (BATCH * BAKED_FLOATS * 4) as u64;
        let output = buffer("bake output", out_size, U::STORAGE | U::COPY_SRC);
        let staging = buffer("bake staging", out_size, U::MAP_READ | U::COPY_DST);
        let fit = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("bake fit"),
                contents: bytemuck::cast_slice(&fit_table(settings.style.thickness)),
                usage: U::STORAGE,
            },
        );
        let bake_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bake"),
            layout: &baker.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<BakeUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: samples.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: baker.directions.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: sun_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(sun_maps),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: fit.as_entire_binding(),
                },
            ],
        });
        Self {
            stride,
            bind_group: bake_group,
            uniforms,
            samples,
            output,
            staging,
        }
    }
}

/// What a bake makes: its splats, and what draws the views of the mesh
/// asked for with it ([`BakeInput::views`]), if any were.
pub struct Baked {
    pub cloud: SplatCloud,
    pub views: Option<MeshViews>,
}

impl SceneRenderer {
    /// Starts baking the meshes under `input`'s placement into splats. The
    /// meshes must have been uploaded ([`SceneRenderer::sync_meshes`]); parts
    /// whose material isn't are left out. Run it with [`BakeJob::step`].
    pub fn start_bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut input: BakeInput<'_>,
    ) -> BakeJob {
        if self.baker.is_none() {
            self.baker = Some(Baker::new(device, self));
        }
        if !input.views.is_empty() && self.baker.as_ref().is_some_and(|b| b.views.is_none()) {
            let pipeline = ViewPipeline::new(device, self);
            self.baker.as_mut().expect("made above").views = Some(pipeline);
        }
        let maps = self.bake_light_maps(device, queue, &mut input);
        let BakeMaps {
            sun_maps,
            sun_buffer,
            sky_maps,
            sky_buffer,
        } = maps;
        let BakeInput {
            placement,
            layer,
            lighting,
            settings,
            views,
            drawn,
            ..
        } = input;
        let exposure = lighting.exposure.exp2();
        let tone = crate::scene::tone_mapping_mode(lighting.tone_mapping) as f32;
        let views = (!views.is_empty()).then(|| {
            let light = ViewLight {
                lighting,
                sun_buffer: &sun_buffer,
                sun_maps: &sun_maps,
                sky_buffer: &sky_buffer,
                sky_maps: &sky_maps,
                params: [exposure, tone, settings.min_roughness],
            };
            MeshViews::new(device, queue, self, views, drawn, &light)
        });
        let baker = self.baker.as_ref().expect("made above");

        let camera = FrameCamera {
            view_proj: glam::Mat4::IDENTITY,
            eye: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            orthographic: false,
        };
        // The frame's shadow map is off: the sun's maps above stand in.
        let frame = self.frame_uniform(lighting, &ShadowMap::NONE, &camera, None, Vec3::ZERO);
        queue.write_buffer(&baker.frame_buffer, 0, bytemuck::bytes_of(&frame));
        let frame_group = FrameBindings {
            buffer: &baker.frame_buffer,
            environment: &self.environment.gpu,
            env_sampler: &self.environment.sampler,
            shadow_view: &baker.no_shadow,
            shadow_sampler: &self.shadow.sampler,
            sky_uniform: &sky_buffer,
            sky_maps: &sky_maps,
        }
        .bind_group(device, &self.frame.layout);

        let gpu = BakeBuffers::new(device, baker, settings, &sun_buffer, &sun_maps);

        let batches = batches(&placement, |id| self.cache.materials.contains_key(&id));
        let total = batches.iter().map(|b| b.samples.len()).sum();
        BakeJob {
            baked: vec![0.0; placement.samples.len() * BAKED_FLOATS],
            placement,
            layer: layer.clone(),
            settings: *settings,
            exposure,
            tone,
            batches,
            next: 0,
            in_flight: None,
            done: 0,
            total,
            frame_group,
            gpu,
            views,
        }
    }

    /// Bakes as [`SceneRenderer::start_bake`] does, waiting for the GPU.
    /// Not for the web, where waiting isn't possible.
    pub fn bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: BakeInput<'_>,
    ) -> Result<Baked, String> {
        let mut job = self.start_bake(device, queue, input);
        loop {
            if let Some(baked) = job.step(device, queue, self)? {
                return Ok(baked);
            }
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| e.to_string())?;
        }
    }
}

impl BakeJob {
    /// The fraction of the bake's samples read back.
    pub fn fraction(&self) -> f32 {
        self.done as f32 / self.total.max(1) as f32
    }

    /// Advances the bake without waiting: reads back the batch on the GPU if
    /// it's done and sends the next one. Returns the splats once all batches
    /// are back, and what draws the views asked for. `renderer` must be the
    /// one that started the bake.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SceneRenderer,
    ) -> Result<Option<Baked>, String> {
        if let Some((index, mapping)) = &self.in_flight {
            match mapping.poll(device) {
                None => return Ok(None),
                Some(false) => return Err("Reading the bake back from the GPU failed.".into()),
                Some(true) => {}
            }
            let range = self.batches[*index].samples.clone();
            let bytes = (range.len() * BAKED_FLOATS * 4) as u64;
            {
                let view = self
                    .gpu
                    .staging
                    .get_mapped_range(..bytes)
                    .map_err(|e| e.to_string())?;
                self.baked[range.start * BAKED_FLOATS..range.end * BAKED_FLOATS]
                    .copy_from_slice(bytemuck::cast_slice(&view));
            }
            self.gpu.staging.unmap();
            self.done += range.len();
            self.in_flight = None;
        }
        if self.next < self.batches.len() {
            self.send(device, queue, renderer)?;
            return Ok(None);
        }
        let cloud = to_cloud(&self.placement, &self.baked, &self.settings.style);
        Ok(Some(Baked {
            cloud,
            views: self.views.take(),
        }))
    }

    /// Sends batch `next` to the GPU and starts mapping its output.
    fn send(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &SceneRenderer,
    ) -> Result<(), String> {
        let baker = renderer.baker.as_ref().ok_or("The baker is gone.")?;
        let index = self.next;
        self.next += 1;
        let batch = &self.batches[index];
        let first = batch.samples.start;
        let gpu: Vec<GpuSample> = self.placement.samples[batch.samples.clone()]
            .iter()
            .map(GpuSample::from)
            .collect();
        queue.write_buffer(&self.gpu.samples, 0, bytemuck::cast_slice(&gpu));
        let stride = self.gpu.stride as usize;
        let mut params = vec![0u8; stride * batch.dispatches.len()];
        for (k, d) in batch.dispatches.iter().enumerate() {
            let part = &self.placement.parts[d.part];
            let uniform = BakeUniform {
                color: mat3_padded(self.layer.color * part.tint),
                params: [
                    self.layer.opacity * part.opacity,
                    self.exposure,
                    self.tone,
                    self.settings.min_roughness,
                ],
                range: [
                    (d.start - first) as u32,
                    (d.end - d.start) as u32,
                    baker.direction_count,
                    0,
                ],
            };
            params[k * stride..k * stride + size_of::<BakeUniform>()]
                .copy_from_slice(bytemuck::bytes_of(&uniform));
        }
        queue.write_buffer(&self.gpu.uniforms, 0, &params);

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&baker.pipeline);
            pass.set_bind_group(0, &self.frame_group, &[]);
            for (k, d) in batch.dispatches.iter().enumerate() {
                let id = self.placement.parts[d.part].material.id;
                let material = renderer
                    .cache
                    .materials
                    .get(&id)
                    .ok_or("A material of the mesh was removed during the bake.")?;
                pass.set_bind_group(1, &material.bind_group, &[]);
                pass.set_bind_group(2, &self.gpu.bind_group, &[(k * stride) as u32]);
                pass.dispatch_workgroups((d.end - d.start).div_ceil(64) as u32, 1, 1);
            }
        }
        let bytes = (batch.samples.len() * BAKED_FLOATS * 4) as u64;
        encoder.copy_buffer_to_buffer(&self.gpu.output, 0, &self.gpu.staging, 0, bytes);
        queue.submit([encoder.finish()]);
        self.in_flight = Some((index, Mapping::read(&self.gpu.staging, ..bytes)));
        Ok(())
    }
}
