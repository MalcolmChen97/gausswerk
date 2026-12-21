//! Soft selection: transforms that also move what's near the selection,
//! less the farther away it is, so a moved patch stays joined to what's
//! around it instead of tearing away.
//!
//! A point's weight is `w = falloff(u)`, `u` growing from 0 to 1 with its
//! distance `d` to the nearest selected splat center or selected mesh face:
//! 1 at the selection, easing to 0 at the radius. `u` comes from a
//! [`SoftField`], a grid of cells an eighth of the radius wide holding it
//! at their centers (from an exact Euclidean distance transform of the
//! cells the selection is in), read with trilinear interpolation. That
//! blunts the distance's tip at the selection, so `u` is 0 within
//! [`CORE`] cells of it: whatever lies right at the selection moves all the
//! way with it, rather than nearly.
//!
//! A soft transform `D` moves a point `p` to `p + w (D p − p)`. Splats move
//! by its Jacobian `J = I + w (A − I) + (D p − p) ⊗ ∇w` (`A`: the linear part
//! of `D`): its last term stretches and tilts the splats in the falloff, so
//! the slope up to a raised patch is covered by splats lying along it.
//! The selection itself moves rigidly, as without soft selection. What
//! moves with it lies in the selection's layer alone, as selection tools
//! work in the active layer only (`docs/ux-grammar.md`).
//!
//! `project.wgsl` in gw-render evaluates the same field and deformation for
//! the live preview; keep the two in sync.

use std::sync::Arc;

use glam::{Mat3, Mat4, Vec3};
use rayon::prelude::*;

use crate::transform::deform_splats_by;
use crate::{Command, Document, SplatCloud};

/// Field cells per radius.
pub const CELLS_PER_RADIUS: f32 = 8.0;

/// Cells around the selection with full weight. A point of a cell the
/// selection is in is interpolated from the eight cell centers around it,
/// which are at most √3 cells from that cell: with them all at 0, the
/// selection's own points get weight 1 exactly.
pub(crate) const CORE: f32 = 1.75;

/// Most cells a field may have. A selection too big for that many cells
/// of an eighth of the radius gets coarser ones.
pub const MAX_CELLS: usize = 1 << 23;

/// Most cells along an axis: WebGPU's guaranteed largest 3D texture, which
/// the preview keeps the field in.
pub(crate) const MAX_AXIS: usize = 2048;

/// The falloff `w(u)` for `u = d / radius`: 1 at the selection, easing to 0
/// at the radius (a smoothstep), and its derivative `dw/du`.
pub fn falloff(u: f32) -> (f32, f32) {
    let u = u.clamp(0.0, 1.0);
    (1.0 - u * u * (3.0 - 2.0 * u), -6.0 * u * (1.0 - u))
}

/// Distances to the selection on a grid, for weighting a soft transform.
#[derive(Clone, Debug, PartialEq)]
pub struct SoftField {
    /// World position of the grid's minimum corner.
    pub origin: Vec3,
    /// Width of a cell in world units.
    pub cell: f32,
    /// Cells per axis.
    pub dims: [usize; 3],
    /// The radius the weights fall off over, in world units.
    pub radius: f32,
    /// The layer the selection is in: the splats and mesh vertices the
    /// field moves besides the selection are this layer's alone.
    pub layer: usize,
    /// `u` at each cell's center (see the module docs), x fastest, then y,
    /// then z.
    pub values: Vec<f32>,
}

impl SoftField {
    /// The field around world points `seeds` (the selection, in layer
    /// `layer`), weighting points within `radius` of them. `None` without
    /// seeds or radius.
    pub fn new(seeds: &[Vec3], radius: f32, layer: usize) -> Option<Self> {
        if seeds.is_empty()
            || radius.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
            || !radius.is_finite()
        {
            return None;
        }
        let (lo, hi) = seeds
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), &p| {
                (lo.min(p), hi.max(p))
            });
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        // Cells beyond the radius (and one more for interpolation) all
        // read 1, so points outside the grid can too.
        let grid = |cell: f32| {
            let pad = radius + 2.0 * cell;
            let size = hi - lo + Vec3::splat(2.0 * pad);
            let dims = (size / cell)
                .ceil()
                .max(Vec3::splat(2.0))
                .to_array()
                .map(|n| n as usize);
            (lo - Vec3::splat(pad), dims)
        };
        let mut cell = radius / CELLS_PER_RADIUS;
        let (mut origin, mut dims) = grid(cell);
        loop {
            let cells = dims.iter().product::<usize>() as f32 / MAX_CELLS as f32;
            let longest = *dims.iter().max().expect("three axes") as f32 / MAX_AXIS as f32;
            let ratio = cells.cbrt().max(longest);
            if ratio <= 1.0 {
                break;
            }
            cell *= ratio.max(1.01);
            (origin, dims) = grid(cell);
        }
        let [nx, ny, _] = dims;
        // Squared distances in cells: 0 where the selection is.
        let mut values = vec![f32::INFINITY; dims.iter().product()];
        for &p in seeds {
            let c = ((p - origin) / cell).floor();
            let [x, y, z] = c.to_array().map(|v| v as usize);
            values[x + nx * (y + ny * z)] = 0.0;
        }
        for axis in 0..3 {
            distance_pass(&mut values, dims, axis);
        }
        // Distance in cells to u: 0 within the core, 1 at the radius.
        let span = (radius / cell - CORE).max(1.0);
        values
            .par_iter_mut()
            .for_each(|v| *v = ((v.sqrt() - CORE) / span).clamp(0.0, 1.0));
        Some(Self {
            origin,
            cell,
            dims,
            radius,
            layer,
            values,
        })
    }

    /// The field around `doc`'s selection: selected splats' centers and
    /// selected mesh faces (sampled finer than a cell). `None` if nothing
    /// is selected.
    pub fn around_selection(doc: &Document, radius: f32) -> Option<Self> {
        let points = selection_points(doc, radius / CELLS_PER_RADIUS);
        Self::new(&points, radius, doc.active_layer())
    }

    /// The world-space box the field covers; it reads 1 (no weight)
    /// outside it.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let size = Vec3::from(self.dims.map(|n| n as f32)) * self.cell;
        (self.origin, self.origin + size)
    }

    fn at(&self, x: usize, y: usize, z: usize) -> f32 {
        let [nx, ny, _] = self.dims;
        self.values[x + nx * (y + ny * z)]
    }

    /// `u` (0 at the selection, 1 from the radius on) at world point `p`,
    /// and its gradient (per world unit), interpolated trilinearly between
    /// cell centers.
    pub fn level(&self, p: Vec3) -> (f32, Vec3) {
        // Cell centers are at whole coordinates.
        let g = (p - self.origin) / self.cell - Vec3::splat(0.5);
        let last = Vec3::from(self.dims.map(|n| (n - 1) as f32));
        if g.cmplt(Vec3::ZERO).any() || g.cmpgt(last).any() || !g.is_finite() {
            return (1.0, Vec3::ZERO);
        }
        let base = g.floor().min(last - Vec3::ONE);
        let t = g - base;
        let [x, y, z] = base.to_array().map(|v| v as usize);
        let c = |dx: usize, dy: usize, dz: usize| self.at(x + dx, y + dy, z + dz);
        // Along x first, then y, then z, keeping the derivatives.
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let (c00, c10, c01, c11) = (
            [c(0, 0, 0), c(1, 0, 0)],
            [c(0, 1, 0), c(1, 1, 0)],
            [c(0, 0, 1), c(1, 0, 1)],
            [c(0, 1, 1), c(1, 1, 1)],
        );
        let x00 = lerp(c00[0], c00[1], t.x);
        let x10 = lerp(c10[0], c10[1], t.x);
        let x01 = lerp(c01[0], c01[1], t.x);
        let x11 = lerp(c11[0], c11[1], t.x);
        let y0 = lerp(x00, x10, t.y);
        let y1 = lerp(x01, x11, t.y);
        let value = lerp(y0, y1, t.z);
        let dx0 = lerp(c00[1] - c00[0], c10[1] - c10[0], t.y);
        let dx1 = lerp(c01[1] - c01[0], c11[1] - c11[0], t.y);
        let gradient = Vec3::new(
            lerp(dx0, dx1, t.z),
            lerp(x10 - x00, x11 - x01, t.z),
            y1 - y0,
        ) / self.cell;
        (value, gradient)
    }

    /// The weight at world point `p` and its gradient.
    pub fn weight(&self, p: Vec3) -> (f32, Vec3) {
        let (u, gradient) = self.level(p);
        let (w, dw) = falloff(u);
        (w, gradient * dw)
    }

    /// Where world point `p` goes when `delta` (a world-space transform)
    /// moves the selection, and the Jacobian there.
    pub fn deform(&self, delta: Mat4, p: Vec3) -> (Vec3, Mat3) {
        let (w, gradient) = self.weight(p);
        if w <= 0.0 {
            return (p, Mat3::IDENTITY);
        }
        let v = delta.transform_point3(p) - p;
        let a = Mat3::from_mat4(delta) - Mat3::IDENTITY;
        let outer = Mat3::from_cols(v * gradient.x, v * gradient.y, v * gradient.z);
        (p + v * w, Mat3::IDENTITY + a * w + outer)
    }

    /// The unselected splats of the field's layer that `doc` would let
    /// selection tools change (so not hidden, locked or deleted) that have
    /// some weight: what a soft transform moves besides the selection.
    pub fn band(&self, doc: &Document) -> Vec<u32> {
        let m = doc.layer_matrix(self.layer);
        let (lo, hi) = self.bounds();
        doc.indices_where(|i| {
            if doc.layer_of()[i] as usize != self.layer
                || doc.states()[i].is_selected()
                || !doc.is_selectable(i)
            {
                return false;
            }
            let p = m.transform_point3(doc.splats().positions[i].into());
            p.cmpge(lo).all() && p.cmple(hi).all() && self.weight(p).0 > 0.0
        })
    }
}

/// One pass of an exact Euclidean distance transform (Felzenszwalb and
/// Huttenlocher's lower envelope of parabolas) along `axis`, in place:
/// squared distances in cells, infinite where nothing is near yet.
fn distance_pass(values: &mut [f32], dims: [usize; 3], axis: usize) {
    let [nx, ny, nz] = dims;
    let len = dims[axis];
    let stride = [1, nx, nx * ny][axis];
    let starts: Vec<usize> = match axis {
        0 => (0..ny * nz).map(|r| r * nx).collect(),
        1 => (0..nz)
            .flat_map(|z| (0..nx).map(move |x| z * nx * ny + x))
            .collect(),
        _ => (0..nx * ny).collect(),
    };
    let lines: Vec<Vec<f32>> = starts
        .par_iter()
        .map(|&start| {
            let f: Vec<f32> = (0..len).map(|k| values[start + k * stride]).collect();
            envelope(&f)
        })
        .collect();
    for (start, line) in starts.into_iter().zip(lines) {
        for (k, v) in line.into_iter().enumerate() {
            values[start + k * stride] = v;
        }
    }
}

/// `d[q] = min over p of (q − p)² + f[p]` for one line.
fn envelope(f: &[f32]) -> Vec<f32> {
    // Parabolas of the envelope (their vertices) and where each one starts.
    let mut v: Vec<usize> = Vec::new();
    let mut z: Vec<f64> = Vec::new();
    let height = |p: usize| f64::from(f[p]) + (p * p) as f64;
    for q in (0..f.len()).filter(|&q| f[q].is_finite()) {
        loop {
            let Some(&p) = v.last() else {
                v.push(q);
                z.push(f64::NEG_INFINITY);
                break;
            };
            // Where parabola q comes below parabola p.
            let s = (height(q) - height(p)) / (2.0 * (q - p) as f64);
            if s <= *z.last().expect("one start per parabola") {
                v.pop();
                z.pop();
            } else {
                v.push(q);
                z.push(s);
                break;
            }
        }
    }
    if v.is_empty() {
        return vec![f32::INFINITY; f.len()];
    }
    let mut k = 0;
    (0..f.len())
        .map(|q| {
            while k + 1 < v.len() && z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            let d = q as f64 - p as f64;
            (d * d + f64::from(f[p])) as f32
        })
        .collect()
}

/// World points covering `doc`'s selection: the selected splats' centers
/// and points on the selected mesh faces at most `spacing` apart.
pub(crate) fn selection_points(doc: &Document, spacing: f32) -> Vec<Vec3> {
    let matrices: Vec<Mat4> = (0..doc.layers().len())
        .map(|l| doc.layer_matrix(l))
        .collect();
    let mut points: Vec<Vec3> = doc
        .selected_indices()
        .par_iter()
        .map(|&i| {
            let i = i as usize;
            matrices[doc.layer_of()[i] as usize].transform_point3(doc.splats().positions[i].into())
        })
        .collect();
    for (placed, bits) in doc.selected_faces() {
        let p = placed.primitive;
        for (t, tri) in p.indices.as_chunks::<3>().0.iter().enumerate() {
            if !bits.contains(t) {
                continue;
            }
            let [a, b, c] = tri.map(|i| {
                placed
                    .matrix
                    .transform_point3(p.positions[i as usize].into())
            });
            let longest = (b - a).length().max((c - a).length()).max((c - b).length());
            let n = ((longest / spacing).ceil() as usize).clamp(1, 64);
            for i in 0..=n {
                for j in 0..=n - i {
                    let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
                    points.push(a + (b - a) * u + (c - a) * v);
                }
            }
        }
    }
    points
}

/// Moves the unselected splats near the selection by a soft transform: the
/// band around it, which [`crate::transform::transform_command_soft`] adds
/// to the rigid move of the selection itself.
pub(crate) struct DeformBand {
    name: String,
    field: Arc<SoftField>,
    delta: Mat4,
    indices: Vec<u32>,
    /// Their data from before, while the edit is applied. The deformation
    /// can't be inverted exactly, so undo restores this instead.
    before: Option<SplatCloud>,
}

impl DeformBand {
    /// `None` if no splat is in the band.
    pub(crate) fn new(
        doc: &Document,
        field: Arc<SoftField>,
        delta: Mat4,
        name: impl Into<String>,
    ) -> Option<Self> {
        let indices = field.band(doc);
        (!indices.is_empty()).then(|| Self {
            name: name.into(),
            field,
            delta,
            indices,
            before: None,
        })
    }
}

impl Command for DeformBand {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.before = Some(doc.splats().subset(&self.indices));
        let (field, delta) = (&self.field, self.delta);
        deform_splats_by(doc, &self.indices, |p| field.deform(delta, p));
    }

    fn revert(&mut self, doc: &mut Document) {
        if let Some(before) = self.before.take() {
            doc.edit_splats(&self.indices)
                .splats
                .set_subset(&self.indices, &before);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_euclidean_distance() {
        let seeds = [Vec3::ZERO, Vec3::new(3.0, 0.0, 0.0)];
        let field = SoftField::new(&seeds, 2.0, 0).unwrap();
        let cells = field.radius / field.cell;
        // Seeds stand for their cells, so distances are off by up to half
        // a cell's diagonal.
        let slack = 0.5 * 3f32.sqrt() / (cells - CORE);
        for (p, d) in [
            (Vec3::new(0.0, 1.0, 0.0), 1.0),
            (Vec3::new(1.5, 0.0, 0.0), 1.5),
            (Vec3::new(3.0, 0.0, -0.8), 0.8),
            (Vec3::new(0.0, 1.2, 1.2), 1.2 * 2f32.sqrt()),
        ] {
            let (u, _) = field.level(p);
            let expected = (d / field.cell - CORE) / (cells - CORE);
            assert!((u - expected).abs() <= slack, "{p}: {u} vs {expected}");
        }
        // Full weight at the seeds, wherever they are in their cells.
        for p in [Vec3::ZERO, Vec3::new(3.0, 0.0, 0.0)] {
            assert_eq!(field.weight(p).0, 1.0, "{p}");
        }
        assert_eq!(field.level(Vec3::new(0.0, 2.5, 0.0)).0, 1.0);
        assert_eq!(field.level(Vec3::splat(100.0)), (1.0, Vec3::ZERO));
    }

    #[test]
    fn seeds_anywhere_in_a_cell_get_full_weight() {
        for (i, p) in [
            Vec3::new(0.01, 0.01, 0.01),
            Vec3::new(0.124, 0.124, 0.124),
            Vec3::new(0.3, -0.7, 0.55),
        ]
        .into_iter()
        .enumerate()
        {
            let field = SoftField::new(&[p], 1.0, 0).unwrap();
            assert_eq!(field.weight(p).0, 1.0, "seed {i} at {p}");
        }
    }

    #[test]
    fn gradient_matches_differences() {
        let field = SoftField::new(&[Vec3::ZERO, Vec3::new(0.3, 0.1, 0.0)], 1.0, 0).unwrap();
        let p = Vec3::new(0.41, 0.37, -0.29);
        let (_, g) = field.weight(p);
        let h = 1e-3;
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let numeric = (field.weight(p + axis * h).0 - field.weight(p - axis * h).0) / (2.0 * h);
            assert!(
                (numeric - g.dot(axis)).abs() < 2e-2,
                "{axis}: {numeric} vs {g}"
            );
        }
    }

    #[test]
    fn deformation_fades_out() {
        let field = SoftField::new(&[Vec3::ZERO], 1.0, 0).unwrap();
        let up = Mat4::from_translation(Vec3::Y);
        // At the selection: moved all the way.
        let (q, _) = field.deform(up, Vec3::ZERO);
        assert!(q.abs_diff_eq(Vec3::Y, 1e-5), "{q}");
        // Beyond the radius: not at all.
        let far = Vec3::new(2.0, 0.0, 0.0);
        assert_eq!(field.deform(up, far), (far, Mat3::IDENTITY));
        // Between: part way, tilted along the slope (the Jacobian maps the
        // ground's direction outwards to one rising towards the selection).
        let (q, j) = field.deform(up, Vec3::new(0.5, 0.0, 0.0));
        assert!(q.y > 0.0 && q.y < 1.0, "{q}");
        let outwards = j * Vec3::X;
        assert!(outwards.y < 0.0, "{outwards}");
    }

    /// Flat splats (thin along y) in a row along x, from 0 to 2.
    fn row() -> Document {
        Document::new(row_cloud(), "row")
    }

    fn row_cloud() -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(21, 0);
        for i in 0..=20 {
            cloud.positions.push([i as f32 * 0.1, 0.0, 0.0]);
            cloud
                .scales
                .push([0.05f32.ln(), 0.001f32.ln(), 0.05f32.ln()]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        cloud
    }

    #[test]
    fn soft_moves_stay_in_the_selections_layer() {
        use crate::transform::transform_command_soft;
        use crate::{Layer, SelectionChange, SplatState, assert_undoes};
        // The same row again in a second layer, lying on the first.
        let mut doc = row();
        doc.add_layer(Layer::new("copy"), row_cloud(), SplatState::default(), 1);
        doc.set_active_layer(0);
        let mut select = SelectionChange::from_fn("t", &doc, |i, _| i == 0).unwrap();
        select.apply(&mut doc);
        let field = Arc::new(SoftField::around_selection(&doc, 1.0).unwrap());
        let band = field.band(&doc);
        assert!(
            band.contains(&5) && band.iter().all(|&i| i < 21),
            "{band:?}"
        );

        let up = Mat4::from_translation(Vec3::Y);
        let command = transform_command_soft(&doc, up, "Move", Some(&field)).unwrap();
        assert_undoes(&mut doc, command);
        let y = |i: usize| doc.splats().positions[i][1];
        assert!(y(5) > 0.0, "{}", y(5));
        assert!((21..42).all(|i| y(i) == 0.0), "the other layer stays put");
    }

    #[test]
    fn soft_move_carries_the_band_along() {
        use crate::transform::transform_command_soft;
        use crate::{SelectionChange, assert_undoes};
        let mut doc = row();
        // Select the first splat, lock the one at 0.4.
        let mut select = SelectionChange::from_fn("t", &doc, |i, _| i == 0).unwrap();
        select.apply(&mut doc);
        doc.set_flags(&[4], crate::SplatState::LOCKED, true);
        let field = Arc::new(SoftField::around_selection(&doc, 1.0).unwrap());
        let band = field.band(&doc);
        assert!(!band.contains(&0) && !band.contains(&4), "{band:?}");
        assert!(band.contains(&5) && !band.contains(&15), "{band:?}");

        let up = Mat4::from_translation(Vec3::Y);
        let command = transform_command_soft(&doc, up, "Move", Some(&field)).unwrap();
        assert_undoes(&mut doc, command);
        let y = |i: usize| doc.splats().positions[i][1];
        assert_eq!(y(0), 1.0);
        assert_eq!(y(4), 0.0, "locked");
        assert!(
            y(3) > y(5) && y(5) > y(7) && y(7) > 0.0,
            "{} {} {}",
            y(3),
            y(5),
            y(7)
        );
        assert_eq!(y(15), 0.0);
        // Splats on the slope tilt along it: their flat side's normal (the
        // axis with the smallest scale) leans away from the selection.
        let [w, x, yq, z] = doc.splats().rotations[5];
        let scales = doc.splats().scales[5];
        let thin = (0..3)
            .min_by(|&a, &b| scales[a].total_cmp(&scales[b]))
            .unwrap();
        let normal = glam::Quat::from_xyzw(x, yq, z, w) * [Vec3::X, Vec3::Y, Vec3::Z][thin];
        assert!(normal.x * normal.y > 0.05, "{normal}");
    }

    #[test]
    fn coarser_cells_for_big_selections() {
        let seeds = [Vec3::ZERO, Vec3::new(1000.0, 1000.0, 1000.0)];
        let field = SoftField::new(&seeds, 0.1, 0).unwrap();
        assert!(field.values.len() <= MAX_CELLS);
        let long = SoftField::new(&[Vec3::ZERO, Vec3::new(1000.0, 0.0, 0.0)], 0.1, 0).unwrap();
        assert!(long.dims.iter().all(|&n| n <= MAX_AXIS), "{:?}", long.dims);
        assert!(field.cell > 0.1 / CELLS_PER_RADIUS);
    }

    #[test]
    fn envelope_is_brute_force_minimum() {
        let inf = f32::INFINITY;
        let f = [inf, 4.0, inf, inf, 0.0, inf, 9.0, 1.0, inf];
        let d = envelope(&f);
        for (q, &dq) in d.iter().enumerate() {
            let brute = f
                .iter()
                .enumerate()
                .map(|(p, &fp)| (q as f32 - p as f32).powi(2) + fp)
                .fold(inf, f32::min);
            assert_eq!(dq, brute, "q = {q}");
        }
        assert!(envelope(&[inf; 3]).iter().all(|v| v.is_infinite()));
    }
}
