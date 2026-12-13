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
use rayon::prelude::*;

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
/// In tolerances rather than cells: past the patch, the error of a merge
/// grows with its area, so a patch tied to the cell would have finer cells
/// keep about as many more triangles on noisy, nearly flat surfaces as they
/// make, even with the tolerance in scene units.
const ERROR_PATCH: f64 = 40.0 / 3.0;

/// A rim edge's plane counts as a strip of surface this many patches wide
/// along it: a rim moving by `d` over a patch then costs about twice `d`,
/// so rims stray about half as far as the rest.
const RIM_WEIGHT: f64 = 4.0;

/// A patch's area, in tolerance units squared: see [`ERROR_PATCH`].
const MAX_AREA: f64 = ERROR_PATCH * ERROR_PATCH;

/// Simplifies the mesh in place. `locked` vertices stay where they are
/// (tile seams, rims kept as they are); rims not locked simplify along
/// themselves. Returns each old vertex's new index (`u32::MAX` if it's
/// gone), as `surface::compact` does.
pub(super) fn simplify(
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
    let mut mesh = Simplifier::new(positions, colors, indices, locked, tolerance);

    // Each edge once (from its lower end), planned on every thread.
    let first: Vec<Candidate> = mesh
        .tris
        .par_iter()
        .flat_map_iter(|t| {
            let mesh = &mesh;
            (0..3).filter_map(move |k| {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                (a < b).then(|| mesh.plan(a, b)).flatten()
            })
        })
        .collect();
    let mut heap = BinaryHeap::from(first);

    let mut collapsed = 0usize;
    while let Some(c) = heap.pop() {
        let Some(shared) = mesh.may_collapse(&c) else {
            continue;
        };
        mesh.collapse(&c, &shared);
        for w in mesh.neighbours(c.to) {
            if let Some(next) = mesh.plan(c.to, w) {
                heap.push(next);
            }
        }
        collapsed += 1;
        if collapsed.is_multiple_of(65536) {
            progress.set(collapsed as f32 / n as f32)?;
        }
    }
    Ok(mesh.finish(positions, indices))
}

/// Where [`simplify`] works: in units of the tolerance around the mesh's
/// middle, where f64 has plenty of precision, with colors scaled to count
/// as distances.
struct Units {
    origin: Vec3,
    /// World units per unit: the tolerance.
    unit: f64,
    /// Units a color change of 1 counts as (0: colors don't count).
    color_scale: f64,
}

impl Units {
    fn point(&self, p: Vec3, c: Vec3) -> Point {
        let p = (p - self.origin).as_dvec3() / self.unit;
        let c = c.as_dvec3() * self.color_scale;
        [p.x, p.y, p.z, c.x, c.y, c.z]
    }

    fn position(&self, p: &Point) -> Vec3 {
        self.origin + xyz_f32(p) * self.unit as f32
    }

    /// A point's color, from its color coordinates; `None` if colors don't
    /// count, so those say nothing.
    fn color(&self, p: &Point) -> Option<Vec3> {
        (self.color_scale > 0.0).then(|| {
            (Vec3::new(p[3] as f32, p[4] as f32, p[5] as f32) / self.color_scale as f32)
                .clamp(Vec3::ZERO, Vec3::ONE)
        })
    }
}

fn xyz(p: &Point) -> glam::DVec3 {
    glam::DVec3::new(p[0], p[1], p[2])
}

fn xyz_f32(p: &Point) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}

/// The mesh while [`simplify`] collapses its edges: per vertex and per
/// triangle, what deciding on a collapse reads and what making it changes.
///
/// It borrows the caller's colors and locks for as long as it lives (the
/// lifetime `'a`): colors change as vertices merge, and are compacted in
/// place by [`Simplifier::finish`].
struct Simplifier<'a> {
    units: Units,
    colors: &'a mut Vec<Vec3>,
    locked: &'a [bool],
    /// Per vertex, in [`Units`].
    points: Vec<Point>,
    quadrics: Vec<Quadric>,
    /// The area of the triangles merged into each vertex.
    area: Vec<f64>,
    /// The triangles around each vertex.
    around: Vec<Vec<u32>>,
    /// On a rim (an open edge).
    rim: Vec<bool>,
    /// Bumped when a collapse changes the vertex, which makes the
    /// candidates planned before stale.
    version: Vec<u32>,
    /// Merged into another vertex.
    removed: Vec<bool>,
    /// Moved by a collapse: the others keep their positions to the bit
    /// (going to tolerance units and back rounds), so kept rims meet the
    /// mesh of what's on their other side exactly.
    moved: Vec<bool>,
    tris: Vec<[u32; 3]>,
    /// Not collapsed away.
    alive: Vec<bool>,
}

impl<'a> Simplifier<'a> {
    fn new(
        positions: &[Vec3],
        colors: &'a mut Vec<Vec3>,
        indices: &[u32],
        locked: &'a [bool],
        tolerance: Tolerance,
    ) -> Self {
        let n = positions.len();
        let units = Units {
            origin: positions.iter().copied().sum::<Vec3>() / n as f32,
            unit: tolerance.distance as f64,
            color_scale: tolerance.color as f64 / tolerance.distance as f64,
        };
        let points = positions
            .iter()
            .zip(colors.iter())
            .map(|(&p, &c)| units.point(p, c))
            .collect();
        let tris: Vec<[u32; 3]> = indices.as_chunks::<3>().0.to_vec();
        let mut mesh = Self {
            units,
            colors,
            locked,
            points,
            quadrics: vec![Quadric::ZERO; n],
            area: vec![0.0; n],
            around: vec![Vec::new(); n],
            rim: vec![false; n],
            version: vec![0; n],
            removed: vec![false; n],
            moved: vec![false; n],
            alive: vec![true; tris.len()],
            tris,
        };
        mesh.add_triangles();
        mesh.add_rims();
        mesh
    }

    /// Each triangle's plane, weighted by its area, into its corners'
    /// quadrics.
    fn add_triangles(&mut self) {
        for (k, t) in self.tris.iter().enumerate() {
            let p = t.map(|i| self.points[i as usize]);
            let [a, b, c] = p.map(|p| xyz(&p));
            let weight = (b - a).cross(c - a).length() * 0.5;
            if let Some(q) = Quadric::triangle(p) {
                for &i in t {
                    self.quadrics[i as usize].add(&q, weight);
                }
            }
            for &i in t {
                self.area[i as usize] += weight;
                self.around[i as usize].push(k as u32);
            }
        }
    }

    /// Marks the rims (directed edges whose reverse no triangle has), and
    /// adds each rim edge's plane, square to its triangle, to its ends'
    /// quadrics.
    fn add_rims(&mut self) {
        let mut edges: Vec<(u32, u32, u32)> = self
            .tris
            .iter()
            .enumerate()
            .flat_map(|(k, t)| (0..3).map(move |e| (t[e], t[(e + 1) % 3], k as u32)))
            .collect();
        edges.sort_unstable();
        for &(a, b, k) in &edges {
            let i = edges.partition_point(|e| (e.0, e.1) < (b, a));
            if edges.get(i).is_some_and(|e| (e.0, e.1) == (b, a)) {
                continue;
            }
            self.rim[a as usize] = true;
            self.rim[b as usize] = true;
            let [p0, p1, p2] = self.tris[k as usize].map(|i| xyz(&self.points[i as usize]));
            let (pa, pb) = (xyz(&self.points[a as usize]), xyz(&self.points[b as usize]));
            let along = pb - pa;
            let Some(n) = along.cross((p1 - p0).cross(p2 - p0)).try_normalize() else {
                continue;
            };
            let q = Quadric::plane(n, -n.dot(pa));
            let weight = along.length() * RIM_WEIGHT * ERROR_PATCH;
            self.quadrics[a as usize].add(&q, weight);
            self.quadrics[b as usize].add(&q, weight);
        }
    }

    /// The vertices sharing a triangle with `v`, sorted.
    fn neighbours(&self, v: u32) -> Vec<u32> {
        let mut out: Vec<u32> = self.around[v as usize]
            .iter()
            .flat_map(|&t| self.tris[t as usize])
            .filter(|&w| w != v)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The best collapse of edge (a, b), if one may happen within the
    /// tolerance.
    fn plan(&self, a: u32, b: u32) -> Option<Candidate> {
        let (ua, ub) = (a as usize, b as usize);
        let (points, colors) = (&self.points, &self.colors);
        let mut q = self.quadrics[ua];
        q.add(&self.quadrics[ub], 1.0);
        let total_area = (self.area[ua] + self.area[ub]).clamp(1e-12, MAX_AREA);
        let candidate = |from: u32, to: u32, point: Point, color: Vec3| Candidate {
            error: (q.eval(&point).max(0.0) / total_area).sqrt(),
            from,
            to,
            versions: [self.version[from as usize], self.version[to as usize]],
            point,
            color,
        };
        let best = match (self.locked[ua], self.locked[ub]) {
            (true, true) => None,
            (true, false) => Some(candidate(b, a, points[ua], colors[ua])),
            (false, true) => Some(candidate(a, b, points[ub], colors[ub])),
            (false, false) => {
                let mid: Point = std::array::from_fn(|k| 0.5 * (points[ua][k] + points[ub][k]));
                let mid_color = (colors[ua] + colors[ub]) * 0.5;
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
                    solved.map(|p| candidate(a, b, p, self.units.color(&p).unwrap_or(mid_color))),
                ];
                options
                    .into_iter()
                    .flatten()
                    .min_by(|x, y| x.error.total_cmp(&y.error))
            }
        };
        best.filter(|c| c.error <= 1.0)
    }

    /// The triangles on `c`'s edge, if `c` still holds and collapsing it
    /// keeps the mesh from pinching or folding over.
    fn may_collapse(&self, c: &Candidate) -> Option<Vec<u32>> {
        let (from, to) = (c.from as usize, c.to as usize);
        if self.removed[from]
            || self.removed[to]
            || self.version[from] != c.versions[0]
            || self.version[to] != c.versions[1]
        {
            return None;
        }
        let shared: Vec<u32> = self.around[from]
            .iter()
            .copied()
            .filter(|t| self.tris[*t as usize].contains(&c.to))
            .collect();
        if shared.is_empty() || shared.len() > 2 {
            return None;
        }
        // Two rim vertices across the surface (not along the rim): joining
        // them would pinch the mesh into a single vertex there.
        if shared.len() == 2 && self.rim[from] && self.rim[to] {
            return None;
        }
        // The link condition: the two ends may only share the neighbours
        // across the edge's triangles, or the mesh would pinch.
        let (nf, nt) = (self.neighbours(c.from), self.neighbours(c.to));
        let common = nf.iter().filter(|v| nt.binary_search(v).is_ok()).count();
        if common != shared.len() || self.flips(c, &shared) {
            return None;
        }
        Some(shared)
    }

    /// Whether `c` would flip one of the triangles that move over, or
    /// collapse it to a sliver (the edge's own, `shared`, go).
    fn flips(&self, c: &Candidate, shared: &[u32]) -> bool {
        let new = xyz_f32(&c.point);
        let pos = |i: u32| xyz_f32(&self.points[i as usize]);
        [c.from, c.to].iter().any(|&v| {
            self.around[v as usize].iter().any(|&t| {
                if shared.contains(&t) {
                    return false;
                }
                let tri = self.tris[t as usize];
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
        })
    }

    /// Merges `c.from` into `c.to`: the edge's triangles (`shared`) go,
    /// `from`'s others move to `to`.
    fn collapse(&mut self, c: &Candidate, shared: &[u32]) {
        let (from, to) = (c.from as usize, c.to as usize);
        for &t in shared {
            self.alive[t as usize] = false;
            for &v in &self.tris[t as usize] {
                self.around[v as usize].retain(|&x| x != t);
            }
        }
        let moving = std::mem::take(&mut self.around[from]);
        for &t in &moving {
            for v in &mut self.tris[t as usize] {
                if *v == c.from {
                    *v = c.to;
                }
            }
        }
        self.around[to].extend(moving);
        self.removed[from] = true;
        self.rim[to] |= self.rim[from];
        // Collapses into a locked vertex leave it where it is.
        self.moved[to] |= self.points[to] != c.point;
        self.points[to] = c.point;
        self.colors[to] = c.color;
        let q = self.quadrics[from];
        self.quadrics[to].add(&q, 1.0);
        self.area[to] += self.area[from];
        self.version[to] += 1;
    }

    /// Writes the moved vertices back to world units, drops the collapsed
    /// triangles and the merged vertices, and returns each old vertex's new
    /// index.
    fn finish(self, positions: &mut Vec<Vec3>, indices: &mut Vec<u32>) -> Vec<u32> {
        for (i, p) in self.points.iter().enumerate() {
            if self.moved[i] && !self.removed[i] {
                positions[i] = self.units.position(p);
            }
        }
        *indices = self
            .tris
            .iter()
            .zip(&self.alive)
            .filter(|(_, a)| **a)
            .flat_map(|(t, _)| *t)
            .collect();
        let new_index = super::surface::compact(indices, positions.len(), |_| true);
        *positions = super::surface::remap(positions, &new_index);
        *self.colors = super::surface::remap(self.colors, &new_index);
        new_index
    }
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
