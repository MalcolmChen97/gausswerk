//! Finding the surface in the field (Surface Nets) and working on the
//! resulting triangles: compacting, smoothing, dropping small pieces and
//! fitting them to the splats.

use std::ops::Range;

use glam::Vec3;
use gw_core::parallel::for_each_chunk;
use gw_core::progress::{Cancelled, Span};

use super::Blob;
use super::field::Grid;

/// The surface found on a tile.
pub(super) struct Net {
    pub positions: Vec<Vec3>,
    /// The lattice cube each vertex belongs to (see [`cube_id`]): the same
    /// cube gives the same vertex on every tile, which stitches tiles.
    pub cubes: Vec<u64>,
    pub indices: Vec<u32>,
    /// Per triangle: whether it belongs to the tile's core (else it's in the
    /// margin, made only to give smoothing the same surroundings as on the
    /// neighbouring tile).
    pub core: Vec<bool>,
}

/// A number for lattice cube `c` (cubes lie between neighbouring samples).
pub(super) fn cube_id(c: [usize; 3], global: [usize; 3]) -> u64 {
    let [nx, ny, _] = global.map(|g| g as u64 - 1);
    (c[2] as u64 * ny + c[1] as u64) * nx + c[0] as u64
}

/// The surface where the field crosses `level`, by Surface Nets: a vertex
/// per cube the level crosses, a quad per crossed edge between samples.
///
/// Only edges whose first sample lies in `own` (lattice indices per axis)
/// get quads; those in `core` are marked. Faces next to the lattice's
/// padding are left out, so where the lattice cuts through solid the mesh
/// stays open rather than getting a cap, and so are faces whose solid sample
/// `skip` marks.
pub(super) fn surface_nets(
    field: &[f32],
    grid: &Grid,
    level: f32,
    own: &[Range<usize>; 3],
    core: &[Range<usize>; 3],
    skip: Option<&[bool]>,
) -> Net {
    let [nx, ny, nz] = grid.n;
    // Cubes per axis: between neighbouring samples.
    let [cx, cy] = [nx - 1, ny - 1];
    let mut net = Net {
        positions: Vec::new(),
        cubes: Vec::new(),
        indices: Vec::new(),
        core: Vec::new(),
    };
    // Vertex of each cube in the current and the previous z layer of cubes.
    let mut layers = [vec![u32::MAX; cx * cy], vec![u32::MAX; cx * cy]];
    // The 12 cube edges as corner pairs; corner k is at (k & 1, k >> 1 & 1, k >> 2 & 1).
    let edges: Vec<(usize, usize)> = (0..8)
        .flat_map(|a| [1, 2, 4].map(move |bit| (a, a | bit)).into_iter())
        .filter(|&(a, b)| a != b)
        .collect();
    let corner = |k: usize| Vec3::new((k & 1) as f32, (k >> 1 & 1) as f32, (k >> 2 & 1) as f32);
    // Cubes touching the padding make no faces.
    let quad_ok = |c: [usize; 3]| (0..3).all(|a| c[a] > 0 && c[a] + 2 < grid.global[a]);

    for z in 0..nz - 1 {
        layers[z & 1].fill(u32::MAX);
        for y in 0..ny - 1 {
            for x in 0..nx - 1 {
                let mut v = [0.0f32; 8];
                let mut mask = 0u8;
                for (k, value) in v.iter_mut().enumerate() {
                    *value = field[grid.index(x + (k & 1), y + (k >> 1 & 1), z + (k >> 2 & 1))];
                    if *value >= level {
                        mask |= 1 << k;
                    }
                }
                if mask == 0 || mask == 255 {
                    continue;
                }
                let mut sum = Vec3::ZERO;
                let mut count = 0.0;
                for &(a, b) in &edges {
                    if (mask >> a & 1) != (mask >> b & 1) {
                        let t = ((level - v[a]) / (v[b] - v[a])).clamp(0.0, 1.0);
                        sum += corner(a).lerp(corner(b), t);
                        count += 1.0;
                    }
                }
                let id = net.positions.len() as u32;
                net.positions
                    .push(grid.point(x, y, z) + sum / count * grid.cell);
                net.cubes
                    .push(cube_id(grid.global_of([x, y, z]), grid.global));
                layers[z & 1][y * cx + x] = id;

                // A quad for each crossed edge leaving corner 0 along +a,
                // joining the four cubes around it (this one and those
                // before it along the other two axes).
                let p = [x, y, z];
                let g = grid.global_of(p);
                if !(0..3).all(|a| own[a].contains(&g[a])) {
                    continue;
                }
                let in_core = (0..3).all(|a| core[a].contains(&g[a]));
                for a in 0..3 {
                    let (b, c) = ((a + 1) % 3, (a + 2) % 3);
                    let inside0 = mask & 1 != 0;
                    if inside0 == (mask >> (1 << a) & 1 != 0) || p[b] == 0 || p[c] == 0 {
                        continue;
                    }
                    let mut solid = p;
                    solid[a] += usize::from(!inside0);
                    if skip.is_some_and(|s| s[grid.index(solid[0], solid[1], solid[2])]) {
                        continue;
                    }
                    let mut cubes = [p; 4];
                    cubes[1][b] -= 1;
                    cubes[2][b] -= 1;
                    cubes[2][c] -= 1;
                    cubes[3][c] -= 1;
                    if !cubes.iter().all(|&q| quad_ok(grid.global_of(q))) {
                        continue;
                    }
                    let ids = cubes.map(|q| layers[q[2] & 1][q[1] * cx + q[0]]);
                    if ids.contains(&u32::MAX) {
                        continue;
                    }
                    // In order the cubes go round counter-clockwise seen
                    // from +a; the face must face away from the inside.
                    let [q0, q1, q2, q3] = if inside0 {
                        ids
                    } else {
                        [ids[0], ids[3], ids[2], ids[1]]
                    };
                    let pos = |i: u32| net.positions[i as usize];
                    // Split along the shorter diagonal.
                    if pos(q0).distance_squared(pos(q2)) <= pos(q1).distance_squared(pos(q3)) {
                        net.indices.extend([q0, q1, q2, q0, q2, q3]);
                    } else {
                        net.indices.extend([q0, q1, q3, q1, q2, q3]);
                    }
                    net.core.extend([in_core; 2]);
                }
            }
        }
    }
    net
}

/// Keeps the triangles for which `keep(triangle index)` holds, renumbering
/// the vertices still used. Returns each old vertex's new index
/// (`u32::MAX` if it's gone); apply it to per-vertex data with [`remap`].
pub(super) fn compact(
    indices: &mut Vec<u32>,
    vertices: usize,
    keep: impl Fn(usize) -> bool,
) -> Vec<u32> {
    let mut new_index = vec![u32::MAX; vertices];
    let mut next = 0u32;
    let mut kept = Vec::with_capacity(indices.len());
    for (k, t) in indices.as_chunks::<3>().0.iter().enumerate() {
        if !keep(k) {
            continue;
        }
        for &i in t {
            let n = &mut new_index[i as usize];
            if *n == u32::MAX {
                *n = next;
                next += 1;
            }
            kept.push(*n);
        }
    }
    *indices = kept;
    new_index
}

/// Per-vertex `data` renumbered by `new_index` (from [`compact`]).
pub(super) fn remap<T: Copy + Default>(data: &[T], new_index: &[u32]) -> Vec<T> {
    let count = new_index.iter().filter(|&&n| n != u32::MAX).count();
    let mut out = vec![T::default(); count];
    for (value, &n) in data.iter().zip(new_index) {
        if n != u32::MAX {
            out[n as usize] = *value;
        }
    }
    out
}

/// Vertices on the edge of the surface: on an edge only one triangle uses.
pub(super) fn boundary_vertices(vertices: usize, indices: &[u32]) -> Vec<bool> {
    // Directed edges; an edge is inside the surface if its reverse exists.
    let mut edges: Vec<(u32, u32)> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3])))
        .collect();
    edges.sort_unstable();
    let mut boundary = vec![false; vertices];
    for &(a, b) in &edges {
        if edges.binary_search(&(b, a)).is_err() {
            boundary[a as usize] = true;
            boundary[b as usize] = true;
        }
    }
    boundary
}

/// Taubin smoothing (as [`relax`]) of the rims alone, along themselves:
/// each rim vertex between two others moves towards their mean. Rims left
/// where blockers' triangles were dropped zigzag across the triangles'
/// diagonals by about a cell, more than simplifying may move them, so
/// unsmoothed they keep every vertex. Ends and joins of rims stay put.
pub(super) fn relax_rims(positions: &mut [Vec3], indices: &[u32], steps: usize) {
    let mut edges: Vec<(u32, u32)> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3])))
        .collect();
    edges.sort_unstable();
    // Each rim vertex's rim neighbours, the first two (`u32::MAX`: none)
    // and how many.
    let mut along = vec![([u32::MAX; 2], 0u8); positions.len()];
    for &(a, b) in &edges {
        if edges.binary_search(&(b, a)).is_ok() {
            continue;
        }
        for (v, w) in [(a, b), (b, a)] {
            let (pair, count) = &mut along[v as usize];
            if let Some(slot) = pair.get_mut(*count as usize) {
                *slot = w;
            }
            *count = count.saturating_add(1);
        }
    }
    let moving: Vec<(usize, [u32; 2])> = along
        .iter()
        .enumerate()
        .filter(|(_, (_, count))| *count == 2)
        .map(|(i, &(pair, _))| (i, pair))
        .collect();
    let mut next: Vec<Vec3> = moving.iter().map(|&(i, _)| positions[i]).collect();
    for step in 0..steps * 2 {
        let factor = if step % 2 == 0 { 0.5 } else { -0.53 };
        for (out, &(i, [a, b])) in next.iter_mut().zip(&moving) {
            let mean = (positions[a as usize] + positions[b as usize]) * 0.5;
            *out = positions[i] + (mean - positions[i]) * factor;
        }
        for (&p, &(i, _)) in next.iter().zip(&moving) {
            positions[i] = p;
        }
    }
}

/// Drops connected pieces with less than `min_fraction` of the area of
/// the largest. Returns the new index of each vertex (see [`compact`]) and
/// the number of pieces dropped.
pub(super) fn small_pieces(
    positions: &[Vec3],
    indices: &mut Vec<u32>,
    min_fraction: f32,
) -> (Vec<u32>, usize) {
    // Union-find over vertices: each triangle joins its corners.
    let mut parent: Vec<u32> = (0..positions.len() as u32).collect();
    fn root(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            // Path halving: point at the grandparent on the way up.
            parent[i as usize] = parent[parent[i as usize] as usize];
            i = parent[i as usize];
        }
        i
    }
    for t in indices.as_chunks::<3>().0 {
        let r0 = root(&mut parent, t[0]);
        for &v in &t[1..] {
            let r = root(&mut parent, v);
            if r != r0 {
                parent[r as usize] = r0;
            }
        }
    }
    // Area, not triangle count: a simplified flat piece has few triangles.
    let mut area = vec![0.0f64; positions.len()];
    let roots: Vec<u32> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            let r = root(&mut parent, t[0]);
            let [a, b, c] = t.map(|i| positions[i as usize]);
            area[r as usize] += (b - a).cross(c - a).length() as f64;
            r
        })
        .collect();
    let largest = area.iter().copied().fold(0.0, f64::max);
    let min = largest * min_fraction.max(0.0) as f64;
    let removed = area.iter().filter(|&&s| s > 0.0 && s < min).count();
    let new_index = compact(indices, positions.len(), |k| area[roots[k] as usize] >= min);
    (new_index, removed)
}

/// Each vertex's neighbours along the triangles' edges, as a compressed
/// list: the neighbours of `i` are `list[start[i]..start[i + 1]]`.
pub(super) fn neighbours(count: usize, indices: &[u32]) -> (Vec<usize>, Vec<u32>) {
    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(indices.len() * 2);
    for t in indices.as_chunks::<3>().0 {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            pairs.push((a, b));
            pairs.push((b, a));
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut start = vec![0usize; count + 1];
    for &(a, _) in &pairs {
        start[a as usize + 1] += 1;
    }
    for i in 0..count {
        start[i + 1] += start[i];
    }
    (start, pairs.into_iter().map(|(_, b)| b).collect())
}

/// Taubin smoothing: alternately moves each vertex towards its neighbours'
/// mean and slightly further back, which smooths without shrinking.
/// `pinned` vertices stay put.
pub(super) fn relax(positions: &mut [Vec3], indices: &[u32], steps: usize, pinned: &[bool]) {
    if steps == 0 {
        return;
    }
    let (start, list) = neighbours(positions.len(), indices);
    let mut next = positions.to_vec();
    // Nothing here is cancelled or shown: it's quick next to the rest.
    let progress = gw_core::progress::Progress::default();
    for step in 0..steps * 2 {
        let factor = if step % 2 == 0 { 0.5 } else { -0.53 };
        let current: &[Vec3] = positions;
        let _ = for_each_chunk(&mut next, progress.span(0.0, 1.0), |first, out| {
            for (k, out) in out.iter_mut().enumerate() {
                let i = first + k;
                let around = &list[start[i]..start[i + 1]];
                if around.is_empty() || pinned[i] {
                    continue;
                }
                let mean =
                    around.iter().map(|&j| current[j as usize]).sum::<Vec3>() / around.len() as f32;
                *out = current[i] + (mean - current[i]) * factor;
            }
        });
        positions.copy_from_slice(&next);
    }
}

/// Area-weighted vertex normals.
pub(super) fn vertex_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut normals = vec![Vec3::ZERO; positions.len()];
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| positions[i as usize]);
        let n = (b - a).cross(c - a);
        for &i in t {
            normals[i as usize] += n;
        }
    }
    normals.iter().map(|n| n.normalize_or_zero()).collect()
}

/// Fitting the surface to the splats ([`fit_to_splats`]) looks at splat
/// centers summed over buckets of this many cells per side,
const FIT_BUCKET: usize = 2;
/// up to this many cells from a vertex,
pub(super) const FIT_REACH: f32 = 6.0;
/// weighted by a Gaussian of this many cells across the surface.
const FIT_SPREAD: f32 = 1.0;
/// Fitted surfaces stay this many cells outside the middle of their layer
/// of splats, so the two sides of a thin sheet don't meet.
const FIT_OFFSET: f32 = 0.5;

/// Moves each vertex along its normal into the middle of the layer of splat
/// centers under it, [`FIT_OFFSET`] cells short, and returns the moved
/// positions.
///
/// The middle is found by mean shift: the opacity-weighted centers near the
/// vertex (within [`FIT_SPREAD`] cells across the surface), as offsets along
/// the normal, are averaged with a Gaussian around the current guess, which
/// moves to that average, with the Gaussian narrowing step by step. It ends
/// on the densest part of the layer, ignoring stray splats in front of it.
pub(super) fn fit_to_splats(
    positions: &[Vec3],
    normals: &[Vec3],
    blobs: &[Blob],
    ids: &[u32],
    grid: &Grid,
    progress: Span,
) -> Result<Vec<Vec3>, Cancelled> {
    let buckets = Buckets::new(blobs, ids, grid);
    progress.set(0.2)?;

    let cell = grid.cell;
    let reach = FIT_REACH * cell;
    let mut moved = positions.to_vec();
    for_each_chunk(&mut moved, progress.span(0.2, 1.0), |first, out| {
        // (offset along the normal, weight) of the buckets near a vertex.
        let mut near: Vec<(f32, f32)> = Vec::new();
        for (k, out) in out.iter_mut().enumerate() {
            let (v, n) = (positions[first + k], normals[first + k]);
            if n == Vec3::ZERO {
                continue;
            }
            buckets.near(v, n, reach, &mut near);
            if near.iter().map(|&(_, w)| w).sum::<f32>() < 0.5 {
                continue;
            }
            let s = layer_middle(&near, cell);
            *out = v + n * (s.clamp(-reach, reach) + FIT_OFFSET * cell);
        }
    })?;
    Ok(moved)
}

/// Opacity-weighted means of splat centers per bucket of [`FIT_BUCKET`]
/// cells: each bucket then acts as one point, which keeps the search short.
struct Buckets {
    origin: Vec3,
    /// A bucket's width.
    size: f32,
    dims: [usize; 3],
    /// Per bucket, the opacity summed over its centers.
    weight: Vec<f32>,
    /// Per bucket, the weighted mean of its centers.
    center: Vec<Vec3>,
    /// The Gaussian's width across the surface ([`FIT_SPREAD`]): twice its
    /// variance.
    across: f32,
}

impl Buckets {
    /// The buckets of `blobs[ids]` over `grid`.
    fn new(blobs: &[Blob], ids: &[u32], grid: &Grid) -> Self {
        let dims = grid.n.map(|n| n.div_ceil(FIT_BUCKET));
        let mut buckets = Self {
            origin: grid.origin,
            size: grid.cell * FIT_BUCKET as f32,
            dims,
            weight: vec![0.0; dims.iter().product()],
            center: Vec::new(),
            across: 2.0 * (FIT_SPREAD * grid.cell).powi(2),
        };
        buckets.center = vec![Vec3::ZERO; buckets.weight.len()];
        for &i in ids {
            let b = &blobs[i as usize];
            let k = buckets.index(buckets.bucket(b.center));
            buckets.weight[k] += b.alpha;
            buckets.center[k] += b.center * b.alpha;
        }
        for (c, &w) in buckets.center.iter_mut().zip(&buckets.weight) {
            if w > 0.0 {
                *c /= w;
            }
        }
        buckets
    }

    /// The bucket holding `p`, or the nearest one.
    fn bucket(&self, p: Vec3) -> [usize; 3] {
        std::array::from_fn(|a| {
            (((p[a] - self.origin[a]) / self.size).floor().max(0.0) as usize).min(self.dims[a] - 1)
        })
    }

    fn index(&self, b: [usize; 3]) -> usize {
        (b[2] * self.dims[1] + b[1]) * self.dims[0] + b[0]
    }

    /// Fills `near` with the buckets within `reach` of vertex `v` (normal
    /// `n`) along the normal and across it: their offsets along it, and
    /// their weights falling off across it.
    fn near(&self, v: Vec3, n: Vec3, reach: f32, near: &mut Vec<(f32, f32)>) {
        near.clear();
        let (lo, hi) = (
            self.bucket(v - Vec3::splat(reach)),
            self.bucket(v + Vec3::splat(reach)),
        );
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let i = self.index([x, y, z]);
                    if self.weight[i] == 0.0 {
                        continue;
                    }
                    let d = self.center[i] - v;
                    let h = d.dot(n);
                    let t = d.length_squared() - h * h;
                    if h.abs() <= reach && t <= reach * reach {
                        near.push((h, self.weight[i] * (-t / self.across).exp()));
                    }
                }
            }
        }
    }
}

/// The middle of the layer of `near` buckets (offsets along the normal,
/// weights), by mean shift with a Gaussian narrowing from 3 cells to 1.
fn layer_middle(near: &[(f32, f32)], cell: f32) -> f32 {
    let mut s = 0.0;
    for sigma in [3.0, 2.0, 1.5, 1.0, 1.0, 1.0] {
        let along = 2.0 * (sigma * cell).powi(2);
        let (mut num, mut den) = (0.0, 0.0);
        for &(h, w) in near {
            let w = w * (-(h - s) * (h - s) / along).exp();
            num += w * h;
            den += w;
        }
        if den < 1e-6 {
            break;
        }
        s = num / den;
    }
    s
}
