//! [`Document`]: everything edited and undone together (the splats, their
//! states, the layers, and the scene's views, measurements and lighting),
//! and the [`Snapshot`]s other threads read it through.

use std::ops::{Deref, Range};
use std::sync::Arc;

use glam::{DMat3, DVec3, Mat3, Mat4, Quat, Vec3};
use rayon::prelude::*;

use crate::camera_path::CameraPath;
use crate::cloud::SplatsMut;
use crate::environment::HdrImage;
use crate::faces::FaceStates;
use crate::lighting::LightingSettings;
use crate::measure::Measurement;
use crate::mesh::Id;
use crate::plugin_data::PluginData;
use crate::saved_view::SavedView;
use crate::{Dirty, DirtyChunks, Layer, SplatCloud, SplatState, StateFlags, UpAxis};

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

/// The shape of the selection: see [`Snapshot::selection_stats`].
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

/// Splat counts by state (see [`Snapshot::state_counts`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StateCounts {
    /// As [`Snapshot::selected_count`].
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
///
/// The fields are private so the document can keep its own invariants:
/// `splats`, `states` and `layer_of` always have the same length,
/// `layer_order` always lists every layer once, and every change is marked
/// for the renderer ([`Document::take_dirty`]) and bumps the revision.
/// Reading is through [`Snapshot`]'s methods ([`Snapshot::splats`],
/// [`Snapshot::states`], ...), which a document has too (it derefs to its
/// current snapshot); changing goes through the methods under "Editing",
/// which commands call.
pub struct Document {
    /// Everything there is to read, shared with the snapshots taken of it.
    contents: Snapshot,
    /// Marked by the editing methods; taken by whoever mirrors the document.
    dirty: Dirty,
}

/// A document as it was at one revision, read-only, which other threads can
/// keep while the document changes on: [`Document::snapshot`].
///
/// Taking one copies nothing. The document keeps its data behind [`Arc`]s
/// (reference-counted pointers that threads can share), and a snapshot is
/// another reference to each. An edit changes the document's data in place
/// while no snapshot shares it, and otherwise copies the part it changes
/// first ([`Arc::make_mut`]), leaving the snapshot's as it was: changing a
/// splat copies the whole [`SplatCloud`] (up to about 250 bytes a splat),
/// changing states only those (one byte a splat). So keep snapshots for as
/// long as the work on them takes, not longer.
///
/// A [`Document`] derefs to its current snapshot, so it has all of these
/// methods too, and code that only reads can take a `&Snapshot` and be
/// handed either (`&doc` coerces to it).
#[derive(Clone)]
pub struct Snapshot {
    /// Splat data, each splat in its layer's local space.
    splats: Arc<SplatCloud>,
    /// One entry per splat in `splats`.
    states: Arc<Vec<SplatState>>,
    /// Index into `layers` for each splat.
    layer_of: Arc<Vec<u16>>,
    /// Layers in creation order. Removed layers stay in the list (flagged), so
    /// layer indices never change and removal is cheap to undo.
    layers: Arc<Vec<Layer>>,
    /// The order layers are shown in, bottom to top: every index into
    /// `layers` once. Only for showing (and saving) them: splats point at
    /// layers by index, so `layers` itself never changes order.
    layer_order: Arc<Vec<usize>>,
    faces: Arc<FaceStates>,
    active_layer: usize,
    units_per_meter: Option<f32>,
    up_axis: UpAxis,
    plugin_data: Arc<PluginData>,
    measurements: Arc<Vec<Measurement>>,
    views: Arc<Vec<SavedView>>,
    paths: Arc<Vec<CameraPath>>,
    lighting: Arc<LightingSettings>,
    environment: Option<Arc<HdrImage>>,
    revision: u64,
    /// Bumped with `revision` by the changes to `splats` and `layer_of`.
    splats_revision: u64,
    id: Id,
}

/// So `doc.splats()` and the other reading methods work on a document, and
/// `&Document` coerces to `&Snapshot`: a document reads as its current
/// snapshot.
impl Deref for Document {
    type Target = Snapshot;

    fn deref(&self) -> &Snapshot {
        &self.contents
    }
}

/// Which splats an edit changes: see [`Document::edit_splats`] and
/// [`Document::edit_states`], which mark them for the renderer.
///
/// Converts from a slice of indices (`&indices`), a range or a
/// [`DirtyChunks`], so callers rarely name it.
#[derive(Debug, Clone)]
pub enum Touch<'a> {
    Indices(&'a [u32]),
    Range(Range<usize>),
    /// Whole chunks of splats (for edits that work by chunk, like a
    /// selection flipped by bitmask).
    Chunks(DirtyChunks),
    All,
}

impl Touch<'_> {
    fn mark(&self, chunks: &mut DirtyChunks) {
        match self {
            Touch::Indices(indices) => chunks.mark_indices(indices),
            Touch::Range(range) => chunks.mark_range(range.clone()),
            Touch::Chunks(other) => chunks.mark_chunks(other),
            Touch::All => chunks.mark_all(),
        }
    }
}

impl<'a> From<&'a [u32]> for Touch<'a> {
    fn from(indices: &'a [u32]) -> Self {
        Touch::Indices(indices)
    }
}

impl<'a> From<&'a Vec<u32>> for Touch<'a> {
    fn from(indices: &'a Vec<u32>) -> Self {
        Touch::Indices(indices)
    }
}

/// So a few literal indices work too: `doc.edit_states(&[3])`.
impl<'a, const N: usize> From<&'a [u32; N]> for Touch<'a> {
    fn from(indices: &'a [u32; N]) -> Self {
        Touch::Indices(indices)
    }
}

impl From<Range<usize>> for Touch<'_> {
    fn from(range: Range<usize>) -> Self {
        Touch::Range(range)
    }
}

impl From<DirtyChunks> for Touch<'_> {
    fn from(chunks: DirtyChunks) -> Self {
        Touch::Chunks(chunks)
    }
}

/// The splats of a document opened for changing ([`Document::edit_splats`]),
/// with what code changing them usually needs to read alongside.
///
/// It exists for the borrow checker: Rust lets code borrow two *fields* of
/// a struct separately (one mutably, one not), but a method borrows the
/// whole struct. So after `doc.edit_splats(..)`, `doc.layer(i)` wouldn't
/// compile while the edit is in use; `edit.layer(i)` does, because the
/// edit holds its own shared borrows of the layers.
pub struct SplatsEdit<'a> {
    pub splats: SplatsMut<'a>,
    pub states: &'a [SplatState],
    pub layer_of: &'a [u16],
    pub layers: &'a [Layer],
}

impl SplatsEdit<'_> {
    /// Splat `splat`'s layer.
    pub fn layer(&self, splat: usize) -> &Layer {
        &self.layers[self.layer_of[splat] as usize]
    }
}

/// What [`Document::undo_add_layer`] needs to take back a layer
/// [`Document::add_layer`] added. Its fields are private, so only
/// `add_layer` makes one: a command keeps it while applied and hands it back.
#[derive(Debug, Clone)]
pub struct AddedLayer {
    index: usize,
    /// Where the layer's splats start: they are the tail of the document.
    start: usize,
    old_sh_rest_count: usize,
    old_had_filter: bool,
    /// The added splats' own SH count and whether they had a filter: the
    /// document may give them more of both (zeros), dropped on undo.
    data_sh_rest_count: usize,
    data_had_filter: bool,
}

impl AddedLayer {
    /// The new layer's index.
    pub fn index(&self) -> usize {
        self.index
    }
}

/// Everything a [`Document`] is made of, for building one from saved parts
/// ([`Document::from_parts`]).
pub struct DocumentParts {
    pub splats: SplatCloud,
    /// One per splat; empty for all default.
    pub states: Vec<SplatState>,
    /// One per splat; empty for all in layer 0.
    pub layer_of: Vec<u16>,
    pub layers: Vec<Layer>,
    /// The order layers are shown in; layers it leaves out come last, and
    /// indices it repeats or doesn't have are dropped.
    pub layer_order: Vec<usize>,
    pub faces: FaceStates,
    /// Clamped to the layers there are.
    pub active_layer: usize,
    pub units_per_meter: Option<f32>,
    pub up_axis: UpAxis,
    pub plugin_data: PluginData,
    /// Those that aren't [`Measurement::is_valid`] are dropped.
    pub measurements: Vec<Measurement>,
    /// Those that aren't [`SavedView::is_valid`] are dropped.
    pub views: Vec<SavedView>,
    /// Those that aren't [`CameraPath::is_valid`] are dropped.
    pub paths: Vec<CameraPath>,
}

/// Why [`Document::from_parts`] refused its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidDocument(pub String);

impl std::fmt::Display for InvalidDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidDocument {}

impl Document {
    /// A document with one layer holding `splats`.
    pub fn new(splats: SplatCloud, layer_name: impl Into<String>) -> Self {
        let n = splats.len();
        Self::from_contents(Snapshot {
            splats: Arc::new(splats),
            states: Arc::new(vec![SplatState::default(); n]),
            layer_of: Arc::new(vec![0; n]),
            layers: Arc::new(vec![Layer::new(layer_name)]),
            layer_order: Arc::new(vec![0]),
            faces: Arc::default(),
            active_layer: 0,
            units_per_meter: None,
            up_axis: UpAxis::default(),
            plugin_data: Arc::new(PluginData::new()),
            measurements: Arc::default(),
            views: Arc::default(),
            paths: Arc::default(),
            lighting: Arc::default(),
            environment: None,
            revision: 0,
            splats_revision: 0,
            id: Id::new(),
        })
    }

    /// A new document holding `contents`, all marked for the renderer.
    fn from_contents(contents: Snapshot) -> Self {
        Self {
            contents,
            dirty: Dirty::all(),
        }
    }

    /// A document with no splats and `layer` (e.g. a mesh layer) as its only layer.
    pub fn with_layer(layer: Layer) -> Self {
        let mut doc = Self::new(SplatCloud::with_capacity(0, 0), "");
        doc.contents.layers = Arc::new(vec![layer]);
        doc
    }

    /// A document from saved parts, checked: every splat has a state and a
    /// layer, and that layer exists and holds splats (isn't a mesh layer).
    pub fn from_parts(parts: DocumentParts) -> Result<Self, InvalidDocument> {
        let DocumentParts {
            splats,
            mut states,
            mut layer_of,
            layers,
            layer_order,
            faces,
            active_layer,
            units_per_meter,
            up_axis,
            plugin_data,
            mut measurements,
            mut views,
            mut paths,
        } = parts;
        let n = splats.len();
        if layers.is_empty() {
            return Err(InvalidDocument("no layers".into()));
        }
        if states.is_empty() {
            states = vec![SplatState::default(); n];
        }
        if layer_of.is_empty() {
            layer_of = vec![0; n];
        }
        if states.len() != n || layer_of.len() != n {
            return Err(InvalidDocument(format!(
                "{n} splats, but {} states and {} layer ids",
                states.len(),
                layer_of.len()
            )));
        }
        if let Some(&bad) = layer_of
            .iter()
            .find(|&&l| layers.get(l as usize).is_none_or(Layer::is_mesh))
        {
            return Err(InvalidDocument(format!(
                "splats in layer {bad}, which isn't a splat layer"
            )));
        }
        Ok(Self::from_contents(Snapshot {
            layer_order: Arc::new(complete_order(&layer_order, layers.len())),
            active_layer: active_layer.min(layers.len() - 1),
            splats: Arc::new(splats),
            states: Arc::new(states),
            layer_of: Arc::new(layer_of),
            layers: Arc::new(layers),
            faces: Arc::new(faces),
            units_per_meter,
            up_axis,
            plugin_data: Arc::new(plugin_data),
            measurements: Arc::new({
                measurements.retain(Measurement::is_valid);
                measurements
            }),
            views: Arc::new({
                views.retain(SavedView::is_valid);
                views
            }),
            paths: Arc::new({
                paths.retain(CameraPath::is_valid);
                paths
            }),
            lighting: Arc::default(),
            environment: None,
            revision: 0,
            splats_revision: 0,
            id: Id::new(),
        }))
    }

    /// The document as it is now, to read on another thread while it
    /// changes on here: see [`Snapshot`]. Copies nothing.
    pub fn snapshot(&self) -> Snapshot {
        self.contents.clone()
    }

    // ---- Editing ----
    //
    // Commands change the document through these, so the arrays stay the
    // same length and every change is marked for the renderer. Each one
    // bumps the revision. What they change, they get through
    // `Arc::make_mut`, which copies it first if a snapshot shares it.

    /// Opens the splats for changing in place, marking those `touch` names
    /// as changed. Write only those: [`crate::assert_edit_undoes`] checks it in
    /// tests.
    pub fn edit_splats<'t>(&mut self, touch: impl Into<Touch<'t>>) -> SplatsEdit<'_> {
        touch.into().mark(&mut self.dirty.splats);
        // Borrowing `c`'s fields one by one, not `self` as a whole, lets the
        // splats be borrowed mutably next to the others (see `SplatsEdit`).
        let c = &mut self.contents;
        c.revision += 1;
        c.splats_revision += 1;
        SplatsEdit {
            splats: Arc::make_mut(&mut c.splats).slices_mut(),
            states: &c.states,
            layer_of: &c.layer_of,
            layers: &c.layers,
        }
    }

    /// Opens the state flags for changing in place, marking those `touch`
    /// names as changed. Write only those.
    pub fn edit_states<'t>(&mut self, touch: impl Into<Touch<'t>>) -> &mut [SplatState] {
        touch.into().mark(&mut self.dirty.state);
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.states).as_mut_slice()
    }

    /// Sets (`on`) or clears `flag` on the splats at `indices`.
    pub fn set_flags(&mut self, indices: &[u32], flag: StateFlags, on: bool) {
        let states = self.edit_states(indices);
        for &i in indices {
            states[i as usize].set(flag, on);
        }
    }

    /// Puts the splats at `indices` in layer `layer`.
    pub fn move_to_layer(&mut self, indices: &[u32], layer: usize) {
        assert!(layer < self.layers.len(), "no layer {layer}");
        // Layer ids go to the GPU with the state flags.
        self.dirty.state.mark_indices(indices);
        self.contents.revision += 1;
        self.contents.splats_revision += 1;
        let layer_of = Arc::make_mut(&mut self.contents.layer_of);
        for &i in indices {
            layer_of[i as usize] = layer as u16;
        }
    }

    /// The splats' indices in Morton order of their positions in the scene
    /// (their layers' transforms applied), for [`Document::permute_splats`].
    pub fn morton_order(&self) -> Vec<u32> {
        let c = &self.contents;
        let matrices: Vec<Mat4> = (0..c.layers.len()).map(|l| self.layer_matrix(l)).collect();
        crate::morton::order(c.splats.len(), |i| {
            let m = &matrices[usize::from(c.layer_of[i])];
            m.transform_point3(Vec3::from(c.splats.positions[i]))
        })
    }

    /// Puts the splats (with their states and layers) in `order`, every
    /// index once: splat `t` becomes the old splat `order[t]`.
    ///
    /// Not an edit: every splat index held elsewhere (undo history, a
    /// selection in progress, a job's work) points at another splat after
    /// it. For a document just read, before anything refers to its splats,
    /// such as putting them in [`Document::morton_order`] so they draw
    /// faster; a file opened later may hold them in yet another order.
    pub fn permute_splats(&mut self, order: &[u32]) {
        if crate::morton::is_identity(order) {
            return;
        }
        let c = &mut self.contents;
        Arc::make_mut(&mut c.splats).permute(order);
        crate::morton::gather(Arc::make_mut(&mut c.states), order);
        crate::morton::gather(Arc::make_mut(&mut c.layer_of), order);
        self.dirty.splats.mark_all();
        self.dirty.state.mark_all();
        c.revision += 1;
        c.splats_revision += 1;
    }

    /// Changes the number of higher-order SH coefficients every splat has
    /// (extra ones dropped, missing ones zero).
    pub fn set_sh_rest_count(&mut self, count: usize) {
        if count != self.splats.sh_rest_count {
            Arc::make_mut(&mut self.contents.splats).set_sh_rest_count(count);
            self.dirty.splats.mark_all();
            self.contents.revision += 1;
            self.contents.splats_revision += 1;
        }
    }

    /// Adds `splats` as a new layer `layer`, shown at position `at` of
    /// [`Snapshot::layer_order`] (clamped), each splat with state `state`.
    /// The document's SH layout grows if `splats` has more coefficients.
    /// Hand what it returns to [`Document::undo_add_layer`] to take it back.
    ///
    /// Takes `splats` by value and drops it once copied, so a big paste
    /// doesn't hold two copies for longer than it must.
    pub fn add_layer(
        &mut self,
        layer: Layer,
        splats: SplatCloud,
        state: SplatState,
        at: usize,
    ) -> AddedLayer {
        let added = AddedLayer {
            index: self.layers.len(),
            start: self.splats.len(),
            old_sh_rest_count: self.splats.sh_rest_count,
            old_had_filter: self.splats.filter_3d.is_some(),
            data_sh_rest_count: splats.sh_rest_count,
            data_had_filter: splats.filter_3d.is_some(),
        };
        let c = &mut self.contents;
        let cloud = Arc::make_mut(&mut c.splats);
        // Keep the richest color data of the two.
        if splats.sh_rest_count > cloud.sh_rest_count {
            cloud.set_sh_rest_count(splats.sh_rest_count);
        }
        cloud.append(&splats);
        drop(splats);
        let len = cloud.len();
        Arc::make_mut(&mut c.layers).push(layer);
        Arc::make_mut(&mut c.states).resize(len, state);
        Arc::make_mut(&mut c.layer_of).resize(len, added.index as u16);
        let order = Arc::make_mut(&mut c.layer_order);
        order.insert(at.min(order.len()), added.index);
        // Only the appended splats are new, unless the SH layout grew, which
        // changes every splat's SH. (Renderers upload everything then and
        // write no ranges, so marking them all costs nothing.)
        let new = added.start..len;
        if self.splats.sh_rest_count != added.old_sh_rest_count {
            self.dirty.splats.mark_all();
        } else {
            self.dirty.splats.mark_range(new.clone());
        }
        self.dirty.state.mark_range(new);
        self.contents.revision += 1;
        self.contents.splats_revision += 1;
        added
    }

    /// Takes back the layer `added` describes, returning it and its splats
    /// (in their own SH layout again). It must be the last layer: commands
    /// are undone in order, so later layers are gone already.
    pub fn undo_add_layer(&mut self, added: AddedLayer) -> (Layer, SplatCloud) {
        assert_eq!(
            added.index + 1,
            self.layers.len(),
            "undoing a layer that isn't the last one"
        );
        let c = &mut self.contents;
        let cloud = Arc::make_mut(&mut c.splats);
        let mut data = cloud.split_off(added.start);
        data.set_sh_rest_count(added.data_sh_rest_count);
        if !added.data_had_filter {
            data.filter_3d = None;
        }
        if cloud.sh_rest_count != added.old_sh_rest_count {
            cloud.set_sh_rest_count(added.old_sh_rest_count);
            self.dirty.splats.mark_all();
        }
        if !added.old_had_filter {
            cloud.filter_3d = None;
        }
        Arc::make_mut(&mut c.states).truncate(added.start);
        Arc::make_mut(&mut c.layer_of).truncate(added.start);
        let layer = Arc::make_mut(&mut c.layers).pop().expect("checked above");
        Arc::make_mut(&mut c.layer_order).retain(|&l| l != added.index);
        // Otherwise nothing to mark: the remaining splats are unchanged, and
        // renderers notice the smaller count themselves.
        c.revision += 1;
        c.splats_revision += 1;
        (layer, data)
    }

    /// Sets the order layers are shown in. `order` must list every layer
    /// index once.
    pub fn set_layer_order(&mut self, order: Vec<usize>) {
        let mut seen = vec![false; self.layers.len()];
        let complete = order.len() == seen.len()
            && order
                .iter()
                .all(|&l| l < seen.len() && !std::mem::replace(&mut seen[l], true));
        assert!(complete, "{order:?} doesn't list each layer once");
        self.contents.layer_order = Arc::new(order);
        self.contents.revision += 1;
    }

    /// Layer `index`'s settings, to change. Renderers read layer settings
    /// every frame, so there's nothing to mark.
    pub fn layer_mut(&mut self, index: usize) -> &mut Layer {
        self.contents.revision += 1;
        &mut Arc::make_mut(&mut self.contents.layers)[index]
    }

    /// Makes layer `index` the active one.
    ///
    /// Unlike the other editing methods this doesn't bump the revision:
    /// which layer is active is a choice in the UI, like the camera, so
    /// picking one isn't an unsaved change or an edit to undo.
    pub fn set_active_layer(&mut self, index: usize) {
        assert!(index < self.layers.len(), "no layer {index}");
        self.contents.active_layer = index;
    }

    /// The faces' states, to change.
    pub fn faces_mut(&mut self) -> &mut FaceStates {
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.faces)
    }

    /// The document's plugin data, to change (a layer's is in
    /// [`Document::layer_mut`]).
    pub fn plugin_data_mut(&mut self) -> &mut PluginData {
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.plugin_data)
    }

    /// The kept measurements, to change.
    pub fn measurements_mut(&mut self) -> &mut Vec<Measurement> {
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.measurements)
    }

    /// The saved views, to change.
    pub fn views_mut(&mut self) -> &mut Vec<SavedView> {
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.views)
    }

    /// The camera paths, to change.
    pub fn paths_mut(&mut self) -> &mut Vec<CameraPath> {
        self.contents.revision += 1;
        Arc::make_mut(&mut self.contents.paths)
    }

    /// Sets the lighting: for whoever builds a document (a project's
    /// reader, the app starting a new scene); edits go through
    /// [`crate::Edit::SetLighting`].
    pub fn set_lighting(&mut self, lighting: LightingSettings) {
        self.contents.lighting = Arc::new(lighting);
        self.contents.revision += 1;
    }

    /// Sets the environment map (`None`: the default sky): for whoever
    /// builds a document, as [`Self::set_lighting`]; edits go through
    /// [`crate::Edit::SetEnvironment`].
    pub fn set_environment(&mut self, environment: Option<Arc<HdrImage>>) {
        self.contents.environment = environment;
        self.contents.revision += 1;
    }

    pub fn set_units_per_meter(&mut self, units: Option<f32>) {
        self.contents.units_per_meter = units;
        self.contents.revision += 1;
    }

    /// Sets which axis points up: for whoever builds a document, as
    /// [`Self::set_lighting`]; edits go through
    /// [`crate::Edit::SetUpAxis`].
    pub fn set_up_axis(&mut self, up: UpAxis) {
        self.contents.up_axis = up;
        self.contents.revision += 1;
    }

    /// What changed since the last call, for whoever mirrors the document to
    /// the GPU. Taking it leaves nothing marked.
    pub fn take_dirty(&mut self) -> Dirty {
        std::mem::take(&mut self.dirty)
    }

    /// What is marked changed, without taking it (for tests that check
    /// marking, like [`crate::assert_edit_undoes`]).
    pub fn dirty(&self) -> &Dirty {
        &self.dirty
    }
}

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

/// `order` made into a list of every index in `0..layers` once: indices it
/// repeats or doesn't have are dropped, and the ones it leaves out follow.
fn complete_order(order: &[usize], layers: usize) -> Vec<usize> {
    let mut listed = vec![false; layers];
    let mut complete: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&l| l < layers && !std::mem::replace(&mut listed[l], true))
        .collect();
    complete.extend((0..layers).filter(|&l| !listed[l]));
    complete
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
            doc.edit_states(Touch::All)[i].set(SplatState::SELECTED, true);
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

    /// A cloud of `n` splats along x.
    fn cloud(n: usize) -> SplatCloud {
        let mut splats = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            splats.positions.push([i as f32, 0.0, 0.0]);
            splats.scales.push([0.0; 3]);
            splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
            splats.opacities.push(0.0);
            splats.sh_dc.push([0.0; 3]);
        }
        splats
    }

    /// Splats put in Morton order of where their layers show them take
    /// their states and layers along.
    #[test]
    fn splats_go_in_morton_order_with_their_states_and_layers() {
        let mut doc = Document::new(cloud(4), "a");
        let mut layer = Layer::new("b");
        layer.transform.translation = Vec3::new(-10.0, 0.0, 0.0);
        // At x = -10 and -9 in the scene, before the first layer's.
        doc.add_layer(layer, cloud(2), SplatState::default(), 1);
        doc.set_flags(&[1], SplatState::SELECTED, true);
        let order = doc.morton_order();
        assert_eq!(order, [4, 5, 0, 1, 2, 3]);
        doc.permute_splats(&order);
        let x: Vec<f32> = doc.splats().positions.iter().map(|p| p[0]).collect();
        assert_eq!(x, [0.0, 1.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!(doc.layer_of(), [1, 1, 0, 0, 0, 0]);
        assert_eq!(doc.selected_indices(), [3]);
        assert!(crate::morton::is_identity(&doc.morton_order()));
    }

    /// The splats' revision follows the splats and their layers, not
    /// their states or the layers' settings.
    #[test]
    fn the_splats_revision_changes_with_the_splats_only() {
        let mut doc = Document::new(cloud(4), "a");
        let start = doc.splats_revision();
        doc.set_flags(&[1], SplatState::SELECTED, true);
        doc.layer_mut(0).name = "renamed".into();
        assert_eq!(doc.splats_revision(), start);
        let mut seen = vec![start];
        doc.edit_splats(&[2]).splats.positions[2] = [9.0, 9.0, 9.0];
        seen.push(doc.splats_revision());
        let added = doc.add_layer(Layer::new("b"), cloud(2), SplatState::default(), 1);
        seen.push(doc.splats_revision());
        doc.move_to_layer(&[0], 1);
        seen.push(doc.splats_revision());
        doc.undo_add_layer(added);
        seen.push(doc.splats_revision());
        seen.dedup();
        assert_eq!(seen.len(), 5, "each change bumps it: {seen:?}");
    }

    /// A snapshot can go to another thread and be read there.
    #[test]
    fn a_snapshot_can_be_shared_between_threads() {
        fn shared<T: Send + Sync + 'static>() {}
        shared::<Snapshot>();
    }

    /// Taking a snapshot copies nothing, and edits made while one is kept
    /// leave it as it was: only the part changed is copied, once.
    #[test]
    fn a_snapshot_keeps_what_it_saw_while_the_document_changes() {
        let mut doc = Document::new(cloud(4), "t");
        let before = doc.snapshot();
        assert!(Arc::ptr_eq(&before.splats, &doc.contents.splats));
        assert!(Arc::ptr_eq(&before.states, &doc.contents.states));

        doc.set_flags(&[1], SplatState::SELECTED, true);
        doc.edit_splats(&[2]).splats.positions[2] = [9.0, 9.0, 9.0];
        doc.layer_mut(0).name = "renamed".into();

        assert_eq!(before.selected_count(), 0);
        assert_eq!(before.splats().positions[2], [2.0, 0.0, 0.0]);
        assert_eq!(before.layers()[0].name, "t");
        assert_ne!(before.revision(), doc.revision());
        assert_eq!(before.id(), doc.id());
        assert_eq!(doc.selected_indices(), [1]);
        assert_eq!(doc.splats().positions[2], [9.0, 9.0, 9.0]);
        assert_eq!(doc.layers()[0].name, "renamed");
        // What no edit touched is still shared.
        assert!(Arc::ptr_eq(&before.layer_of, &doc.contents.layer_of));

        // Once the snapshot is gone, edits change the data in place again.
        drop(before);
        let states = Arc::as_ptr(&doc.contents.states);
        doc.set_flags(&[3], SplatState::SELECTED, true);
        assert_eq!(Arc::as_ptr(&doc.contents.states), states);
    }

    /// A layer added or taken back while a snapshot is kept: the snapshot
    /// still has the splats and layers it had.
    #[test]
    fn a_snapshot_keeps_its_layers_while_one_is_added_and_undone() {
        let mut doc = Document::new(cloud(3), "a");
        let before = doc.snapshot();
        let added = doc.add_layer(Layer::new("b"), cloud(2), SplatState::default(), 1);
        let during = doc.snapshot();
        doc.undo_add_layer(added);

        assert_eq!((before.len(), before.layers().len()), (3, 1));
        assert_eq!((during.len(), during.layers().len()), (5, 2));
        assert_eq!(during.layer_order(), [0, 1]);
        assert_eq!(during.layer_of()[3..], [1, 1]);
        assert_eq!((doc.len(), doc.layers().len()), (3, 1));
        assert_eq!(doc.layer_order(), [0]);
    }
}
