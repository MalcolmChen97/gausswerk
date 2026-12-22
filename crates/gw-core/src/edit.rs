//! Edits as data: what plugins, jobs and the app ask to change in a
//! document, as plain values ([`Edit`]), applied with
//! [`History::apply`](crate::History::apply). Applying one makes the
//! commands that carry it out and keep what undo needs, against the
//! document as it is then: an edit says what to change, not how to put it
//! back, so it can be made on one revision of the document and applied on
//! a later one.
//!
//! Every value an edit holds is one that sandboxed plugins' WIT can carry
//! too (indices and value buffers, plain maths, enums that won't grow, and
//! types with a counterpart there that can grow), so that any edit a
//! compiled-in plugin makes is one a sandboxed plugin can ask for. The
//! app's conventions test lists each type with its counterpart.

mod layer_change;

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use glam::Mat4;
pub use layer_change::LayerChange;

use crate::camera_path::{CameraPath, SetPaths};
use crate::crop::ApplyCrop;
use crate::environment::HdrImage;
use crate::faces::{self, FaceChange, FaceFlag, FaceHits, Placed};
use crate::lattice::{DeformSplats, Lattice};
use crate::lighting::{LightingSettings, SetEnvironment, SetLighting};
use crate::measure::{Measurement, SetMeasurements};
use crate::merge::MergeSplats;
use crate::mesh::{Id, MeshScene};
use crate::paint::{self, FacePaint, Paint, PaintSplats};
use crate::plugin_data::{DataOwner, SetPluginData};
use crate::saved_view::{SavedView, SetViews};
use crate::scene_setup::{SceneMove, SetLayerTransforms, SetUnits, SetUpAxis};
use crate::set_splats::{SetSplats, SplatValues};
use crate::sh_bands::ReduceShBands;
use crate::soft::SoftField;
use crate::transform::transform_command_soft;
use crate::{
    AddLayer, Batch, Command, Document, Layer, MergeLayer, RemoveLayer, SelectionChange,
    SelectionMode, SetLayer, SetLayerOrder, Snapshot, SplatCloud, SplatState, StateFlags, UpAxis,
    boxed,
};

/// A change to a document, as plain data. Each kind says what to change;
/// what it touches is worked out when it's applied, against the document
/// as it is then (see [`History::apply`](crate::History::apply)). Layers are
/// named by their index in [`Snapshot::layers`], splats by theirs in
/// [`Snapshot::splats`].
///
/// Unmarked (not `#[non_exhaustive]`): plugins build edits and the app takes
/// them apart, so its matches stay exhaustive. No kind carries a plugin's
/// own command: whatever is awkward to model would go through it, and each
/// use would be an edit sandboxed plugins can't make.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// Combines `splats` with the selection as `mode` says, in the active
    /// layer ([`Snapshot::active_layer`]): the selection lies in that layer
    /// only, so `splats` of other layers count as not named (with `Set`,
    /// what's selected elsewhere is deselected). Hidden and locked splats,
    /// and those of hidden layers, keep their selection:
    /// `Select { splats: All, mode: Set }` selects everything there is to
    /// select in the active layer, `mode: Subtract` nothing, and
    /// `Select { splats: Unselected, mode: Set }` inverts the selection.
    Select { splats: Splats, mode: SelectionMode },
    /// [`Edit::Select`] for mesh faces: also in the active layer only.
    SelectFaces { faces: Faces, mode: SelectionMode },
    /// Hides, locks or deletes the selectable splats among `splats` (and
    /// deselects them), or unhides or unlocks those that are hidden or
    /// locked. Deleted splats stay deleted. `Splats::All` and
    /// `Splats::Unselected` are the active layer's.
    SetStates { splats: Splats, change: StateChange },
    /// [`Edit::SetStates`] for mesh faces. Deleting faces takes them out of
    /// their layers' meshes.
    SetFaceStates { faces: Faces, change: StateChange },
    /// Moves the selectable faces among `faces` to a new mesh layer per
    /// layer that has some, named `"<name> part"`, with the same transform and
    /// settings, shown above the active layer.
    SplitOffFaces { faces: Faces },
    /// Sets values of the selectable splats among `splats`: each list in
    /// `values` holds one per splat of `splats`, in that order (a splat
    /// named twice gets the later ones).
    SetSplats {
        splats: Vec<u32>,
        values: SplatValues,
    },
    /// [`Edit::SetSplats`] for every splat among `splats` that isn't
    /// deleted, whatever else its state: hidden, locked, cropped away or in
    /// a hidden layer. For edits that make whole layers over, such as baking
    /// their light, which splats shown later need too.
    RewriteSplats {
        splats: Vec<u32>,
        values: SplatValues,
    },
    /// Moves what's selected (splats and mesh faces) by the world-space
    /// transform `delta`, or the active layer if nothing is. With `soft`,
    /// what's within that distance of the selection moves too, less the
    /// farther it is (soft selection).
    MoveSelection { delta: Mat4, soft: Option<f32> },
    /// Adds a layer named `name` holding `content`, shown right above the
    /// active layer, which it becomes. `settings` are the parts set differently
    /// from [`Layer::new`]'s. With `select`, its splats or faces are added to the
    /// selection. It gets the next index, [`Snapshot::layers`]' length.
    AddLayer {
        name: String,
        content: NewLayer,
        settings: Vec<LayerChange>,
        select: bool,
    },
    /// Adds a copy of a layer, every part of it included, named after it.
    DuplicateLayer { layer: usize },
    /// Removes a layer. It keeps its index (the layer is marked removed), so
    /// no other layer's changes.
    RemoveLayer { layer: usize },
    /// Moves `layer` right above (or below) `target` in the order layers are
    /// shown in.
    MoveLayer {
        layer: usize,
        target: usize,
        above: bool,
    },
    /// Moves layer `src`'s splats or meshes into `dst`, looking as before, and
    /// removes `src`. Both are splat layers or both mesh layers.
    MergeLayer { src: usize, dst: usize },
    /// Sets one part of a layer. A crop deselects the splats it newly cuts
    /// away, as hiding does.
    ChangeLayer { layer: usize, change: LayerChange },
    /// Moves the whole scene: every layer's transform, removed ones included,
    /// the measurements, the saved views and the camera paths.
    MoveScene { scene_move: SceneMove },
    /// Sets the scene's units per meter (`None`: unknown).
    SetUnits { per_meter: Option<f32> },
    /// Sets which world axis points up ([`Snapshot::up_axis`]). Nothing in
    /// the scene moves: the camera and what's measured by height follow.
    SetUpAxis { up: UpAxis },
    /// Keeps `measurement` in the document, after the others
    /// ([`Snapshot::measurements`]).
    AddMeasurement { measurement: Measurement },
    /// Replaces measurement `index`.
    ChangeMeasurement {
        index: usize,
        measurement: Measurement,
    },
    /// Removes measurement `index`; those after it move down one.
    RemoveMeasurement { index: usize },
    /// Keeps `view` in the document, after the others
    /// ([`Snapshot::views`]).
    AddView { view: SavedView },
    /// Replaces saved view `index`.
    ChangeView { index: usize, view: SavedView },
    /// Removes saved view `index`; those after it move down one.
    RemoveView { index: usize },
    /// Keeps `path` in the document, after the others
    /// ([`Snapshot::paths`]).
    AddPath { path: CameraPath },
    /// Replaces camera path `index` (a key added, moved or removed).
    ChangePath { index: usize, path: CameraPath },
    /// Removes camera path `index`; those after it move down one.
    RemovePath { index: usize },
    /// Sets the scene's lighting ([`Snapshot::lighting`]).
    SetLighting { lighting: LightingSettings },
    /// Sets the environment map the scene is lit with
    /// ([`Snapshot::environment`]; `None`: the default sky).
    SetEnvironment { environment: Option<Arc<HdrImage>> },
    /// Sets (or with `None`, removes) the value a plugin keeps under `key`,
    /// for the scene or for a layer.
    SetPluginData {
        key: String,
        layer: Option<usize>,
        value: Option<String>,
    },
    /// Paints splats, each by its weight (0 to 1) in `weights`: the colors are
    /// worked out from each splat's own as it's applied.
    Paint {
        splats: Vec<u32>,
        weights: Vec<f32>,
        paint: Paint,
    },
    /// Paints placed primitives' vertices, each by its weight: the colors are
    /// worked out from each vertex's own as it's applied. Only a `paint`
    /// that recolors changes faces.
    PaintFaces { faces: Vec<FacePaint>, paint: Paint },
    /// Merges groups of splats into one each: a group's first splat takes
    /// its row of `merged`, and the others are deleted. Group `g` is the
    /// next `sizes[g]` of `splats`, each splat with a weight (not negative)
    /// in `weights`. If `merged` has another number of higher SH coefficients
    /// than the document (none, say), each group's own are averaged by
    /// weight; without a 3D filter where the document has one, the merged
    /// splats get none (0).
    MergeSplats {
        splats: Vec<u32>,
        sizes: Vec<u32>,
        weights: Vec<f32>,
        merged: SplatCloud,
    },
    /// Bends the selected splats by a lattice moved from its rest shape.
    Deform { lattice: Lattice },
    /// Deletes the splats a layer's crop leaves out, whatever is there when
    /// it's applied.
    ApplyCrop { layer: usize },
    /// Keeps the first `keep` SH bands (0 to 3) of a layer's splats.
    ReduceSh { layer: usize, keep: u8 },
    /// These edits as one undo step, applied in order: each sees the
    /// document the ones before it left. If one fails, none is made.
    Batch(Vec<Edit>),
}

/// Which splats an edit is about, worked out when it's applied.
#[derive(Clone, Debug, PartialEq)]
pub enum Splats {
    /// These, by index.
    Indices(Vec<u32>),
    /// Those whose bit is set, as GPU hits come back: bit `i % 32` of word
    /// `i / 32` for splat `i`. Words past the end count as unset.
    Mask(Vec<u32>),
    /// Every splat of the active layer ([`Snapshot::active_layer`]): the
    /// kinds that name splats by what they are across the scene (`All`,
    /// `Unselected`) are the active layer's, as commands work there
    /// (`docs/ux-grammar.md`). The others name splats wherever they are.
    All,
    Selected,
    /// The active layer's unselected splats.
    Unselected,
    /// Those of this layer.
    Layer(usize),
}

impl Splats {
    /// [`Splats::Mask`] of `words` without the bits of splats past `len`,
    /// for hits that may have been made for a document with more splats
    /// (an edit names only splats there are).
    pub fn mask_within(mut words: Vec<u32>, len: usize) -> Self {
        words.truncate(len.div_ceil(32));
        if let (Some(last), rest @ 1..) = (words.last_mut(), len % 32) {
            *last &= (1 << rest) - 1;
        }
        Self::Mask(words)
    }
}

/// Which mesh faces an edit is about, worked out when it's applied.
#[derive(Clone, Debug, PartialEq)]
pub enum Faces {
    /// Triangles per placed primitive, as bitsets like [`faces::FaceBits::words`].
    Hits(FaceHits),
    /// Every face of the active layer, as [`Splats::All`].
    All,
    Selected,
    /// The active layer's unselected faces.
    Unselected,
    /// Those of this layer.
    Layer(usize),
}

/// What [`Edit::SetStates`] and [`Edit::SetFaceStates`] do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateChange {
    Delete,
    Hide,
    Unhide,
    Lock,
    Unlock,
}

impl StateChange {
    /// The splat flag it sets (`true`) or clears.
    fn splat_flag(self) -> (StateFlags, bool) {
        match self {
            Self::Delete => (SplatState::DELETED, true),
            Self::Hide => (SplatState::HIDDEN, true),
            Self::Unhide => (SplatState::HIDDEN, false),
            Self::Lock => (SplatState::LOCKED, true),
            Self::Unlock => (SplatState::LOCKED, false),
        }
    }
}

/// What a new layer holds ([`Edit::AddLayer`]).
#[derive(Clone, Debug, PartialEq)]
pub enum NewLayer {
    /// Splats in the new layer's own space, which starts as world space.
    /// They go in in Morton order of their positions, whatever order they
    /// have here, so they draw as fast as a file's
    /// ([`SplatCloud::morton_order`]): refer to them as the layer's, not by
    /// where they are in the cloud.
    Splats(SplatCloud),
    Mesh(MeshScene),
}

/// The document and revision an edit was made against. An edit names layers
/// and splats by index, and an undo can take away the last ones, so that
/// the next ones added get their indices: [`History::apply`](crate::History::apply)
/// refuses an edit that names one taken away after its base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Base {
    pub document: Id,
    pub revision: u64,
}

impl Base {
    /// `doc` as it is now.
    pub fn of(doc: &Snapshot) -> Self {
        Self {
            document: doc.id(),
            revision: doc.revision(),
        }
    }
}

/// An edit with the name it has in the history ("Crop", "Paste") and the
/// document it was made against.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub edit: Edit,
    pub base: Base,
}

impl Named {
    /// `edit`, made against `doc` as it is now.
    pub fn new(name: impl Into<String>, edit: Edit, doc: &Snapshot) -> Self {
        Self {
            name: name.into(),
            edit,
            base: Base::of(doc),
        }
    }
}

/// Why an edit couldn't be applied. Nothing of it is made then.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditError {
    /// It was made against another document.
    OtherDocument,
    /// It names a layer or splat that an undo took away after it was made
    /// (and that may since be another one).
    Stale,
    /// No such layer, or a removed one.
    NoLayer(usize),
    NoSplat(u32),
    NoNode {
        layer: usize,
        node: usize,
    },
    /// The layer holds splats, and the edit is for a mesh layer.
    NotMesh(usize),
    /// The layer is a mesh layer, and the edit is for splats.
    NotSplats(usize),
    /// A value out of range, or edits that don't go together.
    Invalid(&'static str),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherDocument => write!(f, "it was made for another document"),
            Self::Stale => write!(f, "an undo took away what it changes"),
            Self::NoLayer(layer) => write!(f, "there's no layer {layer}"),
            Self::NoSplat(splat) => write!(f, "there's no splat {splat}"),
            Self::NoNode { layer, node } => write!(f, "layer {layer} has no node {node}"),
            Self::NotMesh(layer) => write!(f, "layer {layer} isn't a mesh layer"),
            Self::NotSplats(layer) => write!(f, "layer {layer} isn't a splat layer"),
            Self::Invalid(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for EditError {}

impl Edit {
    /// Clears the selection, splats and faces: a part of the edits that
    /// add or pick an object, which the selection would otherwise act on
    /// instead.
    pub fn deselect_all() -> Self {
        let mode = SelectionMode::Subtract;
        Self::Batch(vec![
            Self::Select {
                splats: Splats::All,
                mode,
            },
            Self::SelectFaces {
                faces: Faces::All,
                mode,
            },
        ])
    }

    /// The highest layer index and splat index it names, if it names any:
    /// what [`History::apply`](crate::History::apply) checks against undos made
    /// since the edit's base.
    pub(crate) fn highest(&self) -> (Option<usize>, Option<u32>) {
        let mut layer = None;
        let mut splat = None;
        self.collect_highest(&mut layer, &mut splat);
        (layer, splat)
    }

    fn collect_highest(&self, layer: &mut Option<usize>, splat: &mut Option<u32>) {
        let mut name_layer = |l: usize| *layer = Some(layer.map_or(l, |h: usize| h.max(l)));
        match self {
            Self::Select { splats, .. } | Self::SetStates { splats, .. } => match splats {
                Splats::Indices(indices) => {
                    if let Some(&max) = indices.iter().max() {
                        *splat = Some(splat.map_or(max, |h| h.max(max)));
                    }
                }
                Splats::Mask(words) => {
                    if let Some((w, word)) = words.iter().enumerate().rev().find(|(_, w)| **w != 0)
                    {
                        let max = (w * 32 + 31 - word.leading_zeros() as usize) as u32;
                        *splat = Some(splat.map_or(max, |h| h.max(max)));
                    }
                }
                Splats::Layer(l) => name_layer(*l),
                Splats::All | Splats::Selected | Splats::Unselected => {}
            },
            Self::SelectFaces { faces, .. }
            | Self::SetFaceStates { faces, .. }
            | Self::SplitOffFaces { faces } => match faces {
                Faces::Hits(hits) => hits.keys().for_each(|k| name_layer(k.layer)),
                Faces::Layer(l) => name_layer(*l),
                Faces::All | Faces::Selected | Faces::Unselected => {}
            },
            Self::Paint { splats, .. }
            | Self::MergeSplats { splats, .. }
            | Self::SetSplats { splats, .. }
            | Self::RewriteSplats { splats, .. } => {
                if let Some(&max) = splats.iter().max() {
                    *splat = Some(splat.map_or(max, |h| h.max(max)));
                }
            }
            Self::PaintFaces { faces, .. } => faces.iter().for_each(|f| name_layer(f.key.layer)),
            Self::DuplicateLayer { layer: l }
            | Self::RemoveLayer { layer: l }
            | Self::ChangeLayer { layer: l, .. }
            | Self::ApplyCrop { layer: l }
            | Self::ReduceSh { layer: l, .. }
            | Self::SetPluginData { layer: Some(l), .. } => name_layer(*l),
            Self::MoveLayer {
                layer: a,
                target: b,
                ..
            }
            | Self::MergeLayer { src: a, dst: b } => {
                name_layer(*a);
                name_layer(*b);
            }
            Self::Batch(parts) => parts.iter().for_each(|p| p.collect_highest(layer, splat)),
            Self::MoveSelection { .. }
            | Self::AddLayer { .. }
            | Self::MoveScene { .. }
            | Self::SetUnits { .. }
            | Self::SetUpAxis { .. }
            | Self::AddMeasurement { .. }
            | Self::ChangeMeasurement { .. }
            | Self::RemoveMeasurement { .. }
            | Self::AddView { .. }
            | Self::ChangeView { .. }
            | Self::RemoveView { .. }
            | Self::AddPath { .. }
            | Self::ChangePath { .. }
            | Self::RemovePath { .. }
            | Self::SetLighting { .. }
            | Self::SetEnvironment { .. }
            | Self::SetPluginData { layer: None, .. }
            | Self::Deform { .. } => {}
        }
    }
}

/// The command that makes `new` the document's measurements: `None` if
/// they're already those.
fn set_measurements(
    doc: &Document,
    name: &str,
    new: Vec<Measurement>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(Measurement::is_valid) {
        return Err(EditError::Invalid(
            "a measurement needs finite points: two or more, or a plane and a target",
        ));
    }
    let old = doc.measurements().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetMeasurements {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}

/// The command that makes `new` the document's camera paths: `None` if
/// they're already those.
fn set_paths(
    doc: &Document,
    name: &str,
    new: Vec<CameraPath>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(CameraPath::is_valid) {
        return Err(EditError::Invalid(
            "a camera path needs a key at least, at times from 0 on in order, \
             each a valid view",
        ));
    }
    let old = doc.paths().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetPaths {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}

/// The command that makes `new` the document's saved views: `None` if
/// they're already those.
fn set_views(
    doc: &Document,
    name: &str,
    new: Vec<SavedView>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(SavedView::is_valid) {
        return Err(EditError::Invalid(
            "a view needs a finite eye apart from its target, and a field of view \
             between 0 and 180°",
        ));
    }
    let old = doc.views().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetViews {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}

/// Makes and applies the commands for `edit`, named `name`: `Ok(None)` if it
/// changes nothing. On an error `doc` is left as it was.
pub(crate) fn apply(
    doc: &mut Document,
    name: &str,
    edit: Edit,
) -> Result<Option<Box<dyn Command>>, EditError> {
    match edit {
        Edit::Batch(parts) => {
            let mut done: Vec<Box<dyn Command>> = Vec::new();
            for part in parts {
                match apply(doc, name, part) {
                    Ok(command) => done.extend(command),
                    Err(e) => {
                        done.iter_mut().rev().for_each(|c| c.revert(doc));
                        return Err(e);
                    }
                }
            }
            Ok(match done.len() {
                0 => None,
                1 => done.pop(),
                _ => Some(Box::new(Batch {
                    name: name.into(),
                    commands: done,
                })),
            })
        }
        // A mesh comes in without selected faces: they're selected once
        // its primitives are placed.
        Edit::AddLayer {
            name: layer_name,
            content: content @ NewLayer::Mesh(_),
            settings,
            select: true,
        } => {
            let index = doc.layers().len();
            let add = Edit::AddLayer {
                name: layer_name,
                content,
                settings,
                select: false,
            };
            let select = Edit::SelectFaces {
                faces: Faces::Layer(index),
                mode: SelectionMode::Add,
            };
            apply(doc, name, Edit::Batch(vec![add, select]))
        }
        edit => {
            let command = make(doc, name, edit)?;
            Ok(command.map(|mut c| {
                c.apply(doc);
                c
            }))
        }
    }
}

/// The command for one edit (not a batch), made against `doc`; `None` if it
/// changes nothing.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per kind of edit, each a few lines: split, they'd only move apart"
)]
fn make(doc: &Document, name: &str, edit: Edit) -> Result<Option<Box<dyn Command>>, EditError> {
    Ok(match edit {
        Edit::Select { splats, mode } => {
            let members = Members::of(doc, &splats)?;
            let active = doc.active_layer();
            let layer_of = doc.layer_of();
            boxed(SelectionChange::from_fn(name, doc, |i, selected| {
                let named = usize::from(layer_of[i]) == active && members.contains(doc, i);
                mode.combine(selected, named)
            }))
        }
        Edit::SelectFaces { faces, mode } => {
            faces.check(doc)?;
            let active = doc.active_layer();
            boxed(FaceChange::select(name, doc, |placed, old| {
                let hit = if placed.key.layer == active {
                    faces.words(doc, placed)
                } else {
                    Vec::new()
                };
                old.iter()
                    .enumerate()
                    .map(|(i, &s)| mode.combine_bits(s, hit.get(i).copied().unwrap_or(0)))
                    .collect()
            }))
        }
        Edit::SetStates { splats, change } => {
            let members = Members::of(doc, &splats)?;
            boxed(ChangeStates::new(name, doc, &members, change))
        }
        Edit::SetFaceStates { faces, change } => {
            faces.check(doc)?;
            let target = |placed: &Placed<'_>| faces.words(doc, placed);
            match change {
                StateChange::Hide => {
                    boxed(faces::flag_faces_where(name, doc, FaceFlag::Hidden, target))
                }
                StateChange::Lock => {
                    boxed(faces::flag_faces_where(name, doc, FaceFlag::Locked, target))
                }
                StateChange::Unhide => boxed(faces::clear_faces_where(
                    name,
                    doc,
                    FaceFlag::Hidden,
                    target,
                )),
                StateChange::Unlock => boxed(faces::clear_faces_where(
                    name,
                    doc,
                    FaceFlag::Locked,
                    target,
                )),
                StateChange::Delete => boxed(faces::delete_faces_where(name, doc, target)),
            }
        }
        Edit::SplitOffFaces { faces } => {
            faces.check(doc)?;
            let target = |placed: &Placed<'_>| faces.words(doc, placed);
            boxed(faces::split_off_faces_where(name, doc, target))
        }
        Edit::SetSplats { splats, values } => {
            SetSplats::new(name, doc, &splats, values)?.map(|c| Box::new(c) as Box<dyn Command>)
        }
        Edit::RewriteSplats { splats, values } => {
            SetSplats::rewrite(name, doc, &splats, values)?.map(|c| Box::new(c) as Box<dyn Command>)
        }
        Edit::MoveSelection { delta, soft } => {
            if !delta.is_finite() {
                return Err(EditError::Invalid("a move must be finite"));
            }
            if soft.is_some_and(|r| !(r.is_finite() && r > 0.0)) {
                return Err(EditError::Invalid("a soft radius must be positive"));
            }
            let field = soft
                .and_then(|radius| SoftField::around_selection(doc, radius))
                .map(Arc::new);
            transform_command_soft(doc, delta, name, field.as_ref())
        }
        Edit::AddLayer {
            name: layer_name,
            content,
            settings,
            select,
        } => {
            let index = doc.layers().len();
            if u16::try_from(index).is_err() {
                return Err(EditError::Invalid(
                    "there are as many layers as there can be",
                ));
            }
            let (mut layer, splats) = match content {
                NewLayer::Splats(cloud) => (Layer::new(layer_name), Some(cloud)),
                NewLayer::Mesh(scene) => (Layer::mesh(layer_name, scene), None),
            };
            if layer.name.trim().is_empty() {
                return Err(EditError::Invalid("a layer's name can't be empty"));
            }
            for change in settings {
                change.set(&mut layer, index)?;
            }
            Some(Box::new(match splats {
                Some(cloud) => AddLayer::new(name, cloud, layer, select),
                None => AddLayer::mesh(name, layer),
            }))
        }
        Edit::DuplicateLayer { layer } => {
            check_layer(doc, layer)?;
            let mut copy = doc.layers()[layer].clone();
            copy.name = format!("{} copy", copy.name);
            Some(Box::new(if copy.is_mesh() {
                AddLayer::mesh(name, copy)
            } else {
                // The splats as they are in the layer's own space, so the
                // copy keeps the same transform and color settings.
                let members = doc.indices_where(|i| {
                    doc.layer_of()[i] as usize == layer && !doc.states()[i].is_deleted()
                });
                AddLayer::new(name, doc.splats().subset(&members), copy, false)
            }))
        }
        Edit::RemoveLayer { layer } => {
            check_layer(doc, layer)?;
            Some(Box::new(RemoveLayer::new(layer)))
        }
        Edit::MoveLayer {
            layer,
            target,
            above,
        } => {
            check_layer(doc, layer)?;
            check_layer(doc, target)?;
            boxed(SetLayerOrder::moving(doc, layer, target, above))
        }
        Edit::MergeLayer { src, dst } => {
            check_layer(doc, src)?;
            check_layer(doc, dst)?;
            if !doc.layers()[src].same_kind(&doc.layers()[dst]) {
                return Err(EditError::Invalid(
                    "a splat layer and a mesh layer can't be merged",
                ));
            }
            boxed(MergeLayer::new(doc, src, dst))
        }
        Edit::ChangeLayer { layer, change } => {
            check_layer(doc, layer)?;
            let old = doc.layers()[layer].clone();
            let mut new = old.clone();
            change.set(&mut new, layer)?;
            if new == old {
                return Ok(None);
            }
            // Splats a crop newly cuts away are deselected, as hidden ones
            // are: left selected, they'd show up selected again once the
            // crop changes.
            let cut = if new.crop == old.crop {
                None
            } else {
                let crop = new.crop.clone();
                let (layer_of, positions) = (doc.layer_of(), &doc.splats().positions);
                SelectionChange::from_fn(name, doc, |i, selected| {
                    let cut = usize::from(layer_of[i]) == layer
                        && crop
                            .as_ref()
                            .is_some_and(|c| !c.keeps(glam::Vec3::from(positions[i])));
                    selected && !cut
                })
            };
            let set = Box::new(SetLayer {
                name: name.into(),
                index: layer,
                old,
                new,
            }) as Box<dyn Command>;
            Some(match cut {
                Some(cut) => Box::new(Batch {
                    name: name.into(),
                    commands: vec![Box::new(cut), set],
                }),
                None => set,
            })
        }
        Edit::MoveScene { scene_move } => {
            let SceneMove {
                rotation,
                scale,
                translation,
            } = scene_move;
            if !(rotation.is_finite()
                && translation.is_finite()
                && scale.is_finite()
                && scale > 0.0)
            {
                return Err(EditError::Invalid(
                    "a scene's move must be finite, its scale positive",
                ));
            }
            let command = SetLayerTransforms::moving(doc, &scene_move, name);
            if command.changes.iter().any(|(_, _, t)| !t.is_valid()) {
                return Err(EditError::Invalid(
                    "a scene's move must leave every layer's transform invertible",
                ));
            }
            let changes = command.changes.iter().any(|(_, old, new)| old != new);
            let old = doc.measurements().to_vec();
            let measured = SetMeasurements {
                name: name.into(),
                new: old.iter().map(|m| m.moved(&scene_move)).collect(),
                old,
            };
            let old = doc.views().to_vec();
            let viewed = SetViews {
                name: name.into(),
                new: old
                    .iter()
                    .map(|v| SavedView {
                        pose: v.pose.moved(&scene_move),
                        ..v.clone()
                    })
                    .collect(),
                old,
            };
            let old = doc.paths().to_vec();
            let pathed = SetPaths {
                name: name.into(),
                new: old.iter().map(|p| p.moved(&scene_move)).collect(),
                old,
            };
            let mut commands: Vec<Box<dyn Command>> = Vec::new();
            if changes {
                commands.push(Box::new(command));
            }
            if measured.new != measured.old {
                commands.push(Box::new(measured));
            }
            if viewed.new != viewed.old {
                commands.push(Box::new(viewed));
            }
            if pathed.new != pathed.old {
                commands.push(Box::new(pathed));
            }
            match commands.len() {
                0 => None,
                1 => commands.pop(),
                _ => Some(Box::new(Batch {
                    name: name.into(),
                    commands,
                })),
            }
        }
        Edit::AddMeasurement { measurement } => {
            let mut new = doc.measurements().to_vec();
            new.push(measurement);
            set_measurements(doc, name, new)?
        }
        Edit::ChangeMeasurement { index, measurement } => {
            let mut new = doc.measurements().to_vec();
            *new.get_mut(index)
                .ok_or(EditError::Invalid("no such measurement"))? = measurement;
            set_measurements(doc, name, new)?
        }
        Edit::RemoveMeasurement { index } => {
            let mut new = doc.measurements().to_vec();
            if index >= new.len() {
                return Err(EditError::Invalid("no such measurement"));
            }
            new.remove(index);
            set_measurements(doc, name, new)?
        }
        Edit::AddView { view } => {
            let mut new = doc.views().to_vec();
            new.push(view);
            set_views(doc, name, new)?
        }
        Edit::ChangeView { index, view } => {
            let mut new = doc.views().to_vec();
            *new.get_mut(index)
                .ok_or(EditError::Invalid("no such view"))? = view;
            set_views(doc, name, new)?
        }
        Edit::RemoveView { index } => {
            let mut new = doc.views().to_vec();
            if index >= new.len() {
                return Err(EditError::Invalid("no such view"));
            }
            new.remove(index);
            set_views(doc, name, new)?
        }
        Edit::AddPath { path } => {
            let mut new = doc.paths().to_vec();
            new.push(path);
            set_paths(doc, name, new)?
        }
        Edit::ChangePath { index, path } => {
            let mut new = doc.paths().to_vec();
            *new.get_mut(index)
                .ok_or(EditError::Invalid("no such camera path"))? = path;
            set_paths(doc, name, new)?
        }
        Edit::RemovePath { index } => {
            let mut new = doc.paths().to_vec();
            if index >= new.len() {
                return Err(EditError::Invalid("no such camera path"));
            }
            new.remove(index);
            set_paths(doc, name, new)?
        }
        Edit::SetLighting { lighting } => {
            let old = doc.lighting().clone();
            (old != lighting).then(|| {
                Box::new(SetLighting {
                    name: name.into(),
                    old,
                    new: lighting,
                }) as Box<dyn Command>
            })
        }
        Edit::SetEnvironment { environment } => {
            let old = doc.environment().cloned();
            (old != environment).then(|| {
                Box::new(SetEnvironment {
                    name: name.into(),
                    old,
                    new: environment,
                }) as Box<dyn Command>
            })
        }
        Edit::SetUnits { per_meter } => {
            if per_meter.is_some_and(|u| !(u.is_finite() && u > 0.0)) {
                return Err(EditError::Invalid("units per meter must be positive"));
            }
            let old = doc.units_per_meter();
            (old != per_meter).then(|| {
                Box::new(SetUnits {
                    old,
                    new: per_meter,
                }) as Box<dyn Command>
            })
        }
        Edit::SetUpAxis { up } => {
            let old = doc.up_axis();
            (old != up).then(|| Box::new(SetUpAxis { old, new: up }) as Box<dyn Command>)
        }
        Edit::SetPluginData { key, layer, value } => {
            let owner = match layer {
                Some(l) => {
                    check_layer(doc, l)?;
                    DataOwner::Layer(l)
                }
                None => DataOwner::Document,
            };
            boxed(SetPluginData::new(name, doc, owner, key, value))
        }
        Edit::Paint {
            splats,
            weights,
            paint,
        } => {
            if splats.len() != weights.len() {
                return Err(EditError::Invalid("painting needs a weight per splat"));
            }
            if let Some(&bad) = splats.iter().find(|&&i| i as usize >= doc.splats().len()) {
                return Err(EditError::NoSplat(bad));
            }
            boxed(PaintSplats::new(name, paint, splats, weights))
        }
        Edit::PaintFaces { faces, paint } => {
            for f in &faces {
                check_layer(doc, f.key.layer)?;
            }
            boxed(paint::paint_faces(name, doc, &paint, &faces))
        }
        Edit::MergeSplats {
            splats,
            sizes,
            weights,
            merged,
        } => MergeSplats::new(name, doc, splats, &sizes, &weights, merged)?
            .map(|c| Box::new(c) as Box<dyn Command>),
        Edit::Deform { lattice } => {
            let selected = doc.states().iter().any(|s| s.is_selected());
            (selected && !lattice.is_rest())
                .then(|| Box::new(DeformSplats::new(name, lattice)) as Box<dyn Command>)
        }
        Edit::ApplyCrop { layer } => {
            check_layer(doc, layer)?;
            boxed(ApplyCrop::new(doc, layer))
        }
        Edit::ReduceSh { layer, keep } => {
            check_layer(doc, layer)?;
            if doc.layers()[layer].is_mesh() {
                return Err(EditError::NotSplats(layer));
            }
            if keep > 3 {
                return Err(EditError::Invalid("there are 4 SH bands, 0 to 3"));
            }
            Some(Box::new(ReduceShBands::new(layer, keep)))
        }
        Edit::Batch(_) => unreachable!("apply makes a batch's parts one at a time"),
    })
}

/// `Err` unless layer `layer` exists and isn't removed.
fn check_layer(doc: &Snapshot, layer: usize) -> Result<(), EditError> {
    match doc.layers().get(layer) {
        Some(l) if !l.removed => Ok(()),
        _ => Err(EditError::NoLayer(layer)),
    }
}

/// [`Splats`] checked against a document, for asking which splats it holds.
enum Members<'a> {
    Bits(Cow<'a, [u32]>),
    Selected,
    /// The unselected splats of this layer.
    UnselectedIn(u16),
    Layer(u16),
}

impl<'a> Members<'a> {
    fn of(doc: &Snapshot, splats: &'a Splats) -> Result<Self, EditError> {
        let n = doc.splats().len();
        Ok(match splats {
            Splats::Indices(indices) => {
                let mut words = vec![0u32; n.div_ceil(32)];
                for &i in indices {
                    if i as usize >= n {
                        return Err(EditError::NoSplat(i));
                    }
                    words[i as usize / 32] |= 1 << (i % 32);
                }
                Self::Bits(Cow::Owned(words))
            }
            Splats::Mask(words) => {
                let past = |w: usize, word: u32| {
                    let first = w * 32;
                    (0..32)
                        .find(|b| word & (1 << b) != 0 && first + b >= n)
                        .map(|b| (first + b) as u32)
                };
                if let Some(bad) = words
                    .iter()
                    .enumerate()
                    .find_map(|(w, &word)| past(w, word))
                {
                    return Err(EditError::NoSplat(bad));
                }
                Self::Bits(Cow::Borrowed(words))
            }
            Splats::All => Self::Layer(active_index(doc)?),
            Splats::Selected => Self::Selected,
            Splats::Unselected => Self::UnselectedIn(active_index(doc)?),
            Splats::Layer(layer) => {
                if *layer >= doc.layers().len() {
                    return Err(EditError::NoLayer(*layer));
                }
                // Layers are counted in a u16 (`Snapshot::layer_of`).
                Self::Layer(u16::try_from(*layer).map_err(|_| EditError::NoLayer(*layer))?)
            }
        })
    }

    fn contains(&self, doc: &Snapshot, i: usize) -> bool {
        match self {
            Self::Bits(words) => words.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0),
            Self::Selected => doc.states()[i].is_selected(),
            Self::UnselectedIn(layer) => {
                doc.layer_of()[i] == *layer && !doc.states()[i].is_selected()
            }
            Self::Layer(layer) => doc.layer_of()[i] == *layer,
        }
    }
}

/// The active layer's index as [`Snapshot::layer_of`] counts layers.
fn active_index(doc: &Snapshot) -> Result<u16, EditError> {
    let active = doc.active_layer();
    u16::try_from(active).map_err(|_| EditError::NoLayer(active))
}

impl Faces {
    fn check(&self, doc: &Snapshot) -> Result<(), EditError> {
        let layers = doc.layers().len();
        let bad = match self {
            Self::Hits(hits) => hits.keys().map(|k| k.layer).find(|&l| l >= layers),
            Self::Layer(l) => (*l >= layers).then_some(*l),
            Self::All | Self::Selected | Self::Unselected => None,
        };
        bad.map_or(Ok(()), |l| Err(EditError::NoLayer(l)))
    }

    /// The triangles of `placed` it holds, a bit each as in
    /// [`faces::FaceBits::words`].
    fn words(&self, doc: &Snapshot, placed: &Placed<'_>) -> Vec<u32> {
        let triangles = placed.primitive.triangle_count();
        let selected = || doc.faces().selected.words(&placed.key, triangles);
        let all = || vec![!0; triangles.div_ceil(32)];
        let active = placed.key.layer == doc.active_layer();
        match self {
            Self::Hits(hits) => hits.get(&placed.key).cloned().unwrap_or_default(),
            Self::All if active => all(),
            Self::Selected => selected(),
            Self::Unselected if active => selected().iter().map(|w| !w).collect(),
            Self::All | Self::Unselected => Vec::new(),
            Self::Layer(layer) if placed.key.layer == *layer => all(),
            Self::Layer(_) => Vec::new(),
        }
    }
}

/// Sets or clears a state flag on some splats. Setting one deselects them
/// too, since hidden, locked and deleted splats can't be selected.
struct ChangeStates {
    name: String,
    flag: StateFlags,
    on: bool,
    indices: Vec<u32>,
    /// Their states from before.
    before: Vec<SplatState>,
}

impl ChangeStates {
    /// For the selectable splats among `members` when setting the flag, for
    /// those that have it (and aren't deleted) when clearing it; `None` if
    /// there are none.
    fn new(name: &str, doc: &Snapshot, members: &Members<'_>, change: StateChange) -> Option<Self> {
        let (flag, on) = change.splat_flag();
        let states = doc.states();
        let indices = doc.indices_where(|i| {
            members.contains(doc, i)
                && if on {
                    doc.is_selectable(i)
                } else {
                    states[i].has(flag) && !states[i].is_deleted()
                }
        });
        if indices.is_empty() {
            return None;
        }
        let before = indices.iter().map(|&i| states[i as usize]).collect();
        Some(Self {
            name: name.into(),
            flag,
            on,
            indices,
            before,
        })
    }
}

impl Command for ChangeStates {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let states = doc.edit_states(&self.indices);
        for &i in &self.indices {
            let state = &mut states[i as usize];
            state.set(self.flag, self.on);
            if self.on {
                state.set(SplatState::SELECTED, false);
            }
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        let states = doc.edit_states(&self.indices);
        for (&i, &before) in self.indices.iter().zip(&self.before) {
            states[i as usize] = before;
        }
    }
}

#[cfg(test)]
mod tests;
