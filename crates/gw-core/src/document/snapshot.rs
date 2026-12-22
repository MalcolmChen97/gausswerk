//! Reading a document: what a [`Snapshot`] (and so a
//! [`Document`](super::Document)) says of its splats, layers and selection.

use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use rayon::prelude::*;

use super::stats::StatsSum;
use super::{SelectionStats, Snapshot, StateCounts, par_ranges};
use crate::camera_path::CameraPath;
use crate::environment::HdrImage;
use crate::faces::FaceStates;
use crate::lighting::LightingSettings;
use crate::measure::Measurement;
use crate::mesh::Id;
use crate::plugin_data::PluginData;
use crate::saved_view::SavedView;
use crate::{Layer, SplatCloud, SplatState, UpAxis};

impl Snapshot {
    // ---- Reading ----

    /// Splat data, each splat in its layer's local space.
    pub fn splats(&self) -> &SplatCloud {
        &self.splats
    }

    /// Number of splats (deleted ones included).
    pub fn len(&self) -> usize {
        self.splats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.splats.is_empty()
    }

    /// Each splat's state flags, one per splat.
    pub fn states(&self) -> &[SplatState] {
        &self.states
    }

    /// Each splat's layer, an index into [`Snapshot::layers`].
    pub fn layer_of(&self) -> &[u16] {
        &self.layer_of
    }

    /// Layers in creation order. Removed layers stay in the list (flagged),
    /// so layer indices never change and removal is cheap to undo.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// The order layers are shown in, bottom to top: every layer index once
    /// (removed layers included).
    pub fn layer_order(&self) -> &[usize] {
        &self.layer_order
    }

    /// Selected, hidden and locked triangles of the mesh layers (see
    /// [`crate::faces`]).
    pub fn faces(&self) -> &FaceStates {
        &self.faces
    }

    /// The layer that whole-layer operations (like transforming with nothing
    /// selected) act on.
    pub fn active_layer(&self) -> usize {
        self.active_layer
    }

    /// World units in one meter, once the user has said (measuring a known
    /// length, see [`crate::scene_setup::SetUnits`]); `None`: unknown.
    pub fn units_per_meter(&self) -> Option<f32> {
        self.units_per_meter
    }

    /// The world axis that points up in the scene: what the camera stands
    /// upright by, and heights and "level" are measured along.
    pub fn up_axis(&self) -> UpAxis {
        self.up_axis
    }

    /// Plugins' own data about the scene, saved in projects: see
    /// [`crate::plugin_data`].
    pub fn plugin_data(&self) -> &PluginData {
        &self.plugin_data
    }

    /// The kept measurements, in the order they were kept: see
    /// [`crate::measure`].
    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }

    /// The saved views, in the order the user keeps them: see
    /// [`crate::saved_view`].
    pub fn views(&self) -> &[SavedView] {
        &self.views
    }

    /// The camera paths, in the order the user keeps them: see
    /// [`crate::camera_path`].
    pub fn paths(&self) -> &[CameraPath] {
        &self.paths
    }

    /// The scene's lighting and background: see [`crate::lighting`].
    pub fn lighting(&self) -> &LightingSettings {
        &self.lighting
    }

    /// The environment map the scene is lit with (`None`: the default sky,
    /// [`crate::environment::default_sky`]).
    pub fn environment(&self) -> Option<&Arc<HdrImage>> {
        self.environment.as_ref()
    }

    /// Incremented by every change, so derived data (like the selection's
    /// center) can be cached until the document changes. Only compare it
    /// for equality: one command may bump it more than once.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Like [`Snapshot::revision`], but incremented only by changes to the
    /// splats themselves (positions, shapes, colors), their number, or the
    /// layers they're in: not by changes to their states (selecting, hiding,
    /// deleting) or to the layers' settings. Data derived from the splats
    /// alone can be kept until it changes; compare it with [`Snapshot::id`]
    /// too, as it starts at 0 in every document.
    pub fn splats_revision(&self) -> u64 {
        self.splats_revision
    }

    /// Unique per document: with [`Snapshot::revision`], identifies a state
    /// of the document even across files opened one after another.
    pub fn id(&self) -> Id {
        self.id
    }

    // ---- Queries ----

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
        let state = self.states[i];
        !state.is_deleted() && !state.is_hidden() && self.layer(i).is_shown() && self.is_kept(i)
    }

    /// Whether selection tools may change splat `i`'s selection: not hidden,
    /// locked or deleted, in a visible layer and not cropped away.
    pub fn is_selectable(&self, i: usize) -> bool {
        self.states[i].is_selectable() && self.layer(i).is_shown() && self.is_kept(i)
    }

    /// Whether splat `i` is selected (and still selectable: splats in hidden
    /// layers don't count).
    pub fn is_selected(&self, i: usize) -> bool {
        self.states[i].is_selected() && self.is_selectable(i)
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
        self.count_where(|i| !self.states[i].is_deleted() && !self.layer(i).removed)
    }

    /// Splat counts by state, in one pass.
    pub fn state_counts(&self) -> StateCounts {
        par_ranges(self.states.len())
            .map(|range| {
                let mut counts = StateCounts::default();
                for i in range {
                    let s = self.states[i];
                    if s.is_deleted() || self.layer(i).removed {
                        counts.deleted += 1;
                        continue;
                    }
                    counts.hidden += usize::from(s.is_hidden());
                    counts.locked += usize::from(s.is_locked());
                    counts.selected += usize::from(s.is_selected() && self.is_selectable(i));
                }
                counts
            })
            .reduce(StateCounts::default, |a, b| a + b)
    }

    /// Number of splats in each layer (deleted ones excluded).
    pub fn layer_counts(&self) -> Vec<usize> {
        let layers = self.layers.len();
        par_ranges(self.states.len())
            .map(|range| {
                let mut counts = vec![0; layers];
                for i in range {
                    if !self.states[i].is_deleted() {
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
        self.indices_where(|i| self.layer_of[i] as usize == layer && !self.states[i].is_deleted())
    }

    /// How many splats pass `keep`, tested in parallel.
    pub fn count_where(&self, keep: impl Fn(usize) -> bool + Sync) -> usize {
        par_ranges(self.states.len())
            .map(|range| range.filter(|&i| keep(i)).count())
            .sum()
    }

    /// Indices of the splats that pass `keep` in increasing order, tested in
    /// parallel.
    pub fn indices_where(&self, keep: impl Fn(usize) -> bool + Sync) -> Vec<u32> {
        let parts: Vec<Vec<u32>> = par_ranges(self.states.len())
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
        let (min, max) = par_ranges(self.states.len())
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

    /// Like [`Snapshot::selection_stats`], of what transforms move: the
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
        let parts: Vec<StatsSum> = par_ranges(self.states.len())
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
        let order = &self.layer_order;
        let at = order.iter().position(|&l| l == layer).unwrap_or(0);
        order
            .iter()
            .enumerate()
            .filter(|&(_, &l)| l != layer && !self.layers[l].removed)
            // Ties (one above, one below) go to the one below.
            .min_by_key(|&(p, _)| (p.abs_diff(at), p > at))
            .map_or(layer, |(_, &l)| l)
    }
}
