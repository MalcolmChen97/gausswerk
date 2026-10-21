use super::*;
use crate::SplatCloud;
use crate::primitive::logit;
use crate::progress::Progress;

const C0: f32 = 0.282_094_8;

/// SH DC coefficients for display color `c`.
fn dc(c: Vec3) -> [f32; 3] {
    ((c - Vec3::splat(0.5)) / C0).into()
}

/// Flat splats on a sphere of `radius` (Fibonacci spiral), facing out, in
/// color `color`.
fn shell(radius: f32, count: usize, color: Vec3) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(count, 0);
    let spacing = (4.0 * std::f32::consts::PI * radius * radius / count as f32).sqrt();
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    for i in 0..count {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
        let r = (1.0 - y * y).sqrt();
        let phi = golden * i as f32;
        let n = Vec3::new(r * phi.cos(), y, r * phi.sin());
        let rot = Quat::from_rotation_arc(Vec3::Z, n);
        cloud.positions.push((n * radius).into());
        cloud
            .scales
            .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
        cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
        cloud.opacities.push(logit(0.9));
        cloud.sh_dc.push(dc(color));
    }
    cloud
}

fn sphere_cloud(radius: f32, count: usize) -> SplatCloud {
    shell(radius, count, Vec3::X)
}

/// Flat splats on the faces of a cube of half size `half`.
fn cube_cloud(half: f32, per_side: usize) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(6 * per_side * per_side, 0);
    let spacing = 2.0 * half / per_side as f32;
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let mut n = Vec3::ZERO;
            n[axis] = sign;
            let rot = Quat::from_rotation_arc(Vec3::Z, n);
            for i in 0..per_side {
                for j in 0..per_side {
                    let u = -half + (i as f32 + 0.5) * spacing;
                    let v = -half + (j as f32 + 0.5) * spacing;
                    let mut p = Vec3::ZERO;
                    p[axis] = sign * half;
                    p[(axis + 1) % 3] = u;
                    p[(axis + 2) % 3] = v;
                    cloud.positions.push(p.into());
                    cloud
                        .scales
                        .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
                    cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
                    cloud.opacities.push(logit(0.95));
                    cloud.sh_dc.push(dc(Vec3::new(0.2, 0.6, 0.3)));
                }
            }
        }
    }
    cloud
}

fn mesh_with(cloud: SplatCloud, empty: EmptySpace, settings: MeshSettings) -> SplatMesh {
    let doc = Document::new(cloud, "test");
    MeshSource::gather(&doc)
        .unwrap()
        .mesh(&settings, empty, Progress::default().span(0.0, 1.0))
        .unwrap()
        .unwrap()
}

/// At 64 cells, without simplifying (to measure the surface itself).
fn mesh(cloud: SplatCloud, empty: EmptySpace) -> SplatMesh {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    mesh_with(cloud, empty, settings)
}

/// Signed volume (positive when faces point outwards) and the mean and
/// spread of the vertices' distances from the origin.
fn measure(m: &SplatMesh) -> (f32, f32, f32) {
    let p = |i: u32| Vec3::from(m.positions[i as usize]);
    let volume: f32 = m
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| p(t[0]).dot(p(t[1]).cross(p(t[2]))) / 6.0)
        .sum();
    let d: Vec<f32> = m
        .positions
        .iter()
        .map(|&v| Vec3::from(v).length())
        .collect();
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    let spread = d.iter().map(|v| (v - mean).abs()).fold(0.0, f32::max);
    (volume, mean, spread)
}

/// Every edge is shared by exactly two triangles, in opposite directions.
fn is_closed(m: &SplatMesh) -> bool {
    let mut edges = HashMap::new();
    for t in m.indices.as_chunks::<3>().0 {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
        }
    }
    edges
        .iter()
        .all(|(&(a, b), &n)| n == 1 && edges.get(&(b, a)) == Some(&1))
}

const SPHERE: f32 = 4.0 / 3.0 * std::f32::consts::PI;

#[test]
fn shell_of_splats_becomes_one_closed_outward_surface() {
    let m = mesh(sphere_cloud(1.0, 20_000), EmptySpace::Outside);
    let (volume, mean, spread) = measure(&m);
    assert!(is_closed(&m), "mesh has holes or bad edges");
    // One surface (a back sheet would cancel the volume), facing out.
    assert!((volume / SPHERE - 1.0).abs() < 0.1, "volume {volume}");
    assert!((mean - 1.0).abs() < 0.05, "mean radius {mean}");
    assert!(spread < 0.06, "radius spread {spread}");
    // Red, as the splats.
    let c = m.colors[0];
    assert!(c[0] > 0.9 && c[1] < 0.05 && c[2] < 0.05, "color {c:?}");
}

#[test]
fn carving_from_inside_gives_the_inner_surface() {
    let m = mesh(sphere_cloud(1.0, 20_000), EmptySpace::Around(Vec3::ZERO));
    let (volume, mean, _) = measure(&m);
    assert!(is_closed(&m));
    // Faces point into the empty space inside: negative volume.
    assert!((volume / SPHERE + 1.0).abs() < 0.1, "volume {volume}");
    assert!(mean < 1.0, "mean radius {mean}");
}

#[test]
fn without_carving_a_shell_has_two_sides() {
    let m = mesh(sphere_cloud(1.0, 20_000), EmptySpace::Off);
    let (volume, _, _) = measure(&m);
    // Outer and inner sheet: the volume is only the shell's.
    assert!(volume.abs() < 0.25 * SPHERE, "volume {volume}");
}

#[test]
fn thin_parts_sticking_out_are_kept() {
    // A chimney: a thin column of 60 splats (0.3 %) rising out of the top.
    let mut cloud = sphere_cloud(1.0, 20_000);
    for i in 0..60 {
        let y = 0.8 + 0.7 * i as f32 / 59.0;
        for (dx, dz) in [(-0.04, 0.0), (0.04, 0.0), (0.0, -0.04), (0.0, 0.04)] {
            cloud.positions.push([0.3 + dx, y, dz]);
            cloud.scales.push([0.04f32.ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(logit(0.95));
            cloud.sh_dc.push([0.0; 3]);
        }
    }
    let m = mesh(cloud, EmptySpace::Outside);
    let top = m.positions.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
    assert!(top > 1.45, "the chimney is cut at {top}");
}

#[test]
fn floaters_are_dropped() {
    let mut cloud = sphere_cloud(1.0, 20_000);
    let mut floater = sphere_cloud(0.1, 300);
    for p in &mut floater.positions {
        p[0] += 1.6;
    }
    cloud.append(&floater);
    let m = mesh(cloud, EmptySpace::Outside);
    assert_eq!(m.pieces_removed, 1);
    assert!(m.positions.iter().all(|&p| Vec3::from(p).length() < 1.2));
}

#[test]
fn a_cell_size_is_kept_whatever_is_meshed() {
    // A big and a small part of a scene, meshed one by one with the same
    // cell size, get the same cells (and so the same detail).
    let settings = MeshSettings {
        cells: Cells::Size(0.03),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    let big = mesh_with(sphere_cloud(1.0, 20_000), EmptySpace::Outside, settings);
    let small = mesh_with(sphere_cloud(0.3, 5_000), EmptySpace::Outside, settings);
    assert_eq!((big.cell, small.cell), (0.03, 0.03));
    assert!(is_closed(&big) && is_closed(&small));
    // A count instead spreads the cells over what's meshed.
    let counted = mesh_with(
        sphere_cloud(0.3, 5_000),
        EmptySpace::Outside,
        MeshSettings {
            cells: Cells::Count(64),
            ..settings
        },
    );
    assert!(counted.cell < 0.015, "{}", counted.cell);
}

#[test]
fn tiles_stitch_into_one_closed_surface() {
    let settings = MeshSettings {
        cells: Cells::Count(96),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    let whole = mesh_with(sphere_cloud(1.0, 40_000), EmptySpace::Outside, settings);
    // Tiles of 20 cells: 5 × 5 × 5 of them.
    let tiled = mesh_with(
        sphere_cloud(1.0, 40_000),
        EmptySpace::Outside,
        MeshSettings {
            tile: 20,
            ..settings
        },
    );
    assert_eq!(whole.tiles, 1);
    assert!(tiled.tiles > 50, "{} tiles", tiled.tiles);
    assert!(is_closed(&tiled), "the seams have holes");
    // The same surface: the margins give each tile the same smoothing.
    assert_eq!(tiled.indices.len(), whole.indices.len());
    let (v_whole, _, _) = measure(&whole);
    let (v_tiled, _, _) = measure(&tiled);
    assert!(
        (v_tiled / v_whole - 1.0).abs() < 1e-3,
        "{v_tiled} vs {v_whole}"
    );
    // Simplified tiles still join up.
    let simplified = mesh_with(
        sphere_cloud(1.0, 40_000),
        EmptySpace::Outside,
        MeshSettings {
            tile: 20,
            simplify: 0.3,
            ..settings
        },
    );
    assert!(is_closed(&simplified), "the simplified seams have holes");
}

#[test]
fn simplifying_merges_flat_areas_and_keeps_the_shape() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    let full = mesh_with(cube_cloud(1.0, 120), EmptySpace::Outside, settings);
    let simple = mesh_with(
        cube_cloud(1.0, 120),
        EmptySpace::Outside,
        MeshSettings {
            simplify: 0.3,
            ..settings
        },
    );
    assert!(is_closed(&simple), "simplifying broke the surface");
    let (n_full, n_simple) = (full.indices.len() / 3, simple.indices.len() / 3);
    assert_eq!(simple.triangles_before, n_full);
    assert!(n_simple * 10 < n_full, "{n_full} → {n_simple} triangles");
    let (v_full, _, _) = measure(&full);
    let (v_simple, _, _) = measure(&simple);
    assert!(
        (v_simple / v_full - 1.0).abs() < 0.01,
        "{v_simple} vs {v_full}"
    );
}

#[test]
fn hidden_splats_dont_color_the_surface() {
    // A red shell over a white one a little inside, which only shows if
    // colors average everything around a vertex.
    let mut cloud = shell(1.0, 20_000, Vec3::X);
    cloud.append(&shell(0.975, 20_000, Vec3::ONE));
    let m = mesh(cloud, EmptySpace::Outside);
    let mean = m
        .colors
        .iter()
        .map(|c| Vec3::new(c[0], c[1], c[2]))
        .sum::<Vec3>()
        / m.colors.len() as f32;
    assert!(mean.x > 0.9 && mean.y < 0.03 && mean.z < 0.03, "{mean}");
}

#[test]
fn tiny_splats_count_by_their_size() {
    // A red shell with tiny black specks just in front of it, covering
    // about 5 % of it (like mortar lines or grass blades). Each speck is far
    // smaller than the cell a vertex's color averages over, so it should
    // only darken the red a little rather than paint the cell black.
    let mut cloud = shell(1.0, 20_000, Vec3::X);
    let mut specks = shell(1.003, 6_000, Vec3::ZERO);
    for s in &mut specks.scales {
        *s = [0.004f32.ln(); 3];
    }
    for o in &mut specks.opacities {
        *o = logit(0.99);
    }
    cloud.append(&specks);
    let m = mesh(cloud, EmptySpace::Outside);
    let mean = m
        .colors
        .iter()
        .map(|c| Vec3::new(c[0], c[1], c[2]))
        .sum::<Vec3>()
        / m.colors.len() as f32;
    // 5 % black on red: about 0.95 in display terms, 0.89 linear.
    assert!(mean.x > 0.75, "{mean}");
}

#[test]
fn mip_filtered_splats_are_dimmed_as_rendered() {
    // A Mip-Splatting filter far larger than a splat spreads it out and dims
    // it to almost nothing, so it must hardly darken the surface.
    let mut cloud = shell(1.0, 20_000, Vec3::X);
    let mut specks = shell(1.003, 20_000, Vec3::ZERO);
    for s in &mut specks.scales {
        *s = [0.002f32.ln(); 3];
    }
    cloud.append(&specks);
    let mut filter = vec![0.0; 20_000];
    filter.extend([0.05; 20_000]);
    cloud.filter_3d = Some(filter);
    let m = mesh(cloud, EmptySpace::Outside);
    let mean = m
        .colors
        .iter()
        .map(|c| Vec3::new(c[0], c[1], c[2]))
        .sum::<Vec3>()
        / m.colors.len() as f32;
    assert!(mean.x > 0.85, "{mean}");
}

#[test]
fn simplifying_keeps_color_edges() {
    // Half the cube red, half blue: the boundary must keep its vertices,
    // so colors don't bleed far across it.
    let mut cloud = cube_cloud(1.0, 120);
    for (p, c) in cloud.positions.iter().zip(&mut cloud.sh_dc) {
        *c = dc(if p[0] > 0.0 { Vec3::X } else { Vec3::Z });
    }
    let m = mesh_with(
        cloud,
        EmptySpace::Outside,
        MeshSettings {
            cells: Cells::Count(64),
            ..MeshSettings::default()
        },
    );
    // Vertices well away from x = 0 keep their side's color.
    for (p, c) in m.positions.iter().zip(&m.colors) {
        if p[0] > 0.1 {
            assert!(c[0] > 0.8 && c[2] < 0.2, "{p:?}: {c:?}");
        } else if p[0] < -0.1 {
            assert!(c[2] > 0.8 && c[0] < 0.2, "{p:?}: {c:?}");
        }
    }
}

mod layers {
    use super::*;

    /// A layer like real scans: in the z = 0 plane over [-1, 1]², `per_cell`
    /// tiny flat splats per grid cell area, centers spread along z with
    /// standard deviation `spread` cells.
    fn scan_layer(res: usize, per_cell: f32, spread: f32, seed: u64) -> SplatCloud {
        let cell = 2.0 / res as f32;
        let n = (per_cell * (res * res) as f32) as usize;
        let mut cloud = SplatCloud::with_capacity(n, 0);
        let mut s = seed;
        let mut rand = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 40) as f32) / (1u64 << 24) as f32
        };
        for i in 0..n {
            let (x, y) = (rand() * 2.0 - 1.0, rand() * 2.0 - 1.0);
            // Box–Muller.
            let g = (-2.0 * rand().max(1e-7).ln()).sqrt() * (std::f32::consts::TAU * rand()).cos();
            cloud.positions.push([x, y, g * spread * cell]);
            let size = 0.25 * cell * (0.5 + rand());
            cloud
                .scales
                .push([size, size * 0.7, size * 0.03].map(f32::ln));
            let rot =
                Quat::from_rotation_z(rand() * 6.0) * Quat::from_rotation_x((rand() - 0.5) * 0.6);
            cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
            let alpha = if i % 4 == 0 { 0.3 } else { 0.95 };
            cloud.opacities.push(logit(alpha));
            cloud.sh_dc.push([0.0; 3]);
        }
        cloud
    }

    /// Mean z of the upper and lower sheets, in cells, away from the edges.
    fn sheets(m: &SplatMesh) -> (f32, f32) {
        let (mut up, mut nu, mut down, mut nd) = (0.0, 0, 0.0, 0);
        for p in &m.positions {
            if p[0].abs() > 0.7 || p[1].abs() > 0.7 {
                continue;
            }
            if p[2] > 0.0 {
                up += p[2];
                nu += 1;
            } else {
                down += p[2];
                nd += 1;
            }
        }
        (
            up / nu.max(1) as f32 / m.cell,
            down / nd.max(1) as f32 / m.cell,
        )
    }

    #[test]
    fn fitting_puts_surfaces_in_the_middle_of_noisy_layers() {
        // Real scans: about a dozen tiny splats per cell, their centers
        // scattered ±1 cell or so around the surface.
        for (per_cell, spread) in [(12.0, 0.0), (12.0, 0.8), (12.0, 1.6), (3.0, 0.8)] {
            let settings = MeshSettings {
                cells: Cells::Count(128),
                fit: true,
                simplify: 0.0,
                ..MeshSettings::default()
            };
            let m = mesh_with(
                scan_layer(128, per_cell, spread, 7),
                EmptySpace::Off,
                settings,
            );
            let (up, down) = sheets(&m);
            // A sheet on each side, half a cell from the middle, however
            // far the outermost splats stick out.
            assert!(
                (up - 0.5).abs() < 0.25 && (down + 0.5).abs() < 0.25,
                "{per_cell} per cell, spread {spread}: sheets at {up} and {down} cells"
            );
        }
    }
}

/// What 24 cameras 4 away from the origin, looking at it, see of a sphere
/// of `radius` there: its depth in every pixel that shows it, as a perfect
/// render of the splats would.
fn sphere_views(radius: f64) -> ViewMaps {
    sphere_views_with(radius, None)
}

/// A cap of the sphere around +X (|cos| to it above this) whose splats are
/// too thin to show a surface.
const THIN_CAP: f64 = 0.85;

/// [`sphere_views`], but where the views see the cap of points `p` with
/// `p.x > THIN_CAP · |p|` (if `thin`) they show no surface, and with
/// `priors` their depth priors (exact, refit) do.
fn sphere_views_with(radius: f64, thin: Option<bool>) -> ViewMaps {
    use crate::capture::depth::{PriorPixel, ViewMap};
    use crate::capture::{Lens, Pose};
    use glam::{DMat3, DQuat, DVec2, DVec3};
    // A pixel about a lattice cell wide at the sphere (64 cells over ~2.6).
    let lens = Lens::pinhole(160, 120, DVec2::splat(150.0), DVec2::new(80.0, 60.0));
    let count = 24;
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    let views = (0..count)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f64 + 0.5) / count as f64;
            let r = (1.0 - y * y).sqrt();
            let phi = golden * i as f64;
            let eye = DVec3::new(r * phi.cos(), y, r * phi.sin()) * 4.0;
            // Rows of the world-to-camera rotation are the camera's axes.
            let z = (-eye).normalize();
            let x = z.cross(DVec3::Y).normalize();
            let axes = DMat3::from_cols(x, z.cross(x), z);
            let rotation = DQuat::from_mat3(&axes.transpose());
            let pose = Pose {
                rotation,
                translation: -(rotation * eye),
            };
            let mut depth = vec![f32::NAN; 160 * 120];
            let mut prior = Vec::new();
            for py in 0..120 {
                for px in 0..160 {
                    let pixel = DVec2::new(px as f64 + 0.5, py as f64 + 0.5);
                    let ray = lens.ray(pixel).unwrap();
                    let d = pose.to_world_direction(ray);
                    // |eye + t d| = radius.
                    let b = eye.dot(d);
                    let disc = b * b - (eye.length_squared() - radius * radius);
                    if disc <= 0.0 {
                        continue;
                    }
                    let t = -b - disc.sqrt();
                    let z = (t * ray.z) as f32;
                    let hit = eye + d * t;
                    let index = py * 160 + px;
                    match thin {
                        Some(priors) if hit.x > THIN_CAP * radius => {
                            if priors {
                                prior.push(PriorPixel {
                                    index: index as u32,
                                    depth: z,
                                    facing: (hit / radius).dot(d).abs() as f32,
                                });
                            }
                        }
                        _ => depth[index] = z,
                    }
                }
            }
            let mut map = ViewMap::from_depth(pose, lens.clone(), depth);
            map.prior = prior.into_iter().filter(|p| p.facing >= 0.2).collect();
            map.prior_error = 0.01;
            map
        })
        .collect();
    ViewMaps {
        world_from_layer: glam::Mat4::IDENTITY,
        views,
        priors_dropped: 0,
    }
}

fn mesh_seen(cloud: SplatCloud, views: Option<ViewMaps>, settings: MeshSettings) -> SplatMesh {
    let doc = Document::new(cloud, "test");
    let mut source = MeshSource::gather(&doc).unwrap();
    source.views = views;
    source
        .mesh(
            &settings,
            EmptySpace::Outside,
            Progress::default().span(0.0, 1.0),
        )
        .unwrap()
        .unwrap()
}

#[test]
fn views_put_the_surface_where_they_see_it() {
    // Puffy splats around a sphere of radius 1: thick along the normal, so
    // the opacity field's surface lies around their outermost parts.
    let mut cloud = sphere_cloud(1.0, 20_000);
    for s in &mut cloud.scales {
        s[2] = 0.05f32.ln();
    }
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    let (_, puffed, _) = measure(&mesh_seen(cloud.clone(), None, settings));
    assert!(puffed > 1.04, "without views: mean radius {puffed}");
    let seen = mesh_seen(cloud, Some(sphere_views(1.0)), settings);
    let (volume, mean, spread) = measure(&seen);
    assert_eq!(seen.views, 24);
    assert!(is_closed(&seen));
    assert!((volume / SPHERE - 1.0).abs() < 0.1, "volume {volume}");
    assert!((mean - 1.0).abs() < 0.01, "with views: mean radius {mean}");
    assert!(spread < 0.02, "radius spread {spread}");
}

#[test]
fn views_carve_floaters_they_saw_through() {
    let mut cloud = sphere_cloud(1.0, 20_000);
    let mut floater = sphere_cloud(0.15, 600);
    for p in &mut floater.positions {
        p[0] += 1.8;
    }
    cloud.append(&floater);
    // Small pieces are kept, so only the views can take the floater away.
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: 0.0,
        min_piece: 0.0,
        ..MeshSettings::default()
    };
    let far = |m: &SplatMesh| {
        m.positions
            .iter()
            .filter(|&&p| Vec3::from(p).length() > 1.4)
            .count()
    };
    let blind = mesh_seen(cloud.clone(), None, settings);
    assert!(far(&blind) > 50, "{}", far(&blind));
    // The views see the sphere only: they saw through the floater.
    let seen = mesh_seen(cloud, Some(sphere_views(1.0)), settings);
    assert!(seen.floaters > 0);
    assert_eq!(far(&seen), 0);
    assert!(is_closed(&seen));
}

/// The sphere of [`views_put_the_surface_where_they_see_it`] with the
/// splats on [`THIN_CAP`] too faint to make a surface, or gone (`deleted`).
fn capped_sphere(deleted: bool) -> SplatCloud {
    let cloud = sphere_cloud(1.0, 20_000);
    let mut out = SplatCloud::with_capacity(cloud.len(), 0);
    for i in 0..cloud.len() {
        let on_cap = cloud.positions[i][0] > THIN_CAP as f32;
        if on_cap && deleted {
            continue;
        }
        out.positions.push(cloud.positions[i]);
        out.scales.push(cloud.scales[i]);
        out.rotations.push(cloud.rotations[i]);
        let opacity = if on_cap {
            logit(0.06)
        } else {
            cloud.opacities[i]
        };
        out.opacities.push(opacity);
        out.sh_dc.push(cloud.sh_dc[i]);
    }
    out
}

#[test]
fn priors_fill_where_the_splats_are_thin_but_not_where_they_were_deleted() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: 0.0,
        ..MeshSettings::default()
    };
    // The faint cap leaves a hole: empty space floods in, leaving a shell.
    let views = sphere_views_with(1.0, Some(false));
    let (volume, _, _) = measure(&mesh_seen(capped_sphere(false), Some(views), settings));
    assert!(volume < 0.5 * SPHERE, "without priors: volume {volume}");
    // The views' priors see the cap, so the sphere is whole.
    let views = sphere_views_with(1.0, Some(true));
    let filled = mesh_seen(capped_sphere(false), Some(views.clone()), settings);
    let (volume, mean, spread) = measure(&filled);
    assert!(filled.prior_views > 0);
    assert!(is_closed(&filled));
    assert!(
        (volume / SPHERE - 1.0).abs() < 0.05,
        "with priors: volume {volume}"
    );
    assert!((mean - 1.0).abs() < 0.01, "with priors: mean radius {mean}");
    assert!(spread < 0.02, "with priors: radius spread {spread}");
    // Deleted, the cap's splats are gone: the priors still show it, but
    // they only fill near splats, so they don't bring it back.
    let (volume, _, _) = measure(&mesh_seen(capped_sphere(true), Some(views), settings));
    assert!(volume < 0.5 * SPHERE, "deleted: volume {volume}");
}
