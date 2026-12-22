use super::*;
use crate::mesh::{Mesh, MeshNode};

fn scene(p: Primitive) -> MeshScene {
    MeshScene::single(Mesh::new("m", vec![p]))
}

/// A `size` × `size` square in XZ facing +Y, from the origin, split into
/// `n` × `n` quads of two triangles. UVs are x and z / size.
fn grid(size: f32, n: u32) -> Primitive {
    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let (x, z) = (i as f32 / n as f32, j as f32 / n as f32);
            positions.push([x * size, 0.0, z * size]);
            uvs.push([x, z]);
        }
    }
    let mut indices = Vec::new();
    let at = |i, j| j * (n + 1) + i;
    for j in 0..n {
        for i in 0..n {
            // Counterclockwise seen from +Y.
            indices.extend([at(i, j), at(i, j + 1), at(i + 1, j)]);
            indices.extend([at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)]);
        }
    }
    let mut p = Primitive::new(
        positions,
        Some(vec![[0.0, 1.0, 0.0]; ((n + 1) * (n + 1)) as usize]),
        indices,
        Arc::new(Material::default()),
    );
    p.uvs[0] = Some(uvs);
    p
}

fn min_distance(samples: &[Sample]) -> f32 {
    let mut min = f32::INFINITY;
    for (i, a) in samples.iter().enumerate() {
        for b in &samples[i + 1..] {
            min = min.min(a.position.distance(b.position));
        }
    }
    min
}

#[test]
fn a_quad_gets_an_even_lattice_without_seam() {
    let placement = place(&scene(grid(1.0, 1)), Mat4::IDENTITY, 0.1);
    assert_eq!(placement.samples.len(), 100);
    // No point twice on the diagonal, none missing next to it.
    assert!(min_distance(&placement.samples) > 0.099);
    assert_eq!(placement.parts.len(), 1);
    assert_eq!(placement.parts[0].samples, 0..100);
}

#[test]
fn tiny_coplanar_triangles_share_the_lattice() {
    // 20 000 triangles, each far smaller than a lattice cell.
    let coarse = place(&scene(grid(1.0, 1)), Mat4::IDENTITY, 0.1);
    let fine = place(&scene(grid(1.0, 100)), Mat4::IDENTITY, 0.1);
    assert_eq!(fine.samples.len(), coarse.samples.len());
    assert!(min_distance(&fine.samples) > 0.099);
}

/// A unit sphere of `rings` × `segments` quads, normals outwards: every
/// triangle has its own plane.
fn sphere(rings: u32, segments: u32) -> MeshScene {
    let mut positions = Vec::new();
    for r in 0..=rings {
        let theta = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let phi = std::f32::consts::TAU * s as f32 / segments as f32;
            positions.push([
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            ]);
        }
    }
    let mut indices = Vec::new();
    let at = |r, s| r * (segments + 1) + s;
    for r in 0..rings {
        for s in 0..segments {
            indices.extend([at(r, s), at(r, s + 1), at(r + 1, s)]);
            indices.extend([at(r + 1, s), at(r, s + 1), at(r + 1, s + 1)]);
        }
    }
    let normals = positions.clone();
    let p = Primitive::new(
        positions,
        Some(normals),
        indices,
        Arc::new(Material::default()),
    );
    scene(p)
}

/// A 1 × 1 sheet in XZ at height `y`, of 50 × 50 quads whose corners are
/// jittered up and down by a few thousandths, so that every triangle has
/// its own plane; its vertex normals point along `normal_y` (±1).
fn crumpled(y: f32, normal_y: f32) -> Primitive {
    let mut p = grid(1.0, 50);
    for (k, v) in p.positions.iter_mut().enumerate() {
        let jitter = (mix(k as u64) >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0;
        v[1] = y + 0.003 * jitter;
    }
    p.normals.fill([0.0, normal_y, 0.0]);
    p
}

/// The share of `probes` (points on the surface) where splats of the
/// default size on `samples`, as opaque as they get, let more than 10 %
/// through, seen face on.
fn see_through(samples: &[Sample], spacing: f32, probes: impl Iterator<Item = Vec3>) -> f32 {
    let sigma = SplatStyle::default().size * spacing;
    let (mut n, mut through) = (0, 0);
    for q in probes {
        let mut t = 1.0;
        for s in samples {
            let d2 = s.position.distance_squared(q);
            t *= 1.0 - 0.99 * (-d2 / (2.0 * sigma * sigma)).exp();
        }
        n += 1;
        if t > 0.1 {
            through += 1;
        }
    }
    through as f32 / n as f32
}

#[test]
fn small_triangles_get_samples_spread_evenly() {
    // A sphere whose triangles are a seventh of a spacing² each: a
    // lattice per plane gives each one a sample only by chance, which
    // let 13 % of it through.
    let spacing = 0.1;
    let placement = place(&sphere(60, 120), Mat4::IDENTITY, spacing);
    // Probes spread evenly over the sphere (a Fibonacci lattice).
    let n = 4000;
    let probes = (0..n).map(|k| {
        let y = 1.0 - 2.0 * (k as f32 + 0.5) / n as f32;
        let phi = k as f32 * 2.399_963;
        let r = (1.0 - y * y).sqrt();
        Vec3::new(r * phi.cos(), y, r * phi.sin())
    });
    let through = see_through(&placement.samples, spacing, probes);
    assert!(through < 0.01, "{} % see-through", through * 100.0);
}

#[test]
fn the_sides_of_a_thin_wall_dont_thin_each_other_out() {
    // Two sheets a tenth of a spacing apart, back to back.
    let spacing = 0.1;
    let mesh = Mesh::new("m", vec![crumpled(0.0, 1.0), crumpled(-0.01, -1.0)]);
    let placement = place(&MeshScene::single(mesh), Mat4::IDENTITY, spacing);
    let probes = || {
        (0..30).flat_map(|j| {
            (0..30).map(move |i| {
                Vec3::new(
                    0.2 + i as f32 * 0.6 / 29.0,
                    0.0,
                    0.2 + j as f32 * 0.6 / 29.0,
                )
            })
        })
    };
    for (side, facing) in [(0, 1.0), (1, -1.0)] {
        let samples: Vec<Sample> = placement
            .samples
            .iter()
            .filter(|s| s.normal.y * facing > 0.0)
            .copied()
            .collect();
        let n = samples.len();
        assert!((90..=110).contains(&n), "side {side}: {n} samples");
        // A sheet alone lets 1.1 % through, as either side of this
        // wall does; with each side's samples thinning the other's, 5 %.
        let through = see_through(&samples, spacing, probes());
        assert!(
            through < 0.02,
            "side {side}: {} % see-through",
            through * 100.0
        );
    }
}

#[test]
fn curved_dense_meshes_get_the_expected_count() {
    let scene = sphere(60, 120);
    let spacing = 0.05;
    let area = surface_area(&scene, Mat4::IDENTITY);
    let expected = area / (spacing * spacing);
    let placement = place(&scene, Mat4::IDENTITY, spacing);
    let n = placement.samples.len() as f32;
    assert!((n / expected - 1.0).abs() < 0.03, "{n} vs {expected}");
    // Discs face outwards, along the vertex normals.
    for s in &placement.samples {
        let z = s.rotation * Vec3::Z;
        assert!(z.dot(s.position.normalize()) > 0.99);
        assert!(s.normal.dot(s.position.normalize()) > 0.999);
    }
}

#[test]
fn layer_transform_and_hidden_nodes() {
    let mut scene = scene(grid(1.0, 1));
    let model = Mat4::from_scale(Vec3::splat(2.0));
    assert!((surface_area(&scene, model) - 4.0).abs() < 1e-5);
    assert_eq!(place(&scene, model, 0.1).samples.len(), 400);
    assert_eq!(spacing_for_budget(4.0, 400), 0.1);

    let mut child = MeshNode::new("child", Some(0), Mat4::from_translation(Vec3::Y));
    child.mesh = scene.nodes[0].mesh.clone();
    scene.nodes.push(child);
    let both = place(&scene, Mat4::IDENTITY, 0.1);
    assert_eq!(both.samples.len(), 200);
    assert_eq!(both.parts.len(), 2);
    assert_eq!(both.parts[1].samples, 100..200);
    assert!(
        both.samples[100..]
            .iter()
            .all(|s| (s.position.y - 1.0).abs() < 1e-6)
    );
    scene.nodes[0].visible = false;
    assert!(place(&scene, Mat4::IDENTITY, 0.1).samples.is_empty());
}

#[test]
fn reversed_winding_still_faces_the_normals() {
    let mut p = grid(1.0, 1);
    for t in p.indices.as_chunks_mut::<3>().0 {
        t.swap(1, 2);
    }
    let placement = place(&scene(p), Mat4::IDENTITY, 0.1);
    assert_eq!(placement.samples.len(), 100);
    for s in &placement.samples {
        assert!((s.rotation * Vec3::Z).dot(Vec3::Y) > 0.999);
    }
}

#[test]
fn texture_coordinates_and_footprint() {
    // UVs are (x, z) / 2 on a 2 × 2 square.
    let placement = place(&scene(grid(2.0, 1)), Mat4::IDENTITY, 0.1);
    for s in &placement.samples {
        let expected = Vec2::new(s.position.x, s.position.z) / 2.0;
        assert!(s.uv[0].distance(expected) < 1e-5);
        // One spacing (0.1) is 0.05 in UV, whatever the direction.
        for d in s.uv_footprint[0] {
            assert!((d.length() - 0.05).abs() < 1e-5, "{d}");
        }
        // u increases along +X.
        assert!(s.tangent.truncate().distance(Vec3::X) < 1e-5);
        assert_eq!(s.tangent.w, 1.0);
        assert!(s.color.distance(Vec4::ONE) < 1e-5);
    }
}

#[test]
fn baked_colors_become_splats() {
    let placement = place(&scene(grid(1.0, 1)), Mat4::IDENTITY, 0.5);
    assert_eq!(placement.samples.len(), 4);
    let mut baked = vec![0.0; 4 * BAKED_FLOATS];
    for (i, b) in baked
        .as_chunks_mut::<BAKED_FLOATS>()
        .0
        .iter_mut()
        .enumerate()
    {
        for (k, v) in b[..BAKED_FLOATS - 1].iter_mut().enumerate() {
            *v = (i * 100 + k) as f32;
        }
        // The second sample is cut out.
        b[BAKED_FLOATS - 1] = if i == 1 { 0.0 } else { 1.0 };
    }
    let style = SplatStyle::default();
    let cloud = to_cloud(&placement, &baked, &style);
    assert_eq!(cloud.len(), 3);
    assert_eq!(cloud.sh_rest_count, 45);
    assert_eq!(cloud.positions[1], placement.samples[2].position.to_array());
    // DC from coefficient 0; rest channel-major: R1..R15, G1..G15, B1..B15.
    assert_eq!(cloud.sh_dc[1], [200.0, 201.0, 202.0]);
    let rest = &cloud.sh_rest[45..90];
    assert_eq!(rest[0], 203.0);
    assert_eq!(rest[1], 206.0);
    assert_eq!(rest[15], 204.0);
    assert_eq!(rest[30], 205.0);
    assert!((cloud.scales[0][0].exp() - 0.5 * style.size).abs() < 1e-6);
    assert!((crate::encoding::sigmoid(cloud.opacities[0]) - style.opacity).abs() < 1e-4);
}

#[test]
fn plane_lattices() {
    let wall = Lattice::of_plane(Vec3::X, Vec3::new(2.0, 0.0, 0.0), 0.1);
    // Vertical u, so the rows along v are level.
    assert!(wall.u.distance(Vec3::Y) < 1e-6);
    assert!(wall.v.dot(Vec3::X).abs() < 1e-6);
    // Both faces of a plane and any point in it give the same lattice.
    let other_point = Lattice::of_plane(-Vec3::X, Vec3::new(2.0, 5.0, -3.0), 0.1);
    assert_eq!(wall, other_point);
    // A parallel plane gets another offset.
    let parallel = Lattice::of_plane(Vec3::X, Vec3::new(3.0, 0.0, 0.0), 0.1);
    assert_ne!(wall.offset, parallel.offset);
}
