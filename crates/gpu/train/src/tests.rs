//! The scene the trainer's tests share: a checkered grid of splats, and
//! views of the checkered square they make, which [`StoredViews`] hands the
//! trainer.

use glam::{Vec2, Vec3};
use gw_core::SplatCloud;
use gw_core::views::ViewCamera;

use super::{COLOR_FORMAT, DEPTH_FORMAT, MeshView, TrainViews, ViewTargets, to_cloud, to_params};

/// Views kept on the GPU, a layer each, copied into a job's targets as it
/// draws them.
pub(super) struct StoredViews {
    colors: wgpu::Texture,
    depths: wgpu::Texture,
    sizes: Vec<[u32; 2]>,
}

impl StoredViews {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, views: &[MeshView]) -> Self {
        let size = views.iter().fold([1, 1], |[w, h], v| {
            [w.max(v.camera.width), h.max(v.camera.height)]
        });
        let layers = |label, format, bytes: &dyn Fn(&MeshView) -> &[u8]| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: views.len().max(1) as u32,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (layer, view) in views.iter().enumerate() {
                let camera = &view.camera;
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer as u32,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytes(view),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(camera.width * 4),
                        rows_per_image: Some(camera.height),
                    },
                    wgpu::Extent3d {
                        width: camera.width,
                        height: camera.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            texture
        };
        Self {
            colors: layers("stored views", COLOR_FORMAT, &|v| {
                bytemuck::cast_slice(&v.pixels)
            }),
            depths: layers("stored view depths", DEPTH_FORMAT, &|v| {
                bytemuck::cast_slice(&v.depth)
            }),
            sizes: views
                .iter()
                .map(|v| [v.camera.width, v.camera.height])
                .collect(),
        }
    }
}

impl TrainViews for StoredViews {
    fn draw(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        index: usize,
        targets: &ViewTargets<'_>,
    ) {
        let [width, height] = self.sizes[index];
        for (from, to) in [
            (&self.colors, targets.colors),
            (&self.depths, targets.depths),
        ] {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: from,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: index as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                to.as_image_copy(),
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}

/// The cameras of `views`.
pub(super) fn cameras_of(views: &[MeshView]) -> Vec<ViewCamera> {
    views.iter().map(|v| v.camera).collect()
}

/// The grid's splats are this far apart, and [`CHECKER`] of them across
/// make a square of the checker.
const SPACING: f32 = 0.1;
const CHECKER: usize = 4;
/// The grid's SH DC colors, and what the renderer makes of them (0.5 plus
/// the DC's basis times it).
const ON: [f32; 3] = [1.2, -0.8, -0.8];
const OFF: [f32; 3] = [-0.8, -0.2, 1.2];

fn shown(dc: [f32; 3]) -> [f32; 3] {
    dc.map(|c| 0.5 + gw_core::encoding::SH_C0 * c)
}

/// A flat 20 × 20 grid of thin splats in the plane z = 0, colored by a
/// checker of 4 × 4 splats.
pub(super) fn grid() -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(400, 45);
    for y in 0..20 {
        for x in 0..20 {
            cloud
                .positions
                .push([x as f32 * SPACING, y as f32 * SPACING, 0.0]);
            cloud
                .scales
                .push([0.07f32.ln(), 0.07f32.ln(), 0.007f32.ln()]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(gw_core::encoding::logit(0.95));
            let on = (x / CHECKER + y / CHECKER).is_multiple_of(2);
            cloud.sh_dc.push(if on { ON } else { OFF });
            cloud.sh_rest.extend([0.0; 45]);
        }
    }
    cloud
}

/// `cloud` gray, half as opaque, too large and moved about: what training
/// starts from.
pub(super) fn disturbed(cloud: &SplatCloud) -> SplatCloud {
    let mut start = cloud.clone();
    for (i, p) in start.positions.iter_mut().enumerate() {
        let wobble = Vec2::new((i as f32 * 1.3).sin(), (i as f32 * 2.1).cos()) * 0.02;
        p[0] += wobble.x;
        p[1] += wobble.y;
    }
    for s in &mut start.scales {
        s[0] += 0.3;
        s[1] += 0.3;
    }
    start.sh_dc.fill([0.0; 3]);
    start.opacities.fill(gw_core::encoding::logit(0.5));
    start
}

/// 16 cameras around the grid, from 40° to 65° above it, 96 px square.
pub(super) fn cameras() -> Vec<ViewCamera> {
    let center = Vec3::new(0.95, 0.95, 0.0);
    (0..16)
        .map(|i| {
            let azimuth = i as f32 * std::f32::consts::TAU / 16.0;
            let elevation = (40.0 + 12.5 * (i % 3) as f32).to_radians();
            let dir = Vec3::new(
                azimuth.cos() * elevation.cos(),
                azimuth.sin() * elevation.cos(),
                elevation.sin(),
            );
            ViewCamera::look_to(center + dir * 3.2, -dir, Vec3::Z, 0.7, 96, 96)
        })
        .collect()
}

/// Where each pixel center of `camera` sees the plane z = 0, and how far
/// along the camera's view direction that is (infinite where it doesn't).
pub(super) fn plane_hits(camera: &ViewCamera) -> Vec<(Vec3, f32)> {
    let to_world = camera.view.inverse();
    let eye = to_world.w_axis.truncate();
    let (w, h) = (camera.width, camera.height);
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let ndc_x = 2.0 * (x as f32 + 0.5) / w as f32 - 1.0;
            let ndc_y = 1.0 - 2.0 * (y as f32 + 0.5) / h as f32;
            // A step of 1 along the view direction.
            let dir = to_world.transform_vector3(Vec3::new(
                ndc_x / camera.proj.x_axis.x,
                ndc_y / camera.proj.y_axis.y,
                -1.0,
            ));
            let t = -eye.z / dir.z;
            if t > 0.0 {
                (eye + dir * t, t)
            } else {
                (Vec3::NAN, f32::INFINITY)
            }
        })
        .collect()
}

/// Views from [`cameras`] of the checkered square [`grid`]'s splats cover,
/// as the app draws a mesh's: premultiplied, 8 bits, with its depths.
pub(super) fn checker_views() -> Vec<MeshView> {
    let half = SPACING / 2.0;
    let side = 20.0 * SPACING;
    let cell = CHECKER as f32 * SPACING;
    let [on, off] = [shown(ON), shown(OFF)];
    cameras()
        .into_iter()
        .map(|camera| {
            let (pixels, depth) = plane_hits(&camera)
                .into_iter()
                .map(|(p, t)| {
                    let (x, y) = (p.x + half, p.y + half);
                    if !(0.0..side).contains(&x) || !(0.0..side).contains(&y) {
                        return ([0; 4], f32::INFINITY);
                    }
                    let lit = ((x / cell) as usize + (y / cell) as usize).is_multiple_of(2);
                    let [r, g, b] = if lit { on } else { off }.map(|c| (c * 255.0).round() as u8);
                    ([r, g, b, 255], t)
                })
                .unzip();
            MeshView {
                camera,
                pixels,
                depth,
            }
        })
        .collect()
}

#[test]
fn params_hold_a_cloud_exactly() {
    let cloud = grid();
    let (back, kept) = to_cloud(&to_params(&cloud), super::rest_of(&cloud));
    assert_eq!(kept, (0..cloud.len() as u32).collect::<Vec<_>>());
    assert_eq!(back.positions, cloud.positions);
    assert_eq!(back.scales, cloud.scales);
    assert_eq!(back.rotations, cloud.rotations);
    assert_eq!(back.opacities, cloud.opacities);
    assert_eq!(back.sh_dc, cloud.sh_dc);
    assert_eq!(back.sh_rest, cloud.sh_rest);
}

/// SH beyond a cloud's degree aren't trained, nor handed back; faint
/// splats are left out, and the rest say where they came from.
#[test]
fn the_sh_degree_is_kept_and_faint_splats_dropped() {
    let rates = super::rates(3);
    let sh = super::SH;
    assert!(rates[sh..sh + 3 * 4].iter().all(|&r| r > 0.0));
    assert!(rates[sh + 3 * 4..].iter().all(|&r| r == 0.0));
    assert!(super::rates(15)[sh..].iter().all(|&r| r > 0.0));

    let mut cloud = grid();
    cloud.opacities[1] = gw_core::encoding::logit(0.001);
    let (back, kept) = to_cloud(&to_params(&cloud), 3);
    assert_eq!(back.sh_rest_count(), 9);
    assert_eq!(back.len(), cloud.len() - 1);
    assert_eq!(&kept[..3], &[0, 2, 3]);
    // Channel-major, as the cloud's: red's first three past the DC.
    let (row, own) = (back.sh_rest.row(0), cloud.sh_rest.row(0));
    assert_eq!(row[..3], own[..3]);
    assert_eq!(row[3..6], own[15..18]);
}

#[test]
fn views_are_held_out_one_in_eight_up_to_32() {
    for (count, held) in [(5, 5), (8, 1), (64, 8), (256, 32), (257, 29), (2000, 32)] {
        let (train, out) = super::split_views(count);
        assert_eq!(out.len(), held, "{count} views");
        if count >= 8 {
            assert_eq!(train.len() + out.len(), count);
            // Spread over all of them, not bunched at the start.
            assert!(
                out.last()
                    .is_some_and(|&last| last + count / held > count - 1)
            );
        }
    }
}
