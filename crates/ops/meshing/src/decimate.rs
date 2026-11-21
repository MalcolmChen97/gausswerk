//! Simplifying a mesh by collapsing edges where that changes it least:
//! quadric error metrics (Garland & Heckbert), in six dimensions so colors
//! count as well as shape ("Simplifying surfaces with color and texture
//! using quadric error metrics", 1998).
//!
//! Each vertex is a point in 6D: its position and its color scaled by a
//! weight. Each triangle spans a plane in that space, and a vertex's
//! *quadric* sums the squared distances to the planes of the triangles
//! around it, as a quadratic function of a point. Collapsing an edge merges
//! its two vertices into one where the sum of their quadrics is smallest:
//! the solved optimum, or one of the two ends or their midpoint if that's
//! lower (or the optimum lies too far off). Edges are collapsed cheapest
//! first while the error stays below a tolerance. Flat areas of even color
//! merge into large triangles, while curves, creases and color edges keep
//! their vertices.
//!
//! **Rims** (open edges, where blockers cut the mesh) that aren't locked
//! simplify too: each rim edge adds the plane through it, square to its
//! triangle, to its ends' quadrics, weighted heavily, so rim vertices merge
//! along straight runs of the rim but hardly move off it (Garland and
//! Heckbert's boundary constraint planes).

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

    /// The squared distance to the plane `n · x + d = 0` in position
    /// (`n` of length 1), whatever the color.
    fn plane(n: glam::DVec3, d: f64) -> Self {
        let n = n.to_array();
        let mut q = Self::ZERO;
        for i in 0..3 {
            for j in i..3 {
                q.a[packed(i, j)] = n[i] * n[j];
            }
            q.b[i] = d * n[i];
        }
        q.c = d * d;
        q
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

    /// The point where this is smallest. Along directions it doesn't
    /// constrain (along a flat area, whose quadric has no curvature there),
    /// it stays at `near`: this solves `(A + εI) v = ε near − b`, which
    /// minimizes `q(v) + ε |v − near|²`. `None` if that fails.
    fn minimum(&self, near: &Point) -> Option<Point> {
        let mut m: [[f64; DIM]; DIM] =
            std::array::from_fn(|i| std::array::from_fn(|j| self.a[packed(i.min(j), i.max(j))]));
        let trace: f64 = (0..DIM).map(|i| m[i][i]).sum();
        // Small next to the quadric's curvature, large next to rounding.
        let eps = 1e-6 * trace / DIM as f64;
        if !(eps > 0.0 && eps.is_finite()) {
            return None;
        }
        let mut x: Point = std::array::from_fn(|i| eps * near[i] - self.b[i]);
        for (i, row) in m.iter_mut().enumerate() {
            row[i] += eps;
        }
        // Cholesky (A + εI is positive definite): m = L Lᵀ, then L y = x
        // and Lᵀ v = y.
        let mut l = [[0.0; DIM]; DIM];
        for i in 0..DIM {
            for j in 0..=i {
                let s = m[i][j] - (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
                if i == j {
                    if s.is_nan() || s <= 0.0 {
                        return None;
                    }
                    l[i][i] = s.sqrt();
                } else {
                    l[i][j] = s / l[j][j];
                }
            }
        }
        for i in 0..DIM {
            x[i] = (x[i] - (0..i).map(|k| l[i][k] * x[k]).sum::<f64>()) / l[i][i];
        }
        for i in (0..DIM).rev() {
            x[i] = (x[i] - (i + 1..DIM).map(|k| l[k][i] * x[k]).sum::<f64>()) / l[i][i];
        }
        x.iter().all(|v| v.is_finite()).then_some(x)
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
    /// over a patch of at most [`ERROR_PATCH`] times this across.
    pub distance: f32,
    /// World units a color change of 1 (black to white) counts as.
    pub color: f32,
}

/// The error of a collapse is the RMS distance from the planes merged into
/// it, over their area, but over no more than this many tolerances squared:
/// else a large flat face would hide a bevelled edge next to it.
///
/// It used to be 4 cells (this at the default tolerance of 0.3 cells).
/// Tied to the cell, finer cells kept about as many more triangles on
/// noisy, nearly flat surfaces as they made, even with the tolerance in
/// scene units: past the patch, the error of a merge grows with its area.
const ERROR_PATCH: f64 = 40.0 / 3.0;

/// A rim edge's plane counts as a strip of surface this many patches wide
/// along it: a rim moving by `d` over a patch then costs about twice `d`,
/// so rims stray about half as far as the rest.
const RIM_WEIGHT: f64 = 4.0;

/// Simplifies the mesh in place. `locked` vertices stay where they are
/// (tile seams, rims kept as they are); rims not locked simplify along
/// themselves. Returns each old vertex's new index (`u32::MAX` if it's
/// gone), as `surface::compact` does.
pub(super) fn decimate(
    positions: &mut Vec<Vec3>,
    colors: &mut Vec<Vec3>,
    indices: &mut Vec<u32>,
    locked: &[bool],
    tolerance: Tolerance,
    progress: Span,
) -> Result<Vec<u32>, Cancelled> {
    let n = positions.len();
    if n == 0 || tolerance.distance.is_nan() || tolerance.distance <= 0.0 {
        return Ok((0..n as u32).collect());
    }
    // Work in units of the tolerance around the mesh's middle, where f64
    // has plenty of precision.
    let origin = positions.iter().copied().sum::<Vec3>() / n as f32;
    let unit = tolerance.distance as f64;
    let color_scale = tolerance.color as f64 / unit;
    // Points are in units of the tolerance.
    let max_area = ERROR_PATCH * ERROR_PATCH;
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

    // Rims: directed edges whose reverse no triangle has.
    let xyz = |p: &Point| glam::DVec3::new(p[0], p[1], p[2]);
    let mut edges: Vec<(u32, u32, u32)> = tris
        .iter()
        .enumerate()
        .flat_map(|(k, t)| (0..3).map(move |e| (t[e], t[(e + 1) % 3], k as u32)))
        .collect();
    edges.sort_unstable();
    let mut rim = vec![false; n];
    for &(a, b, k) in &edges {
        let i = edges.partition_point(|e| (e.0, e.1) < (b, a));
        if edges.get(i).is_some_and(|e| (e.0, e.1) == (b, a)) {
            continue;
        }
        rim[a as usize] = true;
        rim[b as usize] = true;
        let [p0, p1, p2] = tris[k as usize].map(|i| xyz(&points[i as usize]));
        let (pa, pb) = (xyz(&points[a as usize]), xyz(&points[b as usize]));
        let along = pb - pa;
        let Some(n) = along.cross((p1 - p0).cross(p2 - p0)).try_normalize() else {
            continue;
        };
        let q = Quadric::plane(n, -n.dot(pa));
        let weight = along.length() * RIM_WEIGHT * ERROR_PATCH;
        quadrics[a as usize].add(&q, weight);
        quadrics[b as usize].add(&q, weight);
    }

    let mut version = vec![0u32; n];
    let mut removed = vec![false; n];
    // Vertices a collapse moved: the others keep their positions to the
    // bit (going to tolerance units and back rounds), so kept rims meet
    // the mesh of what's on their other side exactly.
    let mut moved = vec![false; n];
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
        let mid_color = (colors[ua] + colors[ub]) * 0.5;
        // A point's color, from its color coordinates if they count.
        let color_at = |p: &Point| {
            if color_scale > 0.0 {
                (Vec3::new(p[3] as f32, p[4] as f32, p[5] as f32) / color_scale as f32)
                    .clamp(Vec3::ZERO, Vec3::ONE)
            } else {
                mid_color
            }
        };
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
                let dist2 =
                    |x: &Point, y: &Point| -> f64 { (0..DIM).map(|k| (x[k] - y[k]).powi(2)).sum() };
                // The optimum, unless it's further from the midpoint than
                // the edge is long: there the quadrics, made of the surface
                // near the edge, no longer say much.
                let solved = q
                    .minimum(&mid)
                    .filter(|p| dist2(p, &mid) <= dist2(&points[ua], &points[ub]));
                let options = [
                    Some(candidate(b, a, points[ua], colors[ua])),
                    Some(candidate(a, b, points[ub], colors[ub])),
                    Some(candidate(a, b, mid, mid_color)),
                    solved.map(|p| candidate(a, b, p, color_at(&p))),
                ];
                options
                    .into_iter()
                    .flatten()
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
        // Two rim vertices across the surface (not along the rim): joining
        // them would pinch the mesh into a single vertex there.
        if shared.len() == 2 && rim[from] && rim[to] {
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
        rim[to] |= rim[from];
        // Collapses into a locked vertex leave it where it is.
        moved[to] |= points[to] != c.point;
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
        if moved[i] && !removed[i] {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64, z: f64) -> Point {
        [x, y, z, 0.0, 0.0, 0.0]
    }

    fn close(a: &Point, b: &Point) -> bool {
        (0..DIM).all(|k| (a[k] - b[k]).abs() < 1e-4)
    }

    #[test]
    fn the_optimum_of_three_faces_is_their_corner() {
        // A triangle on each of x = 1, y = 1 and z = 1, by the corner.
        let mut q = Quadric::ZERO;
        for t in [
            [p(1.0, 0.0, 0.0), p(1.0, 1.0, 0.0), p(1.0, 0.0, 1.0)],
            [p(0.0, 1.0, 0.0), p(0.0, 1.0, 1.0), p(1.0, 1.0, 0.0)],
            [p(0.0, 0.0, 1.0), p(1.0, 0.0, 1.0), p(0.0, 1.0, 1.0)],
        ] {
            q.add(&Quadric::triangle(t).unwrap(), 1.0);
        }
        let corner = q.minimum(&p(0.2, 0.3, 0.4)).unwrap();
        assert!(close(&corner, &p(1.0, 1.0, 1.0)), "{corner:?}");
    }

    #[test]
    fn on_a_flat_area_the_optimum_stays_near_the_point_given() {
        // Two triangles of the plane z = 2, all black: along the plane,
        // nothing to choose, so the point given only moves onto the plane
        // (and to their color).
        let mut q = Quadric::ZERO;
        for t in [
            [p(0.0, 0.0, 2.0), p(1.0, 0.0, 2.0), p(0.0, 1.0, 2.0)],
            [p(1.0, 0.0, 2.0), p(1.0, 1.0, 2.0), p(0.0, 1.0, 2.0)],
        ] {
            q.add(&Quadric::triangle(t).unwrap(), 1.0);
        }
        let near = [0.3, 0.6, 1.5, 0.1, 0.2, 0.3];
        let v = q.minimum(&near).unwrap();
        assert!(close(&v, &p(0.3, 0.6, 2.0)), "{v:?}");
    }

    #[test]
    fn a_rim_plane_holds_a_point_on_it_whatever_the_color() {
        let q = Quadric::plane(glam::DVec3::X, -2.0);
        assert!(q.eval(&[2.0, 5.0, -3.0, 0.7, 0.1, 0.4]).abs() < 1e-12);
        assert!((q.eval(&p(5.0, 0.0, 0.0)) - 9.0).abs() < 1e-12);
    }
}
