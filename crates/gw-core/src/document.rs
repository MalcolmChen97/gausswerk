use std::ops::Range;

use glam::{DMat3, DVec3, Mat3, Mat4, Quat, Vec3};
use rayon::prelude::*;

use crate::faces::FaceStates;
use crate::mesh::Id;
use crate::plugin_data::PluginData;
use crate::{Dirty, Layer, SplatCloud, SplatState};

/// Splats per task in the passes over all splats that run in parallel.
const PASS_CHUNK: usize = 1 << 16;

/// `0..n` in [`PASS_CHUNK`]-sized ranges, as a parallel iterator. It is
/// indexed, so `collect` keeps the ranges' order: summing what each range
/// gives in that order makes results that don't depend on how rayon split
/// the work (float sums come out the same every time).
pub(crate) fn par_ranges(n: usize) -> impl IndexedParallelIterator<Item = Range<usize>> {
    (0..n.div_ceil(PASS_CHUNK))
        .into_par_iter()
        .map(move |c| c * PASS_CHUNK..((c + 1) * PASS_CHUNK).min(n))
}

/// The shape of the selection: see [`Document::selection_stats`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionStats {
    pub count: usize,
    /// World-space bounding box of the selected splats' centers.
    pub min: Vec3,
    pub max: Vec3,
    pub mean: Vec3,
    /// Covariance of the centers: how they spread along each direction.
    pub covariance: Mat3,
}

impl SelectionStats {
    /// Whether `other` describes the same selection up to float rounding
    /// (such as after a transform and its undo, which applies the inverse).
    pub fn same_as(&self, other: &SelectionStats) -> bool {
        let extent = (self.max - self.min).length().max(1e-6);
        let eps = extent * 1e-4;
        self.count == other.count
            && self.min.abs_diff_eq(other.min, eps)
            && self.max.abs_diff_eq(other.max, eps)
            && self.mean.abs_diff_eq(other.mean, eps)
            && self.covariance.abs_diff_eq(other.covariance, eps * extent)
    }
}

/// Sums of points for [`SelectionStats`], made in one pass.
#[derive(Default)]
struct StatsSum {
    min: Vec3,
    max: Vec3,
    count: usize,
    // Sums for the mean and second moments, in f64 (millions of terms),
    // relative to the first point to avoid cancellation far from the origin.
    origin: Option<Vec3>,
    sum: DVec3,
    sum_sq: DMat3,
}

impl StatsSum {
    fn add(&mut self, p: Vec3) {
        let origin = *self.origin.get_or_insert(p);
        if self.count == 0 {
            (self.min, self.max) = (p, p);
        }
        self.min = self.min.min(p);
        self.max = self.max.max(p);
        let d = (p - origin).as_dvec3();
        self.count += 1;
        self.sum += d;
        self.sum_sq += outer(d, d);
    }

    /// Adds the points summed in `other` (made relative to its own origin).
    fn merge(mut self, other: StatsSum) -> StatsSum {
        let Some(theirs) = other.origin else {
            return self;
        };
        let Some(ours) = self.origin else {
            return other;
        };
        // Their points are `d + shift` from our origin.
        let shift = (theirs - ours).as_dvec3();
        let n = other.count as f64;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
        self.count += other.count;
        self.sum += other.sum + shift * n;
        self.sum_sq += other.sum_sq
            + outer(other.sum, shift)
            + outer(shift, other.sum)
            + outer(shift, shift) * n;
        self
    }

    fn finish(self) -> Option<SelectionStats> {
        let origin = self.origin?;
        let n = self.count as f64;
        let mean = self.sum / n;
        let covariance = self.sum_sq * (1.0 / n) - outer(mean, mean);
        Some(SelectionStats {
            count: self.count,
            min: self.min,
            max: self.max,
            mean: origin + mean.as_vec3(),
            covariance: covariance.as_mat3(),
        })
    }
}

/// The matrix `a bᵀ` (column `j` is `a * b[j]`).
fn outer(a: DVec3, b: DVec3) -> DMat3 {
    DMat3::from_cols(a * b.x, a * b.y, a * b.z)
}

/// Splat counts by state (see [`Document::state_counts`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StateCounts {
    /// As [`Document::selected_count`].
    pub selected: usize,
    /// Deleted, or in a deleted layer.
    pub deleted: usize,
    /// Hidden and not deleted.
    pub hidden: usize,
    /// Locked and not deleted.
    pub locked: usize,
}

impl std::ops::Add for StateCounts {
    type Output = StateCounts;

    fn add(self, o: StateCounts) -> StateCounts {
        StateCounts {
            selected: self.selected + o.selected,
            deleted: self.deleted + o.deleted,
            hidden: self.hidden + o.hidden,
            locked: self.locked + o.locked,
        }
    }
}

/// Everything that is edited and undone together: the splats, their editor
/// state and the layers they belong to.
///
/// All splats live in one cloud, so rendering needs a single depth sort (layers
/// overlap in space and must blend correctly). Each splat records its layer;
/// a layer only holds per-layer settings like its transform and visibility.
pub struct Document {
    /// Splat data, each splat in its layer's local space.
    pub splats: SplatCloud,
    /// One entry per splat in `splats`.
    pub state: Vec<SplatState>,
    /// Index into `layers` for each splat.
    pub layer_of: Vec<u16>,
    /// Layers in creation order. Removed layers stay in the list (flagged), so
    /// layer indices never change and removal is cheap to undo.
    pub layers: Vec<Layer>,
    /// The order layers are shown in, bottom to top, as indices into `layers`.
    /// Only for showing (and saving) them: splats point at layers by index,
    /// so `layers` itself never changes order. May be incomplete or stale;
    /// read it through [`Document::layers_in_order`].
    pub layer_order: Vec<usize>,
    /// Selected, hidden and locked triangles of the mesh layers (see
    /// [`crate::faces`]).
    pub faces: FaceStates,
    /// The layer that whole-layer operations (like transforming with nothing
    /// selected) act on.
    pub active_layer: usize,
    /// World units in one meter, once the user has said (measuring a known
    /// length, see [`crate::scene_setup::SetUnits`]); `None`: unknown.
    pub units_per_meter: Option<f32>,
    /// Plugins' own data about the scene, saved in projects: see
    /// [`crate::plugin_data`].
    pub plugin_data: PluginData,
    /// Set by commands; cleared by whoever mirrors the document (the renderer).
    pub dirty: Dirty,
    /// Incremented by [`crate::History`] on every change, so derived data (like
    /// the selection's center) can be cached until the document changes.
    pub revision: u64,
    /// Unique per document: with `revision`, identifies a state of the
    /// document even across files opened one after another.
    pub id: Id,
}

impl Document {
    /// A document with one layer holding `splats`.
    pub fn new(splats: SplatCloud, layer_name: impl Into<String>) -> Self {
        let n = splats.len();
        Self {
            splats,
            state: vec![SplatState::default(); n],
            layer_of: vec![0; n],
            layers: vec![Layer::new(layer_name)],
            layer_order: vec![0],
            faces: FaceStates::default(),
            active_layer: 0,
            units_per_meter: None,
            plugin_data: PluginData::new(),
            dirty: Dirty::all(),
            revision: 0,
            id: Id::new(),
        }
    }

    /// A document with no splats and `layer` (e.g. a mesh layer) as its only layer.
    pub fn with_layer(layer: Layer) -> Self {
        let mut doc = Self::new(SplatCloud::with_capacity(0, 0), "");
        doc.layers[0] = layer;
        doc
    }

    /// World-space bounding box of the visible meshes, in mesh layer `layer`
    /// or (with `None`) in all shown mesh layers.
    pub fn mesh_bounds(&self, layer: Option<usize>) -> Option<(Vec3, Vec3)> {
        self.layers
            .iter()
            .enumerate()
            .filter(|(i, l)| match layer {
                Some(only) => *i == only,
                None => l.is_shown(),
            })
            .filter_map(|(i, l)| l.mesh_scene()?.bounds(self.layer_matrix(i)))
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
    }

    pub fn layer(&self, splat: usize) -> &Layer {
        &self.layers[self.layer_of[splat] as usize]
    }

    /// Local-to-world transform of layer `layer`.
    pub fn layer_matrix(&self, layer: usize) -> Mat4 {
        self.layers[layer].transform.matrix()
    }

    /// Whether splat `i` is left by its layer's crop (or the layer has none).
    pub fn is_kept(&self, i: usize) -> bool {
        self.layer(i).keeps(Vec3::from(self.splats.positions[i]))
    }

    /// Whether splat `i` is drawn: not deleted or hidden, in a visible layer
    /// and not cropped away. What is exported, meshed and walked on.
    pub fn is_drawn(&self, i: usize) -> bool {
        let state = self.state[i];
        !state.is_deleted()
            && state.0 & SplatState::HIDDEN == 0
            && self.layer(i).is_shown()
            && self.is_kept(i)
    }

    /// Whether selection tools may change splat `i`'s selection: not hidden,
    /// locked or deleted, in a visible layer and not cropped away.
    pub fn is_selectable(&self, i: usize) -> bool {
        self.state[i].is_selectable() && self.layer(i).is_shown() && self.is_kept(i)
    }

    /// Whether splat `i` is selected (and still selectable: splats in hidden
    /// layers don't count).
    pub fn is_selected(&self, i: usize) -> bool {
        self.state[i].is_selected() && self.is_selectable(i)
    }

    pub fn selected_count(&self) -> usize {
        self.count_where(|i| self.is_selected(i))
    }

    /// Indices of the selected splats.
    pub fn selected_indices(&self) -> Vec<u32> {
        self.indices_where(|i| self.is_selected(i))
    }

    /// Number of splats that are not deleted and in a layer that exists.
    pub fn live_count(&self) -> usize {
        self.count_where(|i| !self.state[i].is_deleted() && !self.layer(i).removed)
    }

    /// Splat counts by state, in one pass.
    pub fn state_counts(&self) -> StateCounts {
        par_ranges(self.state.len())
            .map(|range| {
                let mut counts = StateCounts::default();
                for i in range {
                    let s = self.state[i];
                    if s.is_deleted() || self.layer(i).removed {
                        counts.deleted += 1;
                        continue;
                    }
                    counts.hidden += usize::from(s.0 & SplatState::HIDDEN != 0);
                    counts.locked += usize::from(s.0 & SplatState::LOCKED != 0);
                    counts.selected += usize::from(s.is_selected() && self.is_selectable(i));
                }
                counts
            })
            .reduce(StateCounts::default, |a, b| a + b)
    }

    /// Number of splats in each layer (deleted ones excluded).
    pub fn layer_counts(&self) -> Vec<usize> {
        let layers = self.layers.len();
        par_ranges(self.state.len())
            .map(|range| {
                let mut counts = vec![0; layers];
                for i in range {
                    if !self.state[i].is_deleted() {
                        counts[self.layer_of[i] as usize] += 1;
                    }
                }
                counts
            })
            .reduce(
                || vec![0; layers],
                |mut a, b| {
                    a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
                    a
                },
            )
    }

    /// Indices of the splats in `layer` (deleted ones excluded).
    pub fn layer_indices(&self, layer: usize) -> Vec<u32> {
        self.indices_where(|i| self.layer_of[i] as usize == layer && !self.state[i].is_deleted())
    }

    /// How many splats pass `keep`, tested in parallel.
    pub fn count_where(&self, keep: impl Fn(usize) -> bool + Sync) -> usize {
        par_ranges(self.state.len())
            .map(|range| range.filter(|&i| keep(i)).count())
            .sum()
    }

    /// Indices of the splats that pass `keep` in increasing order, tested in
    /// parallel.
    pub fn indices_where(&self, keep: impl Fn(usize) -> bool + Sync) -> Vec<u32> {
        let parts: Vec<Vec<u32>> = par_ranges(self.state.len())
            .map(|range| range.filter(|&i| keep(i)).map(|i| i as u32).collect())
            .collect();
        parts.concat()
    }

    /// Center of the selected splats' bounding box in world space, or `None`
    /// if nothing is selected.
    pub fn selection_center(&self) -> Option<Vec3> {
        self.selection_bounds().map(|(min, max)| (min + max) * 0.5)
    }

    /// World-space bounding box (min, max) of the selected splats' centers,
    /// or `None` if nothing is selected.
    pub fn selection_bounds(&self) -> Option<(Vec3, Vec3)> {
        self.selection_bounds_in(Quat::IDENTITY)
    }

    /// Bounding box of the selected splats' centers in a frame turned by
    /// `rotation` (so in the coordinates `rotation⁻¹ · world`).
    pub fn selection_bounds_in(&self, rotation: Quat) -> Option<(Vec3, Vec3)> {
        let to_frame = Mat4::from_quat(rotation.inverse());
        let matrices: Vec<Mat4> = (0..self.layers.len())
            .map(|l| to_frame * self.layer_matrix(l))
            .collect();
        let none = || (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let (min, max) = par_ranges(self.state.len())
            .map(|range| {
                let (mut min, mut max) = none();
                for i in range.filter(|&i| self.is_selected(i)) {
                    let m = &matrices[self.layer_of[i] as usize];
                    let p = m.transform_point3(self.splats.positions[i].into());
                    min = min.min(p);
                    max = max.max(p);
                }
                (min, max)
            })
            .reduce(none, |(a, b), (c, d)| (a.min(c), b.max(d)));
        (min.x <= max.x).then_some((min, max))
    }

    /// Bounds, mean and covariance of the selected splats' centers in world
    /// space, in one pass; `None` if nothing is selected.
    pub fn selection_stats(&self) -> Option<SelectionStats> {
        self.selected_splats_sum().finish()
    }

    /// Like [`Document::selection_stats`], of what transforms move: the
    /// selected splats' centers and the selected faces' corners (`count`
    /// counts both). Also returns how many of them are splats.
    pub fn target_stats(&self) -> Option<(SelectionStats, usize)> {
        let mut stats = self.selected_splats_sum();
        let splats = stats.count;
        for (placed, bits) in self.selected_faces() {
            let p = placed.primitive;
            let mut used = vec![false; p.positions.len()];
            for (t, tri) in p.indices.as_chunks::<3>().0.iter().enumerate() {
                if bits.contains(t) {
                    tri.iter().for_each(|&i| used[i as usize] = true);
                }
            }
            for (v, _) in p.positions.iter().zip(&used).filter(|(_, u)| **u) {
                stats.add(placed.matrix.transform_point3((*v).into()));
            }
        }
        Some((stats.finish()?, splats))
    }

    fn selected_splats_sum(&self) -> StatsSum {
        let matrices: Vec<Mat4> = (0..self.layers.len())
            .map(|l| self.layer_matrix(l))
            .collect();
        let parts: Vec<StatsSum> = par_ranges(self.state.len())
            .map(|range| {
                let mut stats = StatsSum::default();
                for i in range.filter(|&i| self.is_selected(i)) {
                    let m = &matrices[self.layer_of[i] as usize];
                    stats.add(m.transform_point3(self.splats.positions[i].into()));
                }
                stats
            })
            .collect();
        // Merged in order, so the sums don't depend on how rayon split them.
        parts.into_iter().fold(StatsSum::default(), StatsSum::merge)
    }

    /// A layer to make active instead of `layer` (e.g. when it is removed):
    /// the nearest one shown that still exists, preferring the one below.
    pub fn fallback_layer(&self, layer: usize) -> usize {
        let order = self.layers_in_order();
        let at = order.iter().position(|&l| l == layer).unwrap_or(0);
        order
            .iter()
            .enumerate()
            .filter(|&(_, &l)| l != layer && !self.layers[l].removed)
            // Ties (one above, one below) go to the one below.
            .min_by_key(|&(p, _)| (p.abs_diff(at), p > at))
            .map_or(layer, |(_, &l)| l)
    }

    /// Layer indices in the order the layers are shown, bottom to top
    /// (removed ones included): [`Document::layer_order`], then any layers
    /// it doesn't list, so code that pushes layers needn't keep it up to date.
    pub fn layers_in_order(&self) -> Vec<usize> {
        let mut listed = vec![false; self.layers.len()];
        let mut order: Vec<usize> = self
            .layer_order
            .iter()
            .copied()
            .filter(|&l| l < listed.len() && !std::mem::replace(&mut listed[l], true))
            .collect();
        order.extend((0..self.layers.len()).filter(|&l| !listed[l]));
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Selection stats summed in parallel chunks, each relative to its own
    /// first point, match ones worked out directly.
    #[test]
    fn selection_stats_merge_chunks_exactly() {
        let n = PASS_CHUNK * 3 + 123;
        let mut splats = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            let t = i as f32 * 1e-3;
            splats
                .positions
                .push([1000.0 + t.sin() * 5.0, t * 0.5, -t.cos()]);
            splats.scales.push([0.0; 3]);
            splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
            splats.opacities.push(0.0);
            splats.sh_dc.push([0.0; 3]);
        }
        let mut doc = Document::new(splats, "t");
        // Every third splat, so each chunk has some.
        for i in (0..n).step_by(3) {
            doc.state[i].0 |= SplatState::SELECTED;
        }
        let stats = doc.selection_stats().unwrap();

        let points: Vec<DVec3> = (0..n)
            .step_by(3)
            .map(|i| Vec3::from(doc.splats.positions[i]).as_dvec3())
            .collect();
        let count = points.len() as f64;
        let mean = points.iter().sum::<DVec3>() / count;
        let covariance = points
            .iter()
            .map(|p| outer(*p - mean, *p - mean))
            .fold(DMat3::ZERO, |a, b| a + b)
            * (1.0 / count);
        assert_eq!(stats.count, points.len());
        assert!(
            stats.mean.as_dvec3().abs_diff_eq(mean, 1e-3),
            "{}",
            stats.mean
        );
        assert!(
            stats.covariance.as_dmat3().abs_diff_eq(covariance, 1e-3),
            "{} vs {covariance}",
            stats.covariance
        );
        assert_eq!(doc.selection_bounds(), Some((stats.min, stats.max)));
        assert_eq!(doc.selected_count(), points.len());
        assert_eq!(doc.selected_indices().len(), points.len());
        assert_eq!(doc.state_counts().selected, points.len());
        assert_eq!(doc.layer_counts(), vec![n]);
    }
}
