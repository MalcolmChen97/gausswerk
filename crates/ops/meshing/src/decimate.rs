//! Simplifying a mesh by collapsing edges where that changes it least:
//! quadric error metrics (Garland & Heckbert), in six dimensions so colors
//! count as well as shape ("Simplifying surfaces with color and texture
//! using quadric error metrics", 1998).
//!
//! Each vertex is a point in 6D: its position and its color scaled by a
//! weight. Each triangle spans a plane in that space, and a vertex's
//! *quadric* sums the squared distances to the planes of the triangles
//! around it, as a quadratic function of a point. Collapsing an edge merges
//! its two vertices into one at whichever of the two ends and their midpoint
//! the sum of their quadrics is smallest (not the solved optimum); edges are
//! collapsed cheapest first while the error stays below a tolerance. Flat areas of even color merge into large triangles, while
//! curves and color edges keep their vertices.

use std::collections::BinaryHeap;

use glam::Vec3;

use gw_core::progress::{Cancelled, Span};

const DIM: usize = 6;
type Point = [f64; DIM];

/// Index of entry (i, j), i ≤ j, of a symmetric 6 × 6 matrix stored as its
/// upper triangle row by row.
const fn packed(i: usize, j: usize) -> usize {
    i * (2 * DIM - i + 1) / 2 + (j - i)
}

/// `vᵀ A v + 2 bᵀ v + c`: squared distance (summed, weighted) from point
/// `v` to a set of planes.
#[derive(Clone, Copy)]
struct Quadric {
    a: [f64; 21],
    b: Point,
    c: f64,
}

impl Quadric {
    const ZERO: Self = Self {
        a: [0.0; 21],
        b: [0.0; DIM],
        c: 0.0,
    };

    /// The squared distance to the plane through triangle `p`, or `None` for
    /// a degenerate triangle.
    fn triangle(p: [Point; 3]) -> Option<Self> {
        let sub = |x: &Point, y: &Point| -> Point { std::array::from_fn(|k| x[k] - y[k]) };
        let dot = |x: &Point, y: &Point| (0..DIM).map(|k| x[k] * y[k]).sum::<f64>();
        let normalize = |x: Point| -> Option<Point> {
            let len = dot(&x, &x).sqrt();
            (len > 1e-12).then(|| x.map(|v| v / len))
        };
        // An orthonormal basis e1, e2 of the triangle's plane.
        let e1 = normalize(sub(&p[1], &p[0]))?;
        let d = sub(&p[2], &p[0]);
        let along = dot(&d, &e1);
        let e2 = normalize(std::array::from_fn(|k| d[k] - along * e1[k]))?;
        let (p1e1, p1e2) = (dot(&p[0], &e1), dot(&p[0], &e2));
        let mut q = Self::ZERO;
        for i in 0..DIM {
            for j in i..DIM {
                let identity = if i == j { 1.0 } else { 0.0 };
                q.a[packed(i, j)] = identity - e1[i] * e1[j] - e2[i] * e2[j];
            }
            q.b[i] = p1e1 * e1[i] + p1e2 * e2[i] - p[0][i];
        }
        q.c = dot(&p[0], &p[0]) - p1e1 * p1e1 - p1e2 * p1e2;
        Some(q)
    }

    fn add(&mut self, other: &Self, weight: f64) {
        for (a, o) in self.a.iter_mut().zip(&other.a) {
            *a += o * weight;
        }
        for (b, o) in self.b.iter_mut().zip(&other.b) {
            *b += o * weight;
        }
        self.c += other.c * weight;
    }

    fn eval(&self, v: &Point) -> f64 {
        let mut sum = self.c;
        for i in 0..DIM {
            sum += 2.0 * self.b[i] * v[i] + self.a[packed(i, i)] * v[i] * v[i];
            for j in i + 1..DIM {
                sum += 2.0 * self.a[packed(i, j)] * v[i] * v[j];
            }
        }
        sum
    }
}

/// A possible collapse in the queue, cheapest first.
struct Candidate {
    error: f64,
    from: u32,
    to: u32,
    /// The vertices' versions when this was worked out: if either changed
    /// since, the candidate is stale.
    versions: [u32; 2],
    point: Point,
    color: Vec3,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.error == other.error
    }
}

impl Eq for Candidate {}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Candidate {
    // `BinaryHeap` pops the largest, so smaller errors compare larger.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.error.total_cmp(&self.error)
    }
}

/// How far a simplified mesh may stray.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tolerance {
    /// Largest RMS distance from the original surface, in world units,
    /// over a patch of at most [`ERROR_PATCH`] cells across.
    pub distance: f32,
    /// World units a color change of 1 (black to white) counts as.
    pub color: f32,
    /// The lattice's cell size.
    pub cell: f32,
}

/// The error of a collapse is the RMS distance from the planes merged into
/// it, over their area, but over no more than this many cells squared:
/// else a large flat face would hide a bevelled edge next to it.
const ERROR_PATCH: f64 = 4.0;

/// Simplifies the mesh in place. `locked` vertices stay where they are
/// (tile seams, open edges). Returns each old vertex's new index
/// (`u32::MAX` if it's gone), as `surface::compact` does.
pub(super) fn decimate(
    positions: &mut Vec<Vec3>,
    colors: &mut Vec<Vec3>,
    indices: &mut Vec<u32>,
    locked: &[bool],
    tolerance: Tolerance,
    progress: Span,
) -> Result<Vec<u32>, Cancelled> {
    let n = positions.len();
    if n == 0 || tolerance.distance <= 0.0 {
        return Ok((0..n as u32).collect());
    }
    // Work in units of the tolerance around the mesh's middle, where f64
    // has plenty of precision.
    let origin = positions.iter().copied().sum::<Vec3>() / n as f32;
    let unit = tolerance.distance as f64;
    let color_scale = tolerance.color as f64 / unit;
    let max_area = (ERROR_PATCH * tolerance.cell as f64 / unit).powi(2);
    let point = |p: Vec3, c: Vec3| -> Point {
        let p = (p - origin).as_dvec3() / unit;
        let c = c.as_dvec3() * color_scale;
        [p.x, p.y, p.z, c.x, c.y, c.z]
    };
    let mut points: Vec<Point> = (0..n).map(|i| point(positions[i], colors[i])).collect();
    let mut tris: Vec<[u32; 3]> = indices.as_chunks::<3>().0.to_vec();
    let mut alive = vec![true; tris.len()];
    let mut quadrics = vec![Quadric::ZERO; n];
    let mut area = vec![0.0f64; n];
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (k, t) in tris.iter().enumerate() {
        let p = t.map(|i| points[i as usize]);
        let [a, b, c] = p.map(|p| glam::DVec3::new(p[0], p[1], p[2]));
        let weight = (b - a).cross(c - a).length() * 0.5;
        if let Some(q) = Quadric::triangle(p) {
            for &i in t {
                quadrics[i as usize].add(&q, weight);
            }
        }
        for &i in t {
            area[i as usize] += weight;
            around[i as usize].push(k as u32);
        }
    }

    let mut version = vec![0u32; n];
    let mut removed = vec![false; n];
    let neighbours = |around: &[Vec<u32>], tris: &[[u32; 3]], v: u32| -> Vec<u32> {
        let mut out: Vec<u32> = around[v as usize]
            .iter()
            .flat_map(|&t| tris[t as usize])
            .filter(|&w| w != v)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    // The best collapse of edge (a, b), if one may happen.
    let plan = |a: u32,
                b: u32,
                points: &[Point],
                colors: &[Vec3],
                quadrics: &[Quadric],
                area: &[f64],
                version: &[u32]|
     -> Option<Candidate> {
        let (ua, ub) = (a as usize, b as usize);
        let mut q = quadrics[ua];
        q.add(&quadrics[ub], 1.0);
        let total_area = (area[ua] + area[ub]).clamp(1e-12, max_area);
        let error = |p: &Point| (q.eval(p).max(0.0) / total_area).sqrt();
        let candidate = |from: u32, to: u32, point: Point, color: Vec3| Candidate {
            error: error(&point),
            from,
            to,
            versions: [version[from as usize], version[to as usize]],
            point,
            color,
        };
        match (locked[ua], locked[ub]) {
            (true, true) => None,
            (true, false) => Some(candidate(b, a, points[ua], colors[ua])),
            (false, true) => Some(candidate(a, b, points[ub], colors[ub])),
            (false, false) => {
                let mid: Point = std::array::from_fn(|k| 0.5 * (points[ua][k] + points[ub][k]));
                let options = [
                    candidate(b, a, points[ua], colors[ua]),
                    candidate(a, b, points[ub], colors[ub]),
                    candidate(a, b, mid, (colors[ua] + colors[ub]) * 0.5),
                ];
                options
                    .into_iter()
                    .min_by(|x, y| x.error.total_cmp(&y.error))
            }
        }
    };

    let mut heap = BinaryHeap::new();
    for t in &tris {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if a < b
                && let Some(c) = plan(a, b, &points, colors, &quadrics, &area, &version)
                && c.error <= 1.0
            {
                heap.push(c);
            }
        }
    }

    let total = n.max(1);
    let mut collapsed = 0usize;
    while let Some(c) = heap.pop() {
        if c.error > 1.0 {
            break;
        }
        let (from, to) = (c.from as usize, c.to as usize);
        if removed[from]
            || removed[to]
            || version[from] != c.versions[0]
            || version[to] != c.versions[1]
        {
            continue;
        }
        // The triangles on the edge, and the other ones that would move.
        let shared: Vec<u32> = around[from]
            .iter()
            .copied()
            .filter(|t| tris[*t as usize].contains(&c.to))
            .collect();
        if shared.is_empty() || shared.len() > 2 {
            continue;
        }
        // The link condition: the two ends may only share the neighbours
        // across the edge's triangles, or the mesh would pinch.
        let (nf, nt) = (
            neighbours(&around, &tris, c.from),
            neighbours(&around, &tris, c.to),
        );
        let common = nf.iter().filter(|v| nt.binary_search(v).is_ok()).count();
        if common != shared.len() {
            continue;
        }
        // No triangle may flip over or collapse to a sliver.
        let new = Vec3::new(c.point[0] as f32, c.point[1] as f32, c.point[2] as f32);
        let pos = |i: u32| {
            let p = points[i as usize];
            Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
        };
        let flips = [from, to].iter().any(|&v| {
            around[v].iter().any(|&t| {
                if shared.contains(&t) {
                    return false;
                }
                let tri = tris[t as usize];
                let old = tri.map(pos);
                let moved = tri.map(|i| {
                    if i == c.from || i == c.to {
                        new
                    } else {
                        pos(i)
                    }
                });
                let n_old = (old[1] - old[0]).cross(old[2] - old[0]);
                let n_new = (moved[1] - moved[0]).cross(moved[2] - moved[0]);
                n_new.length_squared() < 1e-12
                    || n_old.dot(n_new) < 0.2 * n_old.length() * n_new.length()
            })
        });
        if flips {
            continue;
        }

        // Collapse: the edge's triangles go, `from`'s others move to `to`.
        for &t in &shared {
            alive[t as usize] = false;
            for &v in &tris[t as usize] {
                around[v as usize].retain(|&x| x != t);
            }
        }
        let moving = std::mem::take(&mut around[from]);
        for &t in &moving {
            for v in &mut tris[t as usize] {
                if *v == c.from {
                    *v = c.to;
                }
            }
        }
        around[to].extend(moving);
        removed[from] = true;
        points[to] = c.point;
        colors[to] = c.color;
        let q = quadrics[from];
        quadrics[to].add(&q, 1.0);
        area[to] += area[from];
        version[to] += 1;
        for w in neighbours(&around, &tris, c.to) {
            if let Some(next) = plan(c.to, w, &points, colors, &quadrics, &area, &version)
                && next.error <= 1.0
            {
                heap.push(next);
            }
        }
        collapsed += 1;
        if collapsed.is_multiple_of(65536) {
            progress.set(collapsed as f32 / total as f32)?;
        }
    }

    for (i, p) in points.iter().enumerate() {
        if !removed[i] {
            positions[i] = origin + Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) * unit as f32;
        }
    }
    *indices = tris
        .iter()
        .zip(&alive)
        .filter(|(_, a)| **a)
        .flat_map(|(t, _)| *t)
        .collect();
    let new_index = super::surface::compact(indices, n, |_| true);
    *positions = super::surface::remap(positions, &new_index);
    *colors = super::surface::remap(colors, &new_index);
    Ok(new_index)
}
