//! Which samples are shaded on both sides.
//!
//! A splat shows from both sides, and a bake gives its back the mirror
//! image of its front, which keeps the light smooth across the disc's
//! horizon (`bake.wgsl` in gw-render). A closed surface's back is its
//! inside, seen only edge on at the outline, where lighting it apart (dark,
//! as an inside is) would darken the outline. But an open surface with a
//! double-sided material, such as a leaf, a sheet or a sign, shows its back
//! as plainly as its front, lit as the viewport lights back faces: its
//! samples are shaded on both sides.
//!
//! A piece of surface is triangles joined by shared edges, across
//! primitives (a closed object often has one per material), with corners
//! matched by position, so that vertices split for their UVs or normals
//! still join. A piece is open if one of its edges has a single triangle.

use glam::Vec3;
use rayon::prelude::*;

use super::Source;

/// Corners closer than this part of the scene's size are the same.
const WELD: f32 = 1e-6;

/// Per source, per triangle: whether its samples are shaded on both sides,
/// being on an open piece of surface with a double-sided material.
pub(super) fn two_sided(sources: &[Source<'_>]) -> Vec<Vec<bool>> {
    if !sources.iter().any(|s| s.p.material.double_sided) {
        return sources
            .iter()
            .map(|s| vec![false; s.triangles().len()])
            .collect();
    }
    // Every vertex in world space, the sources' one after the other.
    let mut first_vertex = Vec::with_capacity(sources.len());
    let mut points: Vec<Vec3> = Vec::new();
    for s in sources {
        first_vertex.push(points.len());
        points.extend(
            s.p.positions
                .iter()
                .map(|&p| s.model.transform_point3(Vec3::from(p))),
        );
    }
    let id = weld(&points);

    // Each triangle's edges between welded corners, by triangle (counted
    // across the sources).
    let mut first_triangle = Vec::with_capacity(sources.len());
    let mut edges: Vec<(u64, u32)> = Vec::new();
    let mut triangles = 0u32;
    for (s, &first) in sources.iter().zip(&first_vertex) {
        first_triangle.push(triangles);
        for t in s.triangles() {
            let c = t.map(|v| id[first + v as usize]);
            for (a, b) in [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])] {
                if a != b {
                    let key = u64::from(a.min(b)) << 32 | u64::from(a.max(b));
                    edges.push((key, triangles));
                }
            }
            triangles += 1;
        }
    }
    edges.par_sort_unstable();

    let mut pieces = Pieces::new(triangles as usize);
    let mut edge_of_one = Vec::new();
    for run in edges.chunk_by(|a, b| a.0 == b.0) {
        if let [(_, t)] = run {
            edge_of_one.push(*t);
        }
        for pair in run.windows(2) {
            pieces.join(pair[0].1, pair[1].1);
        }
    }
    let mut open = vec![false; triangles as usize];
    for t in edge_of_one {
        let piece = pieces.find(t);
        open[piece as usize] = true;
    }
    sources
        .iter()
        .zip(first_triangle)
        .map(|(s, first)| {
            let double_sided = s.p.material.double_sided;
            (0..s.triangles().len() as u32)
                .map(|i| double_sided && open[pieces.find(first + i) as usize])
                .collect()
        })
        .collect()
}

/// An id for each of `points`, the same for points that round to the same
/// [`WELD`]-sized cell of their bounds.
fn weld(points: &[Vec3]) -> Vec<u32> {
    let (lo, hi) = points
        .iter()
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), &p| {
            (lo.min(p), hi.max(p))
        });
    let step = ((hi - lo).max_element() * WELD).max(f32::MIN_POSITIVE);
    let mut keyed: Vec<([i32; 3], u32)> = points
        .par_iter()
        .enumerate()
        .map(|(i, &p)| (((p - lo) / step).round().as_ivec3().to_array(), i as u32))
        .collect();
    keyed.par_sort_unstable();
    let mut id = vec![0u32; points.len()];
    for (next, run) in (0u32..).zip(keyed.chunk_by(|a, b| a.0 == b.0)) {
        for &(_, i) in run {
            id[i as usize] = next;
        }
    }
    id
}

/// Triangles joined into pieces (union-find).
struct Pieces {
    parent: Vec<u32>,
}

impl Pieces {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n as u32).collect(),
        }
    }

    /// The piece `t` is in, as one of its triangles.
    fn find(&mut self, mut t: u32) -> u32 {
        while self.parent[t as usize] != t {
            // Path halving: each step also points `t` past its parent.
            let grandparent = self.parent[self.parent[t as usize] as usize];
            self.parent[t as usize] = grandparent;
            t = grandparent;
        }
        t
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.parent[a.max(b) as usize] = a.min(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::Mat4;

    use super::super::place;
    use crate::mesh::{Material, Mesh, MeshScene, Primitive};

    /// The faces of a unit cube (by corner bits: x = 1, y = 2, z = 4), each
    /// with its own four vertices, as meshes with flat normals have them.
    const FACES: [[usize; 4]; 6] = [
        [0, 2, 6, 4],
        [1, 5, 7, 3],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 1, 3, 2],
        [4, 6, 7, 5],
    ];

    /// A primitive of `faces` of the cube, outward, with `material`.
    fn faces(faces: &[[usize; 4]], material: &Arc<Material>) -> Primitive {
        let corner = |c: usize| [(c & 1) as f32, (c >> 1 & 1) as f32, (c >> 2 & 1) as f32];
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        for face in faces {
            let first = positions.len() as u32;
            positions.extend(face.map(corner));
            indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
        }
        // Wound inward as listed: turned so the vertex normals face out.
        for t in indices.as_chunks_mut::<3>().0 {
            t.swap(1, 2);
        }
        Primitive::new(positions, None, indices, material.clone())
    }

    fn material(double_sided: bool) -> Arc<Material> {
        Arc::new(Material {
            double_sided,
            ..Default::default()
        })
    }

    /// How many of `scene`'s samples are shaded on both sides, of all.
    fn two_sided(primitives: Vec<Primitive>) -> (usize, usize) {
        let scene = MeshScene::single(Mesh::new("m", primitives));
        let placement = place(&scene, Mat4::IDENTITY, 0.1);
        let both = placement.samples.iter().filter(|s| s.two_sided).count();
        (both, placement.samples.len())
    }

    #[test]
    fn open_double_sided_surfaces_are_shaded_on_both_sides() {
        let (both, all) = two_sided(vec![faces(&FACES[..5], &material(true))]);
        assert!(all > 400 && both == all, "{both} of {all}");
        // Single-sided, the same box mirrors its front.
        let (both, _) = two_sided(vec![faces(&FACES[..5], &material(false))]);
        assert_eq!(both, 0);
    }

    #[test]
    fn closed_surfaces_mirror_their_front() {
        // Each face has vertices of its own: they join by position.
        let (both, all) = two_sided(vec![faces(&FACES, &material(true))]);
        assert!(all > 500 && both == 0, "{both} of {all}");
        // Closed across two primitives, as with a material each.
        let parts = vec![
            faces(&FACES[..3], &material(true)),
            faces(&FACES[3..], &material(true)),
        ];
        assert_eq!(two_sided(parts).0, 0);
        // A closed box beside an open sheet: only the sheet's are.
        let sheet = faces(&FACES[..1], &material(true));
        let mut moved = sheet.positions.clone();
        for p in &mut moved {
            p[0] += 3.0;
        }
        let sheet = Primitive::new(moved, None, sheet.indices.clone(), material(true));
        let (both, all) = two_sided(vec![faces(&FACES, &material(true)), sheet]);
        assert!(both > 90 && both < all / 5, "{both} of {all}");
    }
}
