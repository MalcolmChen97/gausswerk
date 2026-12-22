//! The depth maps a bake looks its light up in: the sun's, from points over
//! its disc, and the sky's, from all around.

use bytemuck::Zeroable;
use glam::Vec3;
use gw_core::mesh::Id;
use gw_core::sampling::GOLDEN_ANGLE;

use super::super::SceneRenderer;
use super::super::contact_shadows::{SkyUniform, depth_pass, sky_views};
use super::super::draws::Draws;
use super::super::shadows::{CasterPipelines, SHADOW_SIZE, draw_casters};
use super::{BakeInput, BakeSplats, Baker, SPLAT_SLOT, SunUniform};
use crate::splat::OCCLUDER_FORMAT;
use crate::splat::sun::OccluderView;

/// Sky directions of the bake's sky occlusion (the viewport's contact shadows
/// take [`super::super::contact_shadows::DIRECTIONS`]): fewer leave steps in
/// soft shadows, as each direction's shadow has a hard edge.
pub(super) const SKY_DIRECTIONS: usize = super::super::contact_shadows::MAX_DIRECTIONS;

/// Width and height of each sky direction's map.
const SKY_MAP_SIZE: u32 = 1024;

/// Points of the sun's disc with a shadow map each (`BakeSun` in `bake.wgsl`).
pub(super) const SUN_SAMPLES: usize = 16;

/// Width and height of each of the sun's maps.
const SUN_MAP_SIZE: u32 = SHADOW_SIZE;

/// The bake's maps: their range is the scene's size, which 16 bits resolve
/// finely enough (1/16000 of it), at half the memory of 32. The sun's maps
/// reach out to the splats around when those cast shadows, and a range
/// that long needs [`OCCLUDER_FORMAT`]'s 32 bits: the sun's lookups are
/// offset by 1.5 texels, which 16 bits stop resolving at about 50 times
/// the meshes' size.
pub(super) const MAP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;

/// A bake's sun and sky maps, with their uniforms.
pub(super) struct BakeMaps {
    pub(super) sun_maps: wgpu::TextureView,
    pub(super) sun_buffer: wgpu::Buffer,
    pub(super) sky_maps: wgpu::TextureView,
    pub(super) sky_buffer: wgpu::Buffer,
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
            let phi = j as f32 * GOLDEN_ANGLE;
            (dir * r.cos() + (a * phi.cos() + b * phi.sin()) * r.sin()).normalize()
        })
        .collect()
}

impl SceneRenderer {
    /// The bake's own sun and sky maps (the viewport redraws its shared
    /// ones every frame), drawn and sent at once, as the draw uniforms are
    /// shared with the viewport too. The baker must have been made.
    pub(super) fn bake_light_maps(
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
                let v = super::super::sun::region_view(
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
                    let meshes = &self.shadow.pipelines;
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
        pipelines: &CasterPipelines,
        light: &wgpu::BindGroup,
        maps: &MapSet<'_>,
        target: &wgpu::TextureView,
    ) {
        let mut pass = depth_pass(encoder, maps.label, target);
        draw_casters(
            &mut pass,
            &self.cache,
            pipelines,
            light,
            maps.draws,
            maps.items,
        );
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
