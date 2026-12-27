use std::collections::HashMap;

use glam::Quat;
use gw_core::SplatCloud;
use gw_core::encoding::{logit, rgb_to_sh_dc};
use gw_core::progress::Progress;
use gw_core::sampling::sphere_directions;

use super::*;

/// Flat splats on a sphere of `radius` (Fibonacci spiral), facing out, in
/// color `color`.
fn shell(radius: f32, count: usize, color: Vec3) -> SplatCloud {
    shell_where(radius, count, color, |_| true)
}

/// [`shell`], but only where `keep` holds for the direction from the center.
fn shell_where(radius: f32, count: usize, color: Vec3, keep: impl Fn(Vec3) -> bool) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(count, 0);
    let spacing = (4.0 * std::f32::consts::PI * radius * radius / count as f32).sqrt();
    for n in sphere_directions(count).filter(|&n| keep(n)) {
        let rot = Quat::from_rotation_arc(Vec3::Z, n);
        cloud.positions.push((n * radius).into());
        cloud
            .scales
            .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
        cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
        cloud.opacities.push(logit(0.9));
        cloud.sh_dc.push(rgb_to_sh_dc(color));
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
                    cloud.sh_dc.push(rgb_to_sh_dc(Vec3::new(0.2, 0.6, 0.3)));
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
        simplify: Width::Cells(0.0),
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
        simplify: Width::Cells(0.0),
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
fn samples_lie_on_multiples_of_the_cell_size() {
    // So parts of a scene meshed one by one share their samples.
    for shift in [0.0, 0.0137, -2.41] {
        let mut cloud = sphere_cloud(0.5, 2_000);
        for p in &mut cloud.positions {
            p[0] += shift;
        }
        let source = MeshSource::gather(&Document::new(cloud, "test")).unwrap();
        let ids = source.ids(&MeshSettings::default());
        let grid = Grid::lattice(&source.blobs, &ids, Cells::Size(0.03)).unwrap();
        for a in 0..3 {
            let k = grid.origin[a] / 0.03;
            assert!(
                (k - k.round()).abs() < 1e-3,
                "shift {shift}: origin {k} cells"
            );
        }
    }
}

#[test]
fn with_nothing_selected_a_layers_splats_are_gathered() {
    let mut doc = Document::new(sphere_cloud(0.5, 2_000), "test");
    doc.add_layer(
        gw_core::Layer::new("second"),
        SplatCloud::default(),
        gw_core::SplatState::default(),
        usize::MAX,
    );
    doc.move_to_layer(&(0..500).collect::<Vec<u32>>(), 1);
    let source = MeshSource::gather_in(&doc, 1).unwrap();
    assert!(!source.from_selection);
    assert_eq!(source.blobs.len(), 500);
    assert_eq!(MeshSource::gather(&doc).unwrap().blobs.len(), 2_000);
    // The other layer's splats block.
    let source = MeshSource::gather_with_blockers(&doc, Some(1)).unwrap();
    assert_eq!((source.blobs.len(), source.blockers), (2_000, 1_500));
    // A selection, which lies in the active layer, is gathered instead.
    doc.set_flags(&[600, 601], gw_core::SplatState::SELECTED, true);
    let source = MeshSource::gather_in(&doc, 1).unwrap();
    assert!(source.from_selection);
    assert_eq!(source.blobs.len(), 2);
}

/// Meshes `cloud` with the splats `select` picks selected, the others
/// blocking (`blockers`) or left out.
fn mesh_selected(
    cloud: SplatCloud,
    select: impl Fn(Vec3) -> bool,
    blockers: bool,
    settings: MeshSettings,
) -> (SplatMesh, usize) {
    let picked: Vec<u32> = (0..cloud.len() as u32)
        .filter(|&i| select(cloud.positions[i as usize].into()))
        .collect();
    let mut doc = Document::new(cloud, "test");
    doc.set_flags(&picked, gw_core::SplatState::SELECTED, true);
    let source = if blockers {
        MeshSource::gather_with_blockers(&doc, None)
    } else {
        MeshSource::gather(&doc)
    }
    .unwrap();
    let mesh = source
        .mesh(
            &settings,
            EmptySpace::Outside,
            Progress::default().span(0.0, 1.0),
        )
        .unwrap()
        .unwrap();
    (mesh, source.blockers)
}

/// The share of the surface's area facing the origin rather than away.
fn facing_in(m: &SplatMesh) -> f32 {
    let p = |i: u32| Vec3::from(m.positions[i as usize]);
    let (mut inward, mut total) = (0.0, 0.0);
    for t in m.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(p);
        let n = (b - a).cross(c - a);
        let area = n.length();
        total += area;
        if n.dot(a + b + c) < 0.0 {
            inward += area;
        }
    }
    inward / total
}

#[test]
fn a_part_meshed_with_the_rest_blocking_is_the_whole_mesh_cut_there() {
    let settings = MeshSettings {
        cells: Cells::Size(0.04),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let top = |p: Vec3| p.y > 0.0;
    let whole = mesh_with(cube_cloud(1.0, 100), EmptySpace::Outside, settings);
    let (part, blockers) = mesh_selected(cube_cloud(1.0, 100), top, true, settings);
    let (rest, _) = mesh_selected(cube_cloud(1.0, 100), |p| !top(p), true, settings);
    assert!(blockers > 20_000, "{blockers} blockers");
    assert!(is_closed(&whole) && !is_closed(&part));

    // The same vertices: the lattice covers the blockers too, and the field
    // and smoothing see them.
    let bits = |p: &[f32; 3]| p.map(f32::to_bits);
    let vertices: std::collections::HashSet<[u32; 3]> = whole.positions.iter().map(bits).collect();
    assert!(part.positions.iter().all(|p| vertices.contains(&bits(p))));
    assert!(part.positions.iter().all(|p| p[1] > -0.1));
    assert_eq!(facing_in(&part), 0.0, "the inside became a surface");
    // The two parts split the whole between them.
    let (a, b, all) = (part.indices.len(), rest.indices.len(), whole.indices.len());
    assert!((a + b).abs_diff(all) <= all / 1000, "{a} + {b} vs {all}");

    // Without blockers, the cut opens the cube's shell, and the flood fill
    // carves out its inside.
    let (alone, none) = mesh_selected(cube_cloud(1.0, 100), top, false, settings);
    assert_eq!(none, 0);
    assert!(facing_in(&alone) > 0.3, "{}", facing_in(&alone));
}

#[test]
fn blocking_plugs_keep_the_flood_out_but_arent_meshed() {
    // A ball with a window at +x, and a plug of splats inside it.
    let mut cloud = SplatCloud::with_capacity(25_000, 0);
    let ball = sphere_cloud(1.0, 20_000);
    for k in (0..ball.len()).filter(|&k| ball.positions[k][0] < 0.8) {
        cloud.positions.push(ball.positions[k]);
        cloud.scales.push(ball.scales[k]);
        cloud.rotations.push(ball.rotations[k]);
        cloud.opacities.push(ball.opacities[k]);
        cloud.sh_dc.push(ball.sh_dc[k]);
    }
    let plug = |p: Vec3| p.x < 0.705 && p.x > 0.695;
    let spacing = 0.02;
    let rot = Quat::from_rotation_arc(Vec3::Z, Vec3::X);
    for i in -35..=35 {
        for j in -35..=35 {
            let (y, z) = (i as f32 * spacing, j as f32 * spacing);
            if y * y + z * z > 0.7 * 0.7 {
                continue;
            }
            cloud.positions.push([0.7, y, z]);
            cloud
                .scales
                .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
            cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
            cloud.opacities.push(logit(0.95));
            cloud.sh_dc.push(rgb_to_sh_dc(Vec3::ONE));
        }
    }
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let ball_only = |p: Vec3| !plug(p);
    // The plug's face, well inside the window.
    let on_plug = |m: &SplatMesh| {
        m.positions
            .iter()
            .filter(|p| p[0] > 0.6 && p[1].hypot(p[2]) < 0.4)
            .count()
    };

    // Left out, the plug lets the flood in through the window.
    let (open, _) = mesh_selected(cloud.clone(), ball_only, false, settings);
    assert!(facing_in(&open) > 0.3, "{}", facing_in(&open));
    // Meshed, it closes the ball.
    let (closed, _) = mesh_selected(cloud.clone(), |_| true, false, settings);
    assert!(facing_in(&closed) < 0.01 && on_plug(&closed) > 0);
    // Blocking, it closes the ball but its face goes.
    let (blocked, blockers) = mesh_selected(cloud, ball_only, true, settings);
    assert!(blockers > 3000, "{blockers} blockers");
    assert!(facing_in(&blocked) < 0.01, "{}", facing_in(&blocked));
    assert_eq!(on_plug(&blocked), 0);
}

#[test]
fn tiles_stitch_into_one_closed_surface() {
    let settings = MeshSettings {
        cells: Cells::Count(96),
        simplify: Width::Cells(0.0),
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
            simplify: Width::Cells(0.3),
            ..settings
        },
    );
    assert!(is_closed(&simplified), "the simplified seams have holes");
}

/// Half the width of [`slit_ball`]'s slit: wide enough for the flood fill
/// at [`slit_settings`]' cells, but not at its coarse lattice's.
const SLIT: f32 = 0.05;

/// Whether `p` is in a slit `2 × half` wide around +X.
fn in_slit(p: Vec3, half: f32) -> bool {
    p.x >= 0.5 && p.z.abs() <= half
}

/// A ball of radius 1 with a slit `2 × half` wide around +X.
fn slit_ball(half: f32) -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(40_000, 0);
    let ball = sphere_cloud(1.0, 40_000);
    for k in (0..ball.len()).filter(|&k| !in_slit(ball.positions[k].into(), half)) {
        cloud.positions.push(ball.positions[k]);
        cloud.scales.push(ball.scales[k]);
        cloud.rotations.push(ball.rotations[k]);
        cloud.opacities.push(ball.opacities[k]);
        cloud.sh_dc.push(ball.sh_dc[k]);
    }
    cloud
}

fn slit_settings() -> MeshSettings {
    MeshSettings {
        cells: Cells::Count(96),
        simplify: Width::Cells(0.0),
        coarse: 4,
        ..MeshSettings::default()
    }
}

/// Tiles that each flooded their own fine samples would disagree: those
/// with [`slit_ball`]'s slit in reach would carve their part of the inside
/// and the others fill theirs, leaving an inner shell in some tiles and not
/// in others.
#[test]
fn what_the_coarse_pass_finds_enclosed_stays_filled_in_every_tile() {
    let (cloud, settings) = (slit_ball(SLIT), slit_settings());
    let whole = mesh_with(cloud.clone(), EmptySpace::Outside, settings);
    let tiled = mesh_with(
        cloud,
        EmptySpace::Outside,
        MeshSettings {
            tile: 20,
            ..settings
        },
    );
    assert_eq!(whole.tiles, 1);
    assert!(tiled.tiles > 50, "{} tiles", tiled.tiles);
    for m in [&whole, &tiled] {
        assert!(
            facing_in(m) < 0.01,
            "the inside became a surface: {}",
            facing_in(m)
        );
    }
    assert_eq!(tiled.indices.len(), whole.indices.len());
    // The outside stays where it is: what the tiles mustn't flood is split
    // from what they may along the middle of the coarse pass's walls.
    let (volume, mean, _) = measure(&whole);
    let ball = mesh_with(sphere_cloud(1.0, 40_000), EmptySpace::Outside, settings);
    let (ball_volume, ball_mean, _) = measure(&ball);
    assert!(
        (volume / ball_volume - 1.0).abs() < 0.01,
        "{volume} vs {ball_volume}"
    );
    assert!((mean - ball_mean).abs() < 0.005, "{mean} vs {ball_mean}");
}

/// A slit too wide for the coarse lattice's gap closing lets the flood in,
/// as the gaps around a house's windows can with fine cells; closing
/// openings that wide keeps the inside filled, by count of cells or by
/// size, without moving the outside.
#[test]
fn closing_openings_keeps_the_inside_filled_behind_a_wide_slit() {
    // Too wide for the gap closing on a coarse lattice of 2 × 2 × 2 cells.
    let half = 0.15;
    let settings = MeshSettings {
        coarse: 2,
        ..slit_settings()
    };
    let open = mesh_with(slit_ball(half), EmptySpace::Outside, settings);
    assert!(facing_in(&open) > 0.3, "{}", facing_in(&open));
    let ball = mesh_with(sphere_cloud(1.0, 40_000), EmptySpace::Outside, settings);
    let (ball_volume, ball_mean, _) = measure(&ball);
    for close_openings in [Width::Cells(10.0), Width::Size(0.2)] {
        let m = mesh_with(
            slit_ball(half),
            EmptySpace::Outside,
            MeshSettings {
                close_openings,
                ..settings
            },
        );
        assert!(
            facing_in(&m) < 0.01,
            "{close_openings:?}: the inside became a surface: {}",
            facing_in(&m)
        );
        let (volume, mean, _) = measure(&m);
        assert!(
            (volume / ball_volume - 1.0).abs() < 0.01,
            "{close_openings:?}: {volume} vs {ball_volume}"
        );
        assert!((mean - ball_mean).abs() < 0.005, "{mean} vs {ball_mean}");
    }
}

#[test]
fn simplifying_merges_flat_areas_and_keeps_the_shape() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let full = mesh_with(cube_cloud(1.0, 120), EmptySpace::Outside, settings);
    let simple = mesh_with(
        cube_cloud(1.0, 120),
        EmptySpace::Outside,
        MeshSettings {
            simplify: Width::Cells(0.3),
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

/// [`cube_cloud`] as scans are: splats off the faces by up to `noise / 2`
/// either way, whatever the cells.
fn noisy_cube(noise: f32) -> SplatCloud {
    let mut cloud = cube_cloud(1.0, 160);
    let mut state = 12345u64;
    for p in &mut cloud.positions {
        // An LCG is plenty for jitter (and needs no dependency).
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let r = (state >> 33) as f32 / (1u64 << 31) as f32 - 0.5;
        // The face the splat is on: its largest coordinate.
        let k = (0..3)
            .max_by(|&a, &b| p[a].abs().total_cmp(&p[b].abs()))
            .unwrap();
        p[k] += p[k].signum() * r * noise;
    }
    cloud
}

#[test]
fn simplifying_by_size_doesnt_keep_more_of_flat_areas_at_finer_cells() {
    let triangles = |cells: usize, simplify: Width| {
        let m = mesh_with(
            noisy_cube(0.01),
            EmptySpace::Outside,
            MeshSettings {
                cells: Cells::Count(cells),
                simplify,
                ..MeshSettings::default()
            },
        );
        assert!(is_closed(&m), "{cells} cells, {simplify:?}: not closed");
        m.indices.len() / 3
    };
    // In cells, twice the cells keep about 4 × the triangles of the
    // cube's slightly bumpy faces (as many more as the lattice makes).
    let (coarse, fine) = (
        triangles(64, Width::Cells(0.3)),
        triangles(128, Width::Cells(0.3)),
    );
    assert!(fine > 3 * coarse, "in cells: {coarse} → {fine} triangles");
    // In scene units (0.3 of the coarse cells), hardly more.
    let size = Width::Size(0.01);
    let (coarse, fine) = (triangles(64, size), triangles(128, size));
    assert!(
        fine * 2 < coarse * 3,
        "in scene units: {coarse} → {fine} triangles"
    );
}

/// The directed edges along `m`'s rims (whose reverse no triangle has),
/// and whether each edge is in one triangle at most each way (no pinches).
fn rims(m: &SplatMesh) -> (Vec<(u32, u32)>, bool) {
    let mut edges = HashMap::new();
    for t in m.indices.as_chunks::<3>().0 {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
        }
    }
    let rim = edges
        .keys()
        .filter(|&&(a, b)| !edges.contains_key(&(b, a)))
        .copied()
        .collect();
    (rim, edges.values().all(|&n| n == 1))
}

#[test]
fn rims_simplify_along_themselves_or_stay_as_they_are() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let top = |p: Vec3| p.y > 0.0;
    let part = |settings| mesh_selected(cube_cloud(1.0, 100), top, true, settings).0;
    let full = part(settings);
    let simplified = part(MeshSettings {
        simplify: Width::Cells(0.3),
        ..settings
    });
    let kept = part(MeshSettings {
        simplify: Width::Cells(0.3),
        keep_rims: true,
        ..settings
    });
    // In tiles, rims are simplified once the tiles are joined.
    let tiled = part(MeshSettings {
        simplify: Width::Cells(0.3),
        tile: 20,
        ..settings
    });
    assert!(tiled.tiles > 4, "{} tiles", tiled.tiles);
    let p = |m: &SplatMesh, i: u32| Vec3::from(m.positions[i as usize]);
    let rim_vertices = |m: &SplatMesh| -> Vec<Vec3> {
        let mut v: Vec<u32> = rims(m).0.iter().flat_map(|&(a, b)| [a, b]).collect();
        v.sort_unstable();
        v.dedup();
        v.into_iter().map(|i| p(m, i)).collect()
    };
    let (full_rim, simplified_rim, kept_rim, tiled_rim) = (
        rim_vertices(&full),
        rim_vertices(&simplified),
        rim_vertices(&kept),
        rim_vertices(&tiled),
    );
    for (name, m) in [
        ("simplified", &simplified),
        ("kept", &kept),
        ("tiled", &tiled),
    ] {
        assert!(rims(m).1, "{name}: an edge in more than one triangle");
        assert!(m.indices.len() * 10 < full.indices.len(), "{name}");
    }

    // Kept, the rim is the full mesh's (so it meets the rest's mesh).
    let bits = |v: &Vec3| v.to_array().map(f32::to_bits);
    let mut a: Vec<_> = full_rim.iter().map(bits).collect();
    let mut b: Vec<_> = kept_rim.iter().map(bits).collect();
    a.sort_unstable();
    b.sort_unstable();
    assert_eq!(a, b, "the kept rim changed");

    // Simplified, it has far fewer vertices along the cube's straight
    // sides, each near the full rim (within the tolerance, 0.3 cells).
    for rim in [&simplified_rim, &tiled_rim] {
        assert!(
            rim.len() * 3 < full_rim.len(),
            "{} → {} rim vertices",
            full_rim.len(),
            rim.len()
        );
    }
    let tolerance = 0.3 * full.cell;
    let full_edges: Vec<(Vec3, Vec3)> = rims(&full)
        .0
        .iter()
        .map(|&(a, b)| (p(&full, a), p(&full, b)))
        .collect();
    for v in simplified_rim.iter().chain(&tiled_rim) {
        let off = full_edges
            .iter()
            .map(|&(a, b)| {
                let t = ((*v - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
                v.distance(a + (b - a) * t)
            })
            .fold(f32::INFINITY, f32::min);
        assert!(off < tolerance, "a rim vertex moved {off} off the rim");
    }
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
    cloud.filter_3d = Some(filter.into());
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
        *c = rgb_to_sh_dc(if p[0] > 0.0 { Vec3::X } else { Vec3::Z });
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
                simplify: Width::Cells(0.0),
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
    sphere_views_through(radius, thin, |_| false)
}

/// [`sphere_views_with`], but the views see through the sphere where
/// `through` says, to its inside's far side.
fn sphere_views_through(
    radius: f64,
    thin: Option<bool>,
    through: impl Fn(glam::DVec3) -> bool,
) -> ViewMaps {
    use glam::{DMat3, DQuat, DVec2, DVec3};
    use gw_core::capture::depth::{PriorPixel, ViewMap};
    use gw_core::capture::{Lens, Pose};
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
                    let mut t = -b - disc.sqrt();
                    if through(eye + d * t) {
                        t = -b + disc.sqrt();
                    }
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
                                    normal: (pose.rotation * (hit / radius)).as_vec3(),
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
        normals_dropped: 0,
        view_indices: Vec::new(),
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
        simplify: Width::Cells(0.0),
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

/// Views that see through [`slit_ball`]'s slit, to the inside's far side,
/// as photos see a house's rooms through the gaps around its windows. Were
/// their rays to seed the flood fill there, the inside would become a
/// surface.
#[test]
fn views_seeing_through_a_closed_gap_dont_open_the_inside() {
    let views = sphere_views_through(1.0, None, |p| in_slit(p.as_vec3(), SLIT));
    let m = mesh_seen(slit_ball(SLIT), Some(views), slit_settings());
    assert_eq!(m.views, 24);
    assert!(
        facing_in(&m) < 0.01,
        "the inside became a surface: {}",
        facing_in(&m)
    );
}

/// A dome: the unit sphere without its bottom (below `y = -0.7`), seen by
/// the views of [`sphere_views`] from above (`y > 2.4`), which can't see
/// the missing bottom, nor into the dome. Empty space comes in through the
/// opening, so the inside becomes a surface, unless what no view saw is
/// filled: then the inside is filled, and where that meets space the views
/// saw (around the opening, below the dome) the mesh is left open, with no
/// faces off the sphere.
#[test]
fn what_no_view_saw_is_filled_with_no_faces_of_its_own() {
    let dome = shell_where(1.0, 20_000, Vec3::X, |n| n.y > -0.7);
    let mut views = sphere_views(1.0);
    views.views.retain(|v| {
        let eye = -(v.pose.rotation.inverse() * v.pose.translation);
        eye.y > 2.4
    });
    assert!(views.views.len() >= 4, "{} views", views.views.len());
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let open = mesh_seen(
        dome.clone(),
        Some(views.clone()),
        MeshSettings {
            fill_unseen: false,
            ..settings
        },
    );
    assert!(
        facing_in(&open) > 0.2,
        "inside meshed: {}",
        facing_in(&open)
    );
    let filled = mesh_seen(dome, Some(views), settings);
    assert!(
        facing_in(&filled) < 0.01,
        "inside meshed: {}",
        facing_in(&filled)
    );
    let off: Vec<f32> = filled
        .positions
        .iter()
        .map(|&p| (Vec3::from(p).length() - 1.0).abs())
        .collect();
    let worst = off.iter().copied().fold(0.0, f32::max);
    assert!(worst < 0.1, "faces off the sphere, {worst} from it");
    // The area facing out above y = 0.5, which the views saw.
    let top = |m: &SplatMesh| -> f32 {
        let p = |i: u32| Vec3::from(m.positions[i as usize]);
        m.indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| t.map(p))
            .filter(|[a, b, c]| (a + b + c).y > 1.5)
            .map(|[a, b, c]| (b - a).cross(c - a).dot(a + b + c).max(0.0) / (a + b + c).length())
            .sum()
    };
    let (kept, before) = (top(&filled), top(&open));
    assert!(
        (kept / before - 1.0).abs() < 0.02,
        "the top the views saw: area {kept}, {before} without filling"
    );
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
        simplify: Width::Cells(0.0),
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
    // Without filling what no view saw: the views see little of the inside,
    // so that would fill the shell the cases without priors measure.
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        fill_unseen: false,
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

/// Half the side of the lawn of [`lawn_views`].
const LAWN: f32 = 4.0;

/// The height of the lawn of [`lawn_views`]: 0.28 of a cell above a plane of
/// samples at 64 cells (which lie on multiples of the cell size). A sheet
/// this flat, seen from one side by noisy views, depends on where it lies
/// between the planes: half a cell or more above one, its sample under the
/// surface is the only solid one, and the blur takes it under the level
/// (see the roadmap).
const LAWN_Z: f32 = 0.035;

/// A lawn: flat splats on z = [`LAWN_Z`] over ±[`LAWN`]², 4 per cell at
/// 64 cells.
fn lawn_cloud() -> SplatCloud {
    let per_side = 128;
    let spacing = 2.0 * LAWN / per_side as f32;
    let mut cloud = SplatCloud::with_capacity(per_side * per_side, 0);
    for i in 0..per_side {
        for j in 0..per_side {
            let p = |k: usize| -LAWN + (k as f32 + 0.5) * spacing;
            cloud.positions.push([p(i), p(j), LAWN_Z]);
            cloud
                .scales
                .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(logit(0.95));
            cloud.sh_dc.push(rgb_to_sh_dc(Vec3::new(0.2, 0.6, 0.3)));
        }
    }
    cloud
}

/// What 24 cameras standing 0.4 above the lawn around its edge, looking
/// in and a little down, see of it: its middle only at 4–6° from edge on.
/// Each pixel's surface is `noise` (world units) above or below the
/// lawn at random, as rendered grass is.
fn lawn_views(noise: f64) -> ViewMaps {
    use glam::{DMat3, DQuat, DVec2, DVec3};
    use gw_core::capture::depth::ViewMap;
    use gw_core::capture::{Lens, Pose};
    // About 2 pixels per cell 4 away.
    let lens = Lens::pinhole(240, 120, DVec2::splat(128.0), DVec2::new(120.0, 60.0));
    let mut s = 7u64;
    let mut rand = || {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((s >> 40) as f64) / (1u64 << 24) as f64
    };
    let count = 24;
    let views = (0..count)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / count as f64;
            let out = DVec3::new(a.cos(), a.sin(), 0.0);
            let eye = out * (LAWN as f64 + 0.5) + DVec3::Z * (LAWN_Z as f64 + 0.4);
            let z = (-out - DVec3::Z * 0.15).normalize();
            let x = z.cross(DVec3::Z).normalize();
            let axes = DMat3::from_cols(x, z.cross(x), z);
            let rotation = DQuat::from_mat3(&axes.transpose());
            let pose = Pose {
                rotation,
                translation: -(rotation * eye),
            };
            let mut depth = vec![f32::NAN; (lens.width * lens.height) as usize];
            for py in 0..lens.height {
                for px in 0..lens.width {
                    let pixel = DVec2::new(px as f64 + 0.5, py as f64 + 0.5);
                    let ray = lens.ray(pixel).unwrap();
                    let d = pose.to_world_direction(ray);
                    let height = LAWN_Z as f64 + noise * (2.0 * rand() - 1.0);
                    if d.z >= 0.0 {
                        continue;
                    }
                    let t = (height - eye.z) / d.z;
                    let hit = eye + d * t;
                    if hit.x.abs().max(hit.y.abs()) < LAWN as f64 {
                        depth[(py * lens.width + px) as usize] = (t * ray.z) as f32;
                    }
                }
            }
            ViewMap::from_depth(pose, lens.clone(), depth)
        })
        .collect();
    ViewMaps {
        world_from_layer: glam::Mat4::IDENTITY,
        views,
        priors_dropped: 0,
        normals_dropped: 0,
        view_indices: Vec::new(),
    }
}

/// The share of the lawn's middle (inside ±0.9 [`LAWN`], in squares of
/// two cells) without a vertex of the mesh near the lawn.
fn lawn_holes(m: &SplatMesh) -> f32 {
    let bin = 2.0 * m.cell;
    let n = (1.8 * LAWN / bin) as usize;
    let mut covered = vec![false; n * n];
    for p in &m.positions {
        let [x, y] = [p[0], p[1]].map(|v| ((v + 0.9 * LAWN) / bin).floor());
        if p[2].abs() < 4.0 * m.cell && x >= 0.0 && y >= 0.0 && (x as usize) < n && (y as usize) < n
        {
            covered[y as usize * n + x as usize] = true;
        }
    }
    covered.iter().filter(|&&c| !c).count() as f32 / covered.len() as f32
}

#[test]
fn views_seeing_a_lawn_edge_on_dont_carve_holes_in_it() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let blind = mesh_seen(lawn_cloud(), None, settings);
    assert_eq!(lawn_holes(&blind), 0.0);
    // Exact depth: the views agree with the splats.
    let seen = mesh_seen(lawn_cloud(), Some(lawn_views(0.0)), settings);
    assert_eq!(lawn_holes(&seen), 0.0, "exact");
    // Grassy depth, a third of a cell up and down: a pinhole or so close to
    // a camera, where a third of a cell is many pixels.
    let seen = mesh_seen(lawn_cloud(), Some(lawn_views(0.04)), settings);
    let holes = lawn_holes(&seen);
    assert!(holes < 0.01, "grassy: {holes}");
}

/// Bars of [`railing_cloud`]: their x, radius, height (from z = 0).
const BARS: [f32; 9] = [-1.6, -1.2, -0.8, -0.4, 0.0, 0.4, 0.8, 1.2, 1.6];
const BAR_RADIUS: f32 = 0.06;
const BAR_HEIGHT: f32 = 1.5;

/// A railing's bars: vertical cylinders of flat splats at `BARS` along x.
fn railing_cloud() -> SplatCloud {
    let around = 16;
    let spacing = std::f32::consts::TAU * BAR_RADIUS / around as f32;
    let rows = (BAR_HEIGHT / spacing) as usize;
    let mut cloud = SplatCloud::with_capacity(BARS.len() * around * rows, 0);
    for &x in &BARS {
        for k in 0..around {
            let a = std::f32::consts::TAU * k as f32 / around as f32;
            let n = Vec3::new(a.cos(), a.sin(), 0.0);
            let rot = Quat::from_rotation_arc(Vec3::Z, n);
            for j in 0..rows {
                let p = Vec3::new(x, 0.0, (j as f32 + 0.5) * spacing) + n * BAR_RADIUS;
                cloud.positions.push(p.into());
                cloud
                    .scales
                    .push([spacing * 0.7, spacing * 0.7, spacing * 0.05].map(f32::ln));
                cloud.rotations.push([rot.w, rot.x, rot.y, rot.z]);
                cloud.opacities.push(logit(0.95));
                cloud.sh_dc.push(rgb_to_sh_dc(Vec3::splat(0.8)));
            }
        }
    }
    cloud
}

/// What 24 cameras around the railing, 3 from its middle at heights from
/// 0.3 to 1.2, see of its bars, with pixels at the bars' edges (a
/// neighbour missing or over 5 % nearer or further) left out as the
/// renders' solid pixels leave them out.
fn railing_views() -> ViewMaps {
    use glam::{DMat3, DQuat, DVec2, DVec3};
    use gw_core::capture::depth::ViewMap;
    use gw_core::capture::{Lens, Pose};
    // About 2 pixels per cell (64 over 3.3) 3 away.
    let (w, h) = (192u32, 144u32);
    let lens = Lens::pinhole(w, h, DVec2::splat(110.0), DVec2::new(96.0, 72.0));
    let target = DVec3::new(0.0, 0.0, 0.75);
    let count = 24;
    let views = (0..count)
        .map(|i| {
            let a = std::f64::consts::TAU * (i as f64 + 0.3) / count as f64;
            let height = 0.3 + 0.9 * (i % 4) as f64 / 3.0;
            let eye = DVec3::new(a.cos() * 3.0, a.sin() * 3.0, height);
            let z = (target - eye).normalize();
            let x = z.cross(DVec3::Z).normalize();
            let axes = DMat3::from_cols(x, z.cross(x), z);
            let rotation = DQuat::from_mat3(&axes.transpose());
            let pose = Pose {
                rotation,
                translation: -(rotation * eye),
            };
            let mut depth = vec![f32::NAN; (w * h) as usize];
            for py in 0..h {
                for px in 0..w {
                    let ray = lens
                        .ray(DVec2::new(px as f64 + 0.5, py as f64 + 0.5))
                        .unwrap();
                    let d = pose.to_world_direction(ray);
                    let mut nearest = f64::INFINITY;
                    for &bx in &BARS {
                        // |(eye + t d − bar)_xy| = radius.
                        let o = DVec2::new(eye.x - bx as f64, eye.y);
                        let dd = d.truncate();
                        let (qa, qb) = (dd.length_squared(), o.dot(dd));
                        let qc = o.length_squared() - (BAR_RADIUS as f64).powi(2);
                        let disc = qb * qb - qa * qc;
                        if disc <= 0.0 {
                            continue;
                        }
                        let t = (-qb - disc.sqrt()) / qa;
                        let z = eye.z + t * d.z;
                        if t > 0.0 && (0.0..BAR_HEIGHT as f64).contains(&z) {
                            nearest = nearest.min(t);
                        }
                    }
                    if nearest.is_finite() {
                        depth[(py * w + px) as usize] = (nearest * ray.z) as f32;
                    }
                }
            }
            let at = |x: u32, y: u32| depth[(y * w + x) as usize];
            let solid: Vec<f32> = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let d = at(x, y);
                    if d.is_nan() {
                        return d;
                    }
                    let edge = [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|&(dx, dy)| {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 || {
                            let e = at(nx as u32, ny as u32);
                            e.is_nan() || (e - d).abs() > 0.05 * d
                        }
                    });
                    if edge { f32::INFINITY } else { d }
                })
                .collect();
            ViewMap::from_depth(pose, lens.clone(), solid)
        })
        .collect();
    ViewMaps {
        world_from_layer: glam::Mat4::IDENTITY,
        views,
        priors_dropped: 0,
        normals_dropped: 0,
        view_indices: Vec::new(),
    }
}

/// Per bar of [`BARS`]: how far its mesh's middle (vertices between 0.3
/// and 1.2 high) is from the bar's axis, and their mean distance from the
/// axis, the bar's radius; `None` for a bar with no vertices there.
fn bars_of(m: &SplatMesh) -> Vec<Option<(f32, f32)>> {
    BARS.iter()
        .map(|&bx| {
            let near: Vec<Vec3> = m
                .positions
                .iter()
                .map(|&p| Vec3::from(p))
                .filter(|p| (0.3..1.2).contains(&p.z) && (p.x - bx).abs() < 0.2 && p.y.abs() < 0.2)
                .collect();
            if near.is_empty() {
                return None;
            }
            let mid = near.iter().map(|p| p.truncate()).sum::<glam::Vec2>() / near.len() as f32;
            let off = (mid - glam::Vec2::new(bx, 0.0)).length();
            let radius = near
                .iter()
                .map(|p| (p.truncate() - glam::Vec2::new(bx, 0.0)).length())
                .sum::<f32>()
                / near.len() as f32;
            Some((off, radius))
        })
        .collect()
}

#[test]
fn views_keep_thin_bars_in_place() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let blind = mesh_seen(railing_cloud(), None, settings);
    let seen = mesh_seen(railing_cloud(), Some(railing_views()), settings);
    let cell = seen.cell;
    for (k, (blind, seen)) in bars_of(&blind).into_iter().zip(bars_of(&seen)).enumerate() {
        let ((_, puffed), (off, radius)) = (blind.unwrap(), seen.unwrap());
        // Without views a bar is about a cell too thick all round; the
        // views bring it in, in place.
        assert!(
            puffed > BAR_RADIUS + 0.6 * cell,
            "bar {k} blind: radius {puffed}"
        );
        assert!(off < 0.4 * cell, "bar {k} moved by {off}");
        assert!(
            (radius - BAR_RADIUS).abs() < 0.4 * cell,
            "bar {k}: radius {radius}"
        );
    }
}

/// Half the side of the cube of [`cube_views`].
const CUBE: f32 = 1.0;

/// What [`sphere_views`]'s cameras see of a cube of half side [`CUBE`] at
/// the origin, no normals.
fn cube_views() -> ViewMaps {
    let half = CUBE as f64;
    let mut maps = sphere_views(1.0);
    for map in &mut maps.views {
        let (w, h) = (map.lens.width, map.lens.height);
        let eye = map.pose.center();
        for py in 0..h {
            for px in 0..w {
                let ray = map.ray(px, py).unwrap();
                let d = map.pose.to_world_direction(ray);
                // Slabs: the ray enters the cube at the latest entry.
                let (mut t0, mut t1) = (f64::NEG_INFINITY, f64::INFINITY);
                for a in 0..3 {
                    let (ta, tb) = ((-half - eye[a]) / d[a], (half - eye[a]) / d[a]);
                    t0 = t0.max(ta.min(tb));
                    t1 = t1.min(ta.max(tb));
                }
                // `ray` has z = 1, so `t` along it is camera z.
                map.depth[(py * w + px) as usize] = if t0 < t1 && t0 > 0.0 {
                    t0 as f32
                } else {
                    f32::NAN
                };
            }
        }
    }
    maps
}

/// Gives every surface pixel of `maps` the normal `normal_at` its point,
/// turned by up to about `noise` radians (a hash per view and pixel), as
/// its normal prior.
fn with_normals(mut maps: ViewMaps, normal_at: impl Fn(Vec3) -> Vec3, noise: f32) -> ViewMaps {
    use gw_core::capture::depth::{NO_NORMAL, pack_normal};
    for (k, map) in maps.views.iter_mut().enumerate() {
        let w = map.lens.width;
        let mut normals = vec![NO_NORMAL; map.depth.len()];
        for (i, out) in normals.iter_mut().enumerate() {
            let z = map.depth[i];
            if !z.is_finite() {
                continue;
            }
            let (x, y) = (i as u32 % w, i as u32 / w);
            let camera = map.ray(x, y).unwrap() * z as f64;
            let world = map.pose.rotation.inverse() * (camera - map.pose.translation);
            let n = normal_at(world.as_vec3());
            let hash = |s: u32| {
                let v =
                    (i as u32).wrapping_mul(2_654_435_761) ^ (k as u32 + s).wrapping_mul(40_503);
                (v.wrapping_mul(2_246_822_519) >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0
            };
            let n = (n + Vec3::new(hash(1), hash(2), hash(3)) * noise).normalize();
            *out = pack_normal((map.pose.rotation.as_quat() * n).normalize());
        }
        map.normals = normals;
    }
    maps
}

/// The cube's face normal at `p` on it.
fn cube_normal(p: Vec3) -> Vec3 {
    let a = p.abs().max_position();
    let mut n = Vec3::ZERO;
    n[a] = p[a].signum();
    n
}

/// Distances of a mesh's vertices from the surface of the cube of
/// [`cube_views`]: mean, 95th percentile and largest.
fn cube_errors(m: &SplatMesh) -> (f32, f32, f32) {
    let mut d: Vec<f32> = m
        .positions
        .iter()
        .map(|&p| {
            let q = Vec3::from(p).abs() - Vec3::splat(CUBE);
            (q.max(Vec3::ZERO).length() + q.max_element().min(0.0)).abs()
        })
        .collect();
    d.sort_by(f32::total_cmp);
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    (mean, d[d.len() * 95 / 100], d[d.len() - 1])
}

#[test]
fn normal_priors_sharpen_edges_the_smoothing_rounded() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let cloud = cube_cloud(CUBE, 96);
    let rounded = mesh_seen(cloud.clone(), Some(cube_views()), settings);
    let exact = mesh_seen(
        cloud.clone(),
        Some(with_normals(cube_views(), cube_normal, 0.0)),
        settings,
    );
    // MoGe-like: ~10° off.
    let noisy = mesh_seen(
        cloud,
        Some(with_normals(cube_views(), cube_normal, 0.3)),
        settings,
    );
    assert_eq!((rounded.normal_views, exact.normal_views), (0, 24));
    let cell = exact.cell;
    let errors = [&rounded, &exact, &noisy].map(cube_errors);
    for (name, (mean, p95, max)) in ["rounded", "exact", "noisy"].iter().zip(errors) {
        eprintln!(
            "{name}: mean {:.3}, 95 % {:.3}, max {:.3} cells",
            mean / cell,
            p95 / cell,
            max / cell
        );
    }
    let [(_, r_95, r_max), (_, e_95, e_max), (n_mean, n_95, n_max)] = errors;
    for m in [&exact, &noisy] {
        assert!(is_closed(m));
        let (volume, _, _) = measure(m);
        let want = 8.0 * CUBE.powi(3);
        assert!((volume / want - 1.0).abs() < 0.01, "volume {volume}");
    }
    // The corners and edges come back,
    assert!(r_max > 0.4 * cell, "rounded: largest error {r_max}");
    assert!(e_max < 0.25 * r_max, "exact: largest error {e_max}");
    assert!(e_95 < 0.25 * r_95, "exact: 95th percentile {e_95}");
    // and noisy normals still help.
    assert!(
        n_95 < 0.5 * r_95 && n_max < 0.5 * r_max,
        "noisy: {n_95}, {n_max}"
    );
    assert!(n_mean < 0.1 * cell, "noisy: mean {n_mean}");
}

#[test]
fn sharpening_keeps_curved_surfaces_round() {
    let settings = MeshSettings {
        cells: Cells::Count(64),
        simplify: Width::Cells(0.0),
        ..MeshSettings::default()
    };
    let cloud = sphere_cloud(1.0, 20_000);
    let plain = mesh_seen(cloud.clone(), Some(sphere_views(1.0)), settings);
    let views = with_normals(sphere_views(1.0), Vec3::normalize, 0.3);
    let sharp = mesh_seen(cloud, Some(views), settings);
    let ((_, p_mean, p_spread), (volume, mean, spread)) = (measure(&plain), measure(&sharp));
    eprintln!("radius {p_mean:.4} ± {p_spread:.4} → {mean:.4} ± {spread:.4}");
    assert!(is_closed(&sharp));
    assert!((volume / SPHERE - 1.0).abs() < 0.02, "volume {volume}");
    assert!((mean - 1.0).abs() < 0.005, "mean radius {mean}");
    assert!(spread <= p_spread.max(0.01), "radius spread {spread}");
}

/// Tiles fill what the flood from empty space doesn't reach, seeded from
/// the coarse lattice for carving. As coarse as at 4096 cells (11 cells to
/// a coarse one), deep empty space starts further from a surface than a
/// small tile reaches past its core, so tiles near a surface seed from the
/// coarse pass's border samples too, and keep it.
#[test]
fn tiles_far_from_deep_empty_space_keep_their_surface() {
    let mut cloud = lawn_cloud();
    let ball = shell(1.0, 20_000, Vec3::X);
    for k in 0..ball.len() {
        let p = ball.positions[k];
        cloud.positions.push([p[0], p[1], p[2] + 3.0]);
        cloud.scales.push(ball.scales[k]);
        cloud.rotations.push(ball.rotations[k]);
        cloud.opacities.push(ball.opacities[k]);
        cloud.sh_dc.push(ball.sh_dc[k]);
    }
    let settings = MeshSettings {
        cells: Cells::Count(112),
        simplify: Width::Cells(0.0),
        coarse: 11,
        // Small enough for some tiles to be out of deep space's reach; the
        // smaller, the more tiles, and the longer the test takes.
        tile: 24,
        ..MeshSettings::default()
    };
    let tiled = mesh_with(cloud, EmptySpace::Outside, settings);
    assert_eq!(lawn_holes(&tiled), 0.0);
    assert!(is_closed(&tiled));
}
