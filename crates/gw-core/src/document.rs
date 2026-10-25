use glam::{DMat3, DVec3, Mat3, Mat4, Quat, Vec3};

use crate::faces::FaceStates;
use crate::mesh::Id;
use crate::plugin_data::PluginData;
use crate::{Dirty, Layer, SplatCloud, SplatState};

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
        self.sum_sq += DMat3::from_cols(d * d.x, d * d.y, d * d.z);
    }

    fn finish(self) -> Option<SelectionStats> {
        let origin = self.origin?;
        let n = self.count as f64;
        let mean = self.sum / n;
        let covariance =
            self.sum_sq * (1.0 / n) - DMat3::from_cols(mean * mean.x, mean * mean.y, mean * mean.z);
        Some(SelectionStats {
            count: self.count,
            min: self.min,
            max: self.max,
            mean: origin + mean.as_vec3(),
            covariance: covariance.as_mat3(),
        })
    }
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
        (0..self.state.len())
            .filter(|&i| self.is_selected(i))
            .count()
    }

    /// Indices of the selected splats.
    pub fn selected_indices(&self) -> Vec<u32> {
        (0..self.state.len() as u32)
            .filter(|&i| self.is_selected(i as usize))
            .collect()
    }

    /// Number of splats that are not deleted and in a layer that exists.
    pub fn live_count(&self) -> usize {
        (0..self.state.len())
            .filter(|&i| !self.state[i].is_deleted() && !self.layer(i).removed)
            .count()
    }

    /// Splat counts by state, in one pass.
    pub fn state_counts(&self) -> StateCounts {
        let mut counts = StateCounts::default();
        for (i, s) in self.state.iter().enumerate() {
            let layer = self.layer(i);
            if s.is_deleted() || layer.removed {
                counts.deleted += 1;
                continue;
            }
            counts.hidden += usize::from(s.0 & SplatState::HIDDEN != 0);
            counts.locked += usize::from(s.0 & SplatState::LOCKED != 0);
            counts.selected += usize::from(s.is_selected() && self.is_selectable(i));
        }
        counts
    }

    /// Indices of the splats in `layer` (deleted ones excluded).
    pub fn layer_indices(&self, layer: usize) -> Vec<u32> {
        (0..self.state.len() as u32)
            .filter(|&i| {
                self.layer_of[i as usize] as usize == layer && !self.state[i as usize].is_deleted()
            })
            .collect()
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
        let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for i in 0..self.state.len() {
            if self.is_selected(i) {
                let m = &matrices[self.layer_of[i] as usize];
                let p = m.transform_point3(self.splats.positions[i].into());
                min = min.min(p);
                max = max.max(p);
            }
        }
        (min.x <= max.x).then_some((min, max))
    }

    /// Bounds, mean and covariance of the selected splats' centers in world
    /// space, in one pass; `None` if nothing is selected.
    pub fn selection_stats(&self) -> Option<SelectionStats> {
        let mut stats = StatsSum::default();
        self.add_selected_splats(&mut stats);
        stats.finish()
    }

    /// Like [`Document::selection_stats`], of what transforms move: the
    /// selected splats' centers and the selected faces' corners (`count`
    /// counts both). Also returns how many of them are splats.
    pub fn target_stats(&self) -> Option<(SelectionStats, usize)> {
        let mut stats = StatsSum::default();
        self.add_selected_splats(&mut stats);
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

    fn add_selected_splats(&self, stats: &mut StatsSum) {
        let matrices: Vec<Mat4> = (0..self.layers.len())
            .map(|l| self.layer_matrix(l))
            .collect();
        for i in 0..self.state.len() {
            if self.is_selected(i) {
                let m = &matrices[self.layer_of[i] as usize];
                stats.add(m.transform_point3(self.splats.positions[i].into()));
            }
        }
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
