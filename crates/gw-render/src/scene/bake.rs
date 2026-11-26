//! Baking lit meshes into splat colors on the GPU (`bake.wgsl`): each
//! sample placed by `gw_core::bake::place` is shaded with the mesh pass's own
//! lighting from many directions and fitted with degree-3 spherical
//! harmonics.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use bytemuck::Zeroable;
use glam::Vec3;
use gw_core::SplatCloud;
use gw_core::bake::{BAKED_FLOATS, Placement, Sample, to_cloud};
use gw_core::mesh::Id;
use gw_core::primitive::SplatStyle;
use gw_core::views::ViewCamera;

use super::bake_views::{MeshViews, ViewLight, ViewPipeline};
use super::occlusion::{SkyUniform, depth_pass, merge_pipeline, sky_views};
use super::{
    Draws, FrameBindings, FrameCamera, Lighting, MeshDraw, SceneRenderer, lighting_source,
    mat3_padded,
};
use crate::LayerParams;
use crate::splat::sky::OCCLUDER_FORMAT;
use crate::splat::sun::OccluderView;
use crate::splat::{FrameParams, GpuSplats, SplatRenderer};

/// Nodes of the quadrature rule: Gauss-Legendre in cos θ (half of them are
/// shaded, the other half mirrored) times uniform in φ. Exact for
/// polynomials up to degree min(2 · 12 - 1, 24 - 1) = 23.
const THETA_NODES: usize = 12;
const PHI_NODES: usize = 24;

/// Samples per dispatch batch (and the size of the batch buffers).
const BATCH: usize = 1 << 16;
/// Dispatches (parts) per batch.
const MAX_JOBS: usize = 64;

/// Sky directions of the bake's sky occlusion (the viewport's contact
/// shadows take [`super::occlusion::DIRECTIONS`]): fewer leave steps in soft
/// shadows, as each direction's shadow has a hard edge.
const SKY_DIRECTIONS: usize = super::occlusion::MAX_DIRECTIONS;
/// Width and height of each sky direction's map (2 MB each).
const SKY_MAP_SIZE: u32 = 1024;
/// Points of the sun's disc with a shadow map each (`BakeSun` in `bake.wgsl`).
const SUN_SAMPLES: usize = 16;
/// Width and height of each of the sun's maps (8 MB each).
const SUN_MAP_SIZE: u32 = super::SHADOW_SIZE;
/// The bake's maps: their range is the scene's size, which 16 bits resolve
/// finely enough (1/16000 of it), at half the memory of 32. The sun's maps
/// reach out to the splats around when those cast shadows, and a range
/// that long needs [`OCCLUDER_FORMAT`]'s 32 bits: the sun's lookups are
/// offset by 1.5 texels, which 16 bits stop resolving at about 50 times
/// the meshes' size.
const MAP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;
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

/// A bake's sun and sky maps, with their uniforms.
struct BakeMaps {
    sun_maps: wgpu::TextureView,
    sun_buffer: wgpu::Buffer,
    sky_maps: wgpu::TextureView,
    sky_buffer: wgpu::Buffer,
}

/// A set of the bake's depth maps ([`SceneRenderer::bake_depth_maps`]).
struct MapSet<'a> {
    /// The meshes: each primitive with the offset of its uniforms in `draws`.
    items: &'a [(Id, u32)],
    draws: &'a wgpu::BindGroup,
    /// Each map's view, `size` texels square.
    views: Vec<OccluderView>,
    size: u32,
    /// Whether the maps need 32 bits when splats are in them.
    precise: bool,
    label: &'a str,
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
    map_pipeline: wgpu::RenderPipeline,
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
            size: size_of::<super::FrameUniform>() as u64,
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
        let map_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bake maps"),
            bind_group_layouts: &[
                Some(&renderer.shadow.frame_layout),
                Some(&renderer.draws.layout),
            ],
            immediate_size: 0,
        });
        let map_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shadow.wgsl").into()),
        });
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
            map_pipeline: super::shadow_pipeline(device, &map_layout, &map_module, MAP_FORMAT),
            merge: merge_pipeline(device, MAP_FORMAT),
            merge_precise: merge_pipeline(device, OCCLUDER_FORMAT),
            no_shadow,
            views: None,
        }
    }
}

/// Directions to [`SUN_SAMPLES`] points spread evenly over the sun's disc
/// around `dir` (a Vogel spiral), `size` degrees across; just `dir` if it
/// has no size.
fn sun_directions(dir: Vec3, size: f32) -> Vec<Vec3> {
    let dir = dir.normalize();
    let radius = (size.max(0.0) * 0.5).to_radians();
    if radius <= 0.0 {
        return vec![dir];
    }
    let (a, b) = dir.any_orthonormal_pair();
    (0..SUN_SAMPLES)
        .map(|j| {
            let r = radius * ((j as f32 + 0.5) / SUN_SAMPLES as f32).sqrt();
            let phi = j as f32 * 2.399_963;
            (dir * r.cos() + (a * phi.cos() + b * phi.sin()) * r.sin()).normalize()
        })
        .collect()
}

impl SceneRenderer {
    /// Draws the depth of `maps`' meshes, and of `splats` if given, into a
    /// layer of a new array of maps each, and returns a view of the whole
    /// array (one unused 1 × 1 layer if there are no views). Each map is
    /// sent to the GPU on its own, as the splats' uniforms for it are
    /// written with the queue.
    fn bake_depth_maps(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        baker: &Baker,
        maps: &MapSet<'_>,
        mut splats: Option<&mut BakeSplats<'_>>,
    ) -> wgpu::TextureView {
        let (size, layers) = match maps.views.len() {
            0 => (1, 1),
            n => (maps.size, n as u32),
        };
        let precise = maps.precise && splats.is_some();
        let format = if precise { OCCLUDER_FORMAT } else { MAP_FORMAT };
        let texture = depth_texture(device, maps.label, size, layers, format);
        // With splats, each map is merged from one of the meshes and one of
        // the splats, as contact shadows' are: the splats' pass clears its
        // target, and draws in a format of its own.
        let merged = splats.is_some().then(|| {
            let temp = |label| {
                depth_texture(device, label, size, 1, OCCLUDER_FORMAT)
                    .create_view(&Default::default())
            };
            let (mesh_map, splat_map) = (temp("bake map meshes"), temp("bake map splats"));
            let merge = if precise {
                &baker.merge_precise
            } else {
                &baker.merge
            };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(maps.label),
                layout: &merge.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&mesh_map),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&splat_map),
                    },
                ],
            });
            (mesh_map, splat_map, merge, group)
        });
        for (j, view) in maps.views.iter().enumerate() {
            let matrix = view.proj * view.view;
            let light = wgpu::util::DeviceExt::create_buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some(maps.label),
                    contents: bytemuck::bytes_of(&matrix.to_cols_array_2d()),
                    usage: wgpu::BufferUsages::UNIFORM,
                },
            );
            let light = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(maps.label),
                layout: &self.shadow.frame_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: light.as_entire_binding(),
                }],
            });
            let layer = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: j as u32,
                array_layer_count: Some(1),
                ..Default::default()
            });
            // Command buffers keep what they use alive, so the buffer, bind
            // group and view can go once recorded.
            let mut encoder = device.create_command_encoder(&Default::default());
            match (&mut splats, &merged) {
                (Some(s), Some((mesh_map, splat_map, merge, group))) => {
                    let meshes = &self.shadow.pipeline;
                    self.draw_map_meshes(&mut encoder, meshes, &light, maps, mesh_map);
                    s.renderer.draw_casting_occluders(
                        device,
                        queue,
                        &mut encoder,
                        s.splats,
                        s.frame,
                        SPLAT_SLOT,
                        view,
                        splat_map,
                    );
                    let mut pass = depth_pass(&mut encoder, maps.label, &layer);
                    pass.set_pipeline(merge);
                    pass.set_bind_group(0, group, &[]);
                    pass.draw(0..3, 0..1);
                }
                _ => {
                    let meshes = &baker.map_pipeline;
                    self.draw_map_meshes(&mut encoder, meshes, &light, maps, &layer);
                }
            }
            queue.submit([encoder.finish()]);
        }
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    }

    /// Records the depth of `maps`' meshes, seen as `light` (the shadow
    /// pass's group 0) says, into `target`, cleared first.
    fn draw_map_meshes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        light: &wgpu::BindGroup,
        maps: &MapSet<'_>,
        target: &wgpu::TextureView,
    ) {
        let mut pass = depth_pass(encoder, maps.label, target);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, light, &[]);
        for &(primitive, offset) in maps.items {
            let p = &self.cache.primitives[&primitive];
            pass.set_bind_group(1, maps.draws, &[offset]);
            pass.set_vertex_buffer(0, p.vertices.slice(..));
            pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..p.index_count, 0, 0..1);
        }
    }
}

/// An array of `layers` depth maps `size` texels square, to draw into and
/// sample.
fn depth_texture(
    device: &wgpu::Device,
    label: &str,
    size: u32,
    layers: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// Nodes and weights of Gauss-Legendre quadrature on -1..1 with `n` nodes.
fn gauss_legendre(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            // Newton's method on P_n from a good first guess.
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
            let mut derivative = 0.0;
            for _ in 0..100 {
                // P_n(x) and P_{n-1}(x) by the three-term recurrence.
                let (mut p, mut prev) = (1.0, 0.0);
                for k in 1..=n {
                    let k = k as f64;
                    (p, prev) = (((2.0 * k - 1.0) * x * p - (k - 1.0) * prev) / k, p);
                }
                derivative = n as f64 * (x * p - prev) / (x * x - 1.0);
                let step = p / derivative;
                x -= step;
                if step.abs() < 1e-15 {
                    break;
                }
            }
            (x, 2.0 / ((1.0 - x * x) * derivative * derivative))
        })
        .collect()
}

/// The shaded half of the quadrature rule: directions with z > 0 (in the
/// disc's frame) and weights for the whole sphere, as `bake.wgsl` reads them.
fn directions() -> Vec<[f32; 4]> {
    nodes().map(|n| n.map(|v| v as f32)).collect()
}

/// [`directions`] in full precision.
fn nodes() -> impl Iterator<Item = [f64; 4]> {
    gauss_legendre(THETA_NODES)
        .into_iter()
        .filter(|&(z, _)| z > 0.0)
        .flat_map(|(z, w)| {
            let r = (1.0 - z * z).sqrt();
            (0..PHI_NODES).map(move |j| {
                let phi = std::f64::consts::TAU * (j as f64 + 0.5) / PHI_NODES as f64;
                let weight = w * std::f64::consts::TAU / PHI_NODES as f64;
                [r * phi.cos(), r * phi.sin(), z, weight]
            })
        })
}

/// The table of `bake.wgsl`'s weighted fit (`fit`), for splats `thickness`
/// as thick as they're wide: per direction of [`directions`], then per side
/// (the direction, its mirror), the SH coefficients in the disc's frame
/// that a unit of color seen from there adds. Each direction weighs as
/// much as a splat shows from it, its ellipsoid's projected area:
/// √(z² + thickness² (1 - z²)) at height z over the disc. Round splats
/// (thickness 1) weigh the same from everywhere, and the fit is the plain
/// projection.
fn fit_table(thickness: f32) -> Vec<f32> {
    let t2 = f64::from(thickness.clamp(1e-3, 1.0)).powi(2);
    // Each node's weight and SH basis, at the direction from the eye.
    let rows: Vec<(f64, [f64; 16])> = nodes()
        .flat_map(|[x, y, z, w]| {
            [z, -z].map(|z| {
                let shown = (z * z + t2 * (1.0 - z * z)).sqrt();
                (w * shown, sh_basis([-x, -y, -z]))
            })
        })
        .collect();
    let mut gram = [[0.0f64; 16]; 16];
    for (w, b) in &rows {
        for (row, bi) in gram.iter_mut().zip(b) {
            for (g, bj) in row.iter_mut().zip(b) {
                *g += w * bi * bj;
            }
        }
    }
    let inverse = invert(gram);
    rows.iter()
        .flat_map(|(w, b)| {
            inverse.map(|row| (w * row.iter().zip(b).map(|(r, b)| r * b).sum::<f64>()) as f32)
        })
        .collect()
}

/// The SH basis exactly as `sh_basis` in `bake.wgsl` (and `eval_sh` in
/// `splat.wgsl`) evaluates it, at unit direction `d` from the eye.
fn sh_basis(d: [f64; 3]) -> [f64; 16] {
    let [x, y, z] = d;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let c1 = 0.4886025119029199;
    [
        0.28209479177387814,
        -c1 * y,
        c1 * z,
        -c1 * x,
        1.0925484305920792 * x * y,
        -1.0925484305920792 * y * z,
        0.31539156525252005 * (2.0 * zz - xx - yy),
        -1.0925484305920792 * x * z,
        0.5462742152960396 * (xx - yy),
        -0.5900435899266435 * y * (3.0 * xx - yy),
        2.890611442640554 * x * y * z,
        -0.4570457994644658 * y * (4.0 * zz - xx - yy),
        0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.4570457994644658 * x * (4.0 * zz - xx - yy),
        1.445305721320277 * z * (xx - yy),
        -0.5900435899266435 * x * (xx - 3.0 * yy),
    ]
}

/// The inverse of `m`, which is positive definite (a Gram matrix), by
/// Gauss-Jordan elimination.
fn invert(mut m: [[f64; 16]; 16]) -> [[f64; 16]; 16] {
    let mut inverse = [[0.0; 16]; 16];
    for (i, row) in inverse.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for col in 0..16 {
        // Positive definite: every pivot is positive without swapping rows.
        let pivot = m[col][col];
        for j in 0..16 {
            m[col][j] /= pivot;
            inverse[col][j] /= pivot;
        }
        for row in 0..16 {
            let factor = m[row][col];
            if row == col || factor == 0.0 {
                continue;
            }
            for j in 0..16 {
                m[row][j] -= factor * m[col][j];
                inverse[row][j] -= factor * inverse[col][j];
            }
        }
    }
    inverse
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
    // `while let` with `peek` takes as many consecutive dispatches as fit.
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

pub(super) const MAP_PENDING: u8 = 0;
pub(super) const MAP_OK: u8 = 1;
pub(super) const MAP_FAILED: u8 = 2;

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
    in_flight: Option<(usize, Arc<AtomicU8>)>,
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
        let frame = self.frame_uniform(lighting, &super::ShadowMap::NONE, &camera, None);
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

    /// The bake's own sun and sky maps (the viewport redraws its shared
    /// ones every frame), drawn and sent at once, as the draw uniforms are
    /// shared with the viewport too. The baker must have been made.
    fn bake_light_maps(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: &mut BakeInput<'_>,
    ) -> BakeMaps {
        if input.splats.as_ref().is_some_and(|s| !s.cast()) {
            input.splats = None;
        }
        if let Some(s) = &mut input.splats {
            // The maps draw the splats relighting's maps list.
            let mut encoder = device.create_command_encoder(&Default::default());
            self.list_relight_splats(device, queue, &mut encoder, s.renderer, s.splats, s.frame);
            queue.submit([encoder.finish()]);
        }
        let draws = self.write_draws(device, queue, input.shadow_casters, Vec3::ZERO);
        let baker = self.baker.as_ref().expect("made by the caller");
        let (sun_maps, sun_buffer) = self.bake_sun_maps(device, queue, baker, &draws, input);
        let (sky_maps, sky_buffer) = self.bake_sky_maps(device, queue, baker, input);
        BakeMaps {
            sun_maps,
            sun_buffer,
            sky_maps,
            sky_buffer,
        }
    }

    /// The sun's maps for a bake: a shadow map per point of its disc, of
    /// the opaque meshes in `draws` and `input`'s splats, and their uniform.
    fn bake_sun_maps(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        baker: &Baker,
        draws: &Draws,
        input: &mut BakeInput<'_>,
    ) -> (wgpu::TextureView, wgpu::Buffer) {
        let mut sun_uniform = SunUniform::zeroed();
        let mut views = Vec::new();
        if let Some(sun) = input
            .lighting
            .sun
            .filter(|s| s.shadows && draws.lo.x <= draws.hi.x)
        {
            let center = (draws.lo + draws.hi) * 0.5;
            let radius = ((draws.hi - draws.lo).length() * 0.5).max(1e-3);
            // Out to the farthest splat sunwards, past the meshes' sphere.
            let region = input.lighting.splat_shadow_region;
            let reach = |dir: Vec3| match (&input.splats, region) {
                (Some(_), Some((c, r))) => (c - center).dot(dir) + r - 2.0 * radius,
                _ => 0.0,
            };
            for (j, dir) in sun_directions(sun.direction, input.settings.sun_size)
                .into_iter()
                .enumerate()
            {
                let v = super::sun::region_view(
                    center,
                    radius,
                    reach(dir),
                    dir,
                    SUN_MAP_SIZE,
                    j as u32,
                );
                sun_uniform.matrices[j] = (v.proj * v.view).to_cols_array_2d();
                views.push(v);
            }
            sun_uniform.params = [
                views.len() as f32,
                2.0 * radius / SUN_MAP_SIZE as f32,
                0.0,
                0.0,
            ];
        }
        let opaque: Vec<(Id, u32)> = draws
            .items
            .iter()
            .filter(|i| !i.key.blend)
            .map(|i| (i.primitive, i.offset))
            .collect();
        let maps = MapSet {
            items: &opaque,
            draws: &self.draws.bind_group,
            views,
            size: SUN_MAP_SIZE,
            precise: true,
            label: "bake sun maps",
        };
        let sun_maps = self.bake_depth_maps(device, queue, baker, &maps, input.splats.as_mut());
        let sun_buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("bake sun"),
                contents: bytemuck::bytes_of(&sun_uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        (sun_maps, sun_buffer)
    }

    /// The sky's maps for a bake: of the meshes that block it (as contact
    /// shadows pick them) and `input`'s splats, over the meshes and the
    /// samples, from directions all over the upper hemisphere, and their
    /// uniform.
    fn bake_sky_maps(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        baker: &Baker,
        input: &mut BakeInput<'_>,
    ) -> (wgpu::TextureView, wgpu::Buffer) {
        let casters = self.sky_casters(input.shadow_casters);
        let mut sky_uniform = SkyUniform::zeroed();
        let mut views = Vec::new();
        let caster_draws = self.draws.buffer_for(
            device,
            (casters.uniforms.len() as u64 / self.draws.stride).max(1),
        );
        let blocked = !casters.items.is_empty() || input.splats.is_some();
        if input.settings.sky_occlusion && blocked {
            queue.write_buffer(&caster_draws.0, 0, &casters.uniforms);
            let (lo, hi) = input
                .placement
                .samples
                .iter()
                .fold((casters.lo, casters.hi), |(lo, hi), s| {
                    (lo.min(s.position), hi.max(s.position))
                });
            let up = (input.lighting.environment_rotation.transpose() * Vec3::Y).normalize();
            // The meshes are all in the box; splats around it block the sky
            // as far out as they do for meshes in the viewport.
            let reach = match input.splats {
                Some(_) => input.lighting.contact_shadows.unwrap_or_default().reach,
                None => 0.0,
            };
            let sky = sky_views(lo, hi, up, 0.0, reach, SKY_DIRECTIONS, SKY_MAP_SIZE);
            sky_uniform = SkyUniform::new(&sky, up);
            views = sky
                .iter()
                .map(|v| OccluderView {
                    view: v.view,
                    proj: v.proj,
                    far: v.far,
                    size: SKY_MAP_SIZE,
                    seed: v.seed,
                })
                .collect();
        }
        let maps = MapSet {
            items: &casters.items,
            draws: &caster_draws.1,
            views,
            size: SKY_MAP_SIZE,
            precise: false,
            label: "bake sky maps",
        };
        let sky_maps = self.bake_depth_maps(device, queue, baker, &maps, input.splats.as_mut());
        let sky_buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("bake sky"),
                contents: bytemuck::bytes_of(&sky_uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        (sky_maps, sky_buffer)
    }
}

impl BakeJob {
    /// The fraction of the bake done: its samples, then its views (a
    /// tenth of the work, if any).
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
        if let Some((index, status)) = &self.in_flight {
            // Natively, mapping callbacks only run when the device is
            // polled; on the web the browser runs them between frames.
            let _ = device.poll(wgpu::PollType::Poll);
            match status.load(Ordering::Acquire) {
                MAP_PENDING => return Ok(None),
                MAP_FAILED => return Err("Reading the bake back from the GPU failed.".into()),
                _ => {}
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
        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        // The callback may run on another thread (natively), so it gets its
        // own reference-counted handle to the status.
        let callback_status = Arc::clone(&status);
        self.gpu
            .staging
            .map_async(wgpu::MapMode::Read, ..bytes, move |result| {
                let value = if result.is_ok() { MAP_OK } else { MAP_FAILED };
                callback_status.store(value, Ordering::Release);
            });
        self.in_flight = Some((index, status));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauss_legendre_integrates_polynomials() {
        let rule = gauss_legendre(THETA_NODES);
        assert!((rule.iter().map(|r| r.1).sum::<f64>() - 2.0).abs() < 1e-12);
        // ∫ x^22 over -1..1 = 2 / 23.
        let integral: f64 = rule.iter().map(|(x, w)| w * x.powi(22)).sum();
        assert!((integral - 2.0 / 23.0).abs() < 1e-12);
    }

    /// The weighted fit gives back any function of degree 3 (in the disc's
    /// frame), and for round splats it's the plain projection.
    #[test]
    fn the_fit_table_fits_degree_3_exactly() {
        let wanted: [f64; 16] = std::array::from_fn(|i| ((i * 7 + 3) % 11) as f64 / 10.0 - 0.5);
        for thickness in [0.01, 0.1, 1.0] {
            let table = fit_table(thickness);
            let mut fitted = [0.0f64; 16];
            for (k, [x, y, z, _]) in nodes().enumerate() {
                for (side, z) in [z, -z].into_iter().enumerate() {
                    let b = sh_basis([-x, -y, -z]);
                    let color: f64 = b.iter().zip(&wanted).map(|(b, c)| b * c).sum();
                    let row = &table[(2 * k + side) * 16..][..16];
                    for (f, r) in fitted.iter_mut().zip(row) {
                        *f += color * f64::from(*r);
                    }
                }
            }
            for (f, w) in fitted.iter().zip(&wanted) {
                assert!((f - w).abs() < 1e-4, "thickness {thickness}: {f} vs {w}");
            }
        }
        let round = fit_table(1.0);
        for (k, [x, y, z, w]) in nodes().enumerate() {
            let b = sh_basis([-x, -y, -z]);
            for (i, b) in b.iter().enumerate() {
                assert!((f64::from(round[32 * k + i]) - w * b).abs() < 1e-5);
            }
        }
    }

    /// The rule, rotated anywhere, keeps the SH basis orthonormal: so
    /// projecting at world directions is the exact least-squares fit.
    #[test]
    fn rotated_rule_keeps_the_basis_orthonormal() {
        let rotation = glam::DQuat::from_euler(glam::EulerRot::YXZ, 0.7, -1.1, 0.4);
        let mut gram = [[0.0f64; 16]; 16];
        for d in directions() {
            let w = f64::from(d[3]);
            for z in [d[2], -d[2]] {
                let local = glam::DVec3::new(f64::from(d[0]), f64::from(d[1]), f64::from(z));
                let b = sh_basis((rotation * local).to_array());
                for (row, bi) in gram.iter_mut().zip(b) {
                    for (g, bj) in row.iter_mut().zip(b) {
                        *g += w * bi * bj;
                    }
                }
            }
        }
        for (i, row) in gram.iter().enumerate() {
            for (j, g) in row.iter().enumerate() {
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((g - expected).abs() < 1e-5, "{i} {j}: {g}");
            }
        }
    }
}
