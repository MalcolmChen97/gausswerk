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

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use glam::Mat4;

use crate::camera_path::{CameraPath, SetPaths};
use crate::capture::CaptureRef;
use crate::crop::{ApplyCrop, Crop};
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
use crate::scene_setup::{SceneMove, SetLayerTransforms, SetUnits};
use crate::set_splats::{SetSplats, SplatValues};
use crate::sh_bands::ReduceShBands;
use crate::soft::SoftField;
use crate::transform::transform_command_soft;
use crate::{
    AddLayer, Batch, ColorAdjust, Command, ContactShadowSettings, Document, Layer, LayerContent,
    MergeLayer, RemoveLayer, SelectionChange, SelectionMode, SetLayer, SetLayerOrder, Snapshot,
    SplatCloud, SplatState, StateFlags, Trs, boxed,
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

/// One part of a layer to set ([`Edit::ChangeLayer`], [`Edit::AddLayer`]). A part
/// at a time, so that two edits made from the same document, a rename and
/// a color, don't undo each other's change, and so that a new part of
/// [`Layer`] is a new kind of change rather than a change to every one.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerChange {
    Name(String),
    Visible(bool),
    Transform(Trs),
    Adjust(ColorAdjust),
    ContactShadows(ContactShadowSettings),
    Relit(bool),
    /// Splat layers only: [`Layer::light_baked`].
    LightBaked(bool),
    /// Splat layers only.
    Crop(Option<Crop>),
    /// Splat layers only.
    Capture(Option<CaptureRef>),
    /// Mesh layers only: a node of its scene shown or hidden.
    NodeVisible {
        node: usize,
        visible: bool,
    },
    /// Mesh layers only: a node's transform relative to its parent.
    NodeTransform {
        node: usize,
        local: Mat4,
    },
}

impl LayerChange {
    /// Sets the part on `layer`, which is (or will be) layer `index`.
    fn set(self, layer: &mut Layer, index: usize) -> Result<(), EditError> {
        let splats_only = |layer: &Layer| {
            if layer.is_mesh() {
                Err(EditError::NotSplats(index))
            } else {
                Ok(())
            }
        };
        match self {
            Self::Name(name) if name.trim().is_empty() => {
                return Err(EditError::Invalid("a layer's name can't be empty"));
            }
            Self::Name(name) => layer.name = name,
            Self::Visible(visible) => layer.visible = visible,
            Self::Transform(t) if !t.is_valid() => {
                return Err(EditError::Invalid("a layer's transform must be invertible"));
            }
            Self::Transform(t) => layer.transform = t,
            Self::Adjust(adjust) => layer.adjust = adjust,
            Self::ContactShadows(settings) => layer.contact_shadows = settings,
            Self::Relit(relit) => layer.relit = relit,
            Self::LightBaked(baked) => {
                splats_only(layer)?;
                layer.light_baked = baked;
            }
            Self::Crop(crop) => {
                splats_only(layer)?;
                layer.crop = crop;
            }
            Self::Capture(capture) => {
                splats_only(layer)?;
                layer.capture = capture;
            }
            Self::NodeVisible { node, visible } => {
                scene_node(layer, index, node)?.visible = visible
            }
            Self::NodeTransform { local, .. } if !local.is_finite() => {
                return Err(EditError::Invalid("a node's transform must be finite"));
            }
            Self::NodeTransform { node, local } => scene_node(layer, index, node)?.local = local,
        }
        Ok(())
    }
}

impl LayerChange {
    /// The parts of `layer` other than its name, content and plugin data,
    /// as changes: the `settings` of an [`Edit::AddLayer`] of a layer like it.
    pub fn settings_of(layer: &Layer) -> Vec<Self> {
        // Taken apart, so that a part added to `Layer` is added here too.
        let Layer {
            name: _,
            transform,
            visible,
            adjust,
            contact_shadows,
            relit,
            light_baked,
            capture,
            crop,
            removed: _,
            content,
            plugin_data: _,
        } = layer;
        let mut parts = vec![
            Self::Visible(*visible),
            Self::Transform(*transform),
            Self::Adjust(*adjust),
            Self::ContactShadows(*contact_shadows),
            Self::Relit(*relit),
        ];
        if matches!(content, LayerContent::Splats) {
            parts.push(Self::LightBaked(*light_baked));
            parts.push(Self::Crop(crop.clone()));
            parts.push(Self::Capture(capture.clone()));
        }
        parts
    }
}

fn scene_node(
    layer: &mut Layer,
    index: usize,
    node: usize,
) -> Result<&mut crate::mesh::MeshNode, EditError> {
    let LayerContent::Mesh(scene) = &mut layer.content else {
        return Err(EditError::NotMesh(index));
    };
    scene
        .nodes
        .get_mut(node)
        .ok_or(EditError::NoNode { layer: index, node })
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
mod tests {
    use std::collections::BTreeSet;

    use glam::{Quat, Vec3};

    use super::*;
    use crate::crop::CropShape;
    use crate::lattice::Interpolation;
    use crate::mesh::{Material, Mesh, Primitive};
    use crate::{History, assert_edit_undoes};

    fn cloud(n: usize, at: f32) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, 9);
        for i in 0..n {
            let f = i as f32;
            c.positions.push([at + f, 0.5 * f, -f]);
            c.scales.push([0.1f32.ln(), 0.2f32.ln(), 0.05f32.ln()]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(1.0);
            c.sh_dc.push([0.3, -0.2, 0.5]);
            c.sh_rest.extend((0..9).map(|k| k as f32 * 0.1));
        }
        c
    }

    /// A 3 × 3 grid of quads, two triangles each.
    fn grid() -> MeshScene {
        let mut positions = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                positions.push([x as f32, y as f32, 0.0]);
            }
        }
        let mut indices = Vec::new();
        for y in 0..3u32 {
            for x in 0..3u32 {
                let i = y * 4 + x;
                indices.extend([i, i + 1, i + 5, i, i + 5, i + 4]);
            }
        }
        let p = Primitive::new(positions, None, indices, Arc::new(Material::default()));
        MeshScene::single(Mesh::new("grid", vec![p]))
    }

    fn apply(
        h: &mut History,
        doc: &mut Document,
        name: &str,
        edit: Edit,
    ) -> Result<bool, EditError> {
        let named = Named::new(name, edit, doc);
        h.apply(doc, named)
    }

    /// Layers: 0 and 1 hold 40 and 20 splats, every third selected; 2 is
    /// the grid.
    fn doc() -> Document {
        let mut doc = Document::new(cloud(40, 0.0), "a");
        let h = &mut History::default();
        let add = Edit::AddLayer {
            name: "b".into(),
            content: NewLayer::Splats(cloud(20, 50.0)),
            settings: vec![],
            select: false,
        };
        apply(h, &mut doc, "Add", add).unwrap();
        let mesh = Edit::AddLayer {
            name: "m".into(),
            content: NewLayer::Mesh(grid()),
            settings: vec![],
            select: false,
        };
        apply(h, &mut doc, "Import", mesh).unwrap();
        // Every third splat, in both splat layers: a command, as edits
        // select in the active layer only.
        let some = SelectionChange::from_fn("Select", &doc, |i, _| i % 3 == 0);
        h.execute(&mut doc, Box::new(some.expect("selects")));
        doc
    }

    /// xorshift64*, enough for picking edits.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }

        fn chance(&mut self, one_in: usize) -> bool {
            self.below(one_in) == 0
        }

        fn unit(&mut self) -> f32 {
            (self.next() >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    const KINDS: [&str; 36] = [
        "Select",
        "SelectFaces",
        "SetStates",
        "SetFaceStates",
        "SplitOffFaces",
        "SetSplats",
        "MoveSelection",
        "AddLayer",
        "AddMeshLayer",
        "DuplicateLayer",
        "RemoveLayer",
        "MoveLayer",
        "MergeLayer",
        "ChangeLayer",
        "MoveScene",
        "SetUnits",
        "SetPluginData",
        "AddMeasurement",
        "ChangeMeasurement",
        "RemoveMeasurement",
        "AddView",
        "ChangeView",
        "RemoveView",
        "AddPath",
        "ChangePath",
        "RemovePath",
        "SetLighting",
        "SetEnvironment",
        "Paint",
        "PaintFaces",
        "MergeSplats",
        "Deform",
        "ApplyCrop",
        "ReduceSh",
        "RewriteSplats",
        "Batch",
    ];

    /// A change to the scene's lighting or environment map.
    fn lighting(rng: &mut Rng, kind: &str) -> Edit {
        if kind == "SetEnvironment" {
            let shade = rng.unit();
            let sky = || Arc::new(HdrImage::new("sky", 2, 1, vec![[shade; 3]; 2]));
            return Edit::SetEnvironment {
                environment: rng.chance(2).then(sky),
            };
        }
        Edit::SetLighting {
            lighting: LightingSettings {
                sun: rng.chance(2),
                exposure: rng.unit(),
                ..LightingSettings::default()
            },
        }
    }

    /// A view from a point to another (the same point now and then, which
    /// no edit keeps).
    fn saved_view(rng: &mut Rng) -> SavedView {
        let (same, visible, orthographic) = (rng.chance(8), rng.chance(2), rng.chance(2));
        let fov_y = 0.2 + rng.unit();
        let mut point = || glam::Vec3::new(rng.unit(), rng.unit(), rng.unit());
        let eye = point();
        let target = if same { eye } else { point() };
        SavedView {
            name: "v".into(),
            visible,
            pose: crate::saved_view::ViewPose {
                eye,
                target,
                fov_y,
                orthographic,
            },
        }
    }

    /// A path of one to three keys, at times that rise now and then not,
    /// and a duration now and then before its last key.
    fn camera_path(rng: &mut Rng) -> CameraPath {
        let count = 1 + rng.below(3);
        let mut time = 0.0;
        let keys: Vec<crate::camera_path::PathKey> = (0..count)
            .map(|_| {
                time += rng.unit() * 2.0 - 0.1;
                crate::camera_path::PathKey {
                    motion: [
                        crate::camera_path::KeyMotion::Smooth,
                        crate::camera_path::KeyMotion::Stop,
                        crate::camera_path::KeyMotion::Linear,
                    ][rng.below(3)],
                    ..crate::camera_path::PathKey::new(time, saved_view(rng).pose)
                }
            })
            .collect();
        let last = keys.last().map_or(0.0, |k| k.time);
        CameraPath {
            name: "p".into(),
            visible: rng.chance(2),
            duration: last + rng.unit() * 3.0 - 0.2,
            keys,
        }
    }

    /// A chain of two or three points, or a height above a level plane.
    fn measurement(rng: &mut Rng) -> Measurement {
        use crate::measure::MeasureKind;
        let distance = rng.chance(2);
        let mut point = || glam::Vec3::new(rng.unit(), rng.unit(), rng.unit());
        let kind = if distance {
            MeasureKind::Distance {
                points: vec![point(), point(), point()],
            }
        } else {
            MeasureKind::FromPlane {
                point: point(),
                normal: glam::Vec3::Y,
                targets: vec![point()],
            }
        };
        Measurement {
            name: "m".into(),
            visible: true,
            kind,
        }
    }

    fn mode(rng: &mut Rng) -> SelectionMode {
        [
            SelectionMode::Set,
            SelectionMode::Add,
            SelectionMode::Subtract,
            SelectionMode::Intersect,
        ][rng.below(4)]
    }

    fn change(rng: &mut Rng) -> StateChange {
        [
            StateChange::Delete,
            StateChange::Hide,
            StateChange::Unhide,
            StateChange::Lock,
            StateChange::Unlock,
        ][rng.below(5)]
    }

    fn splats(rng: &mut Rng, doc: &Document) -> Splats {
        let n = doc.splats().len();
        match rng.below(6) {
            0 => Splats::Indices((0..1 + rng.below(8)).map(|_| rng.below(n) as u32).collect()),
            1 => Splats::Mask(
                (0..n.div_ceil(32))
                    .map(|w| {
                        let word = rng.next() as u32;
                        let valid = n - w * 32;
                        if valid < 32 {
                            word & ((1 << valid) - 1)
                        } else {
                            word
                        }
                    })
                    .collect(),
            ),
            2 => Splats::All,
            3 => Splats::Selected,
            4 => Splats::Unselected,
            _ => Splats::Layer(rng.below(doc.layers().len())),
        }
    }

    fn faces(rng: &mut Rng, doc: &Document) -> Faces {
        match rng.below(5) {
            0 => {
                let placed = doc.placed_primitives();
                let mut hits = FaceHits::new();
                if !placed.is_empty() {
                    let p = &placed[rng.below(placed.len())];
                    let words = p.primitive.triangle_count().div_ceil(32);
                    hits.insert(p.key, (0..words).map(|_| rng.next() as u32).collect());
                }
                Faces::Hits(hits)
            }
            1 => Faces::All,
            2 => Faces::Selected,
            3 => Faces::Unselected,
            _ => Faces::Layer(rng.below(doc.layers().len())),
        }
    }

    fn bounds(doc: &Document) -> (Vec3, Vec3) {
        doc.splats()
            .positions
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), &p| {
                (lo.min(p.into()), hi.max(p.into()))
            })
    }

    fn layer_change(rng: &mut Rng, doc: &Document, layer: usize) -> LayerChange {
        let mesh = doc.layers()[layer].is_mesh();
        let (lo, hi) = bounds(doc);
        match (rng.below(5), mesh) {
            (0, _) => LayerChange::Name(format!("l{}", rng.below(100))),
            (1, _) => LayerChange::Visible(rng.chance(2)),
            (2, _) => LayerChange::Transform(Trs::from_matrix(Mat4::from_translation(Vec3::new(
                rng.unit(),
                0.0,
                1.0,
            )))),
            (3, _) => LayerChange::Relit(rng.chance(2)),
            (_, false) => LayerChange::Crop(Some(Crop::around(
                CropShape::Box,
                lo,
                lo.lerp(hi, 0.3 + 0.5 * rng.unit()),
            ))),
            (_, true) if rng.chance(2) => LayerChange::NodeVisible {
                node: 0,
                visible: rng.chance(2),
            },
            (_, true) => LayerChange::NodeTransform {
                node: 0,
                local: Mat4::from_rotation_z(rng.unit()),
            },
        }
    }

    /// A few groups of 1 to 3 splats not deleted yet, each first one moved
    /// a little, as one [`Edit::MergeSplats`].
    fn merge_splats(rng: &mut Rng, doc: &Document) -> Edit {
        let mut free = doc.indices_where(|i| !doc.states()[i].is_deleted());
        let mut splats = Vec::new();
        let mut sizes = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let size = (1 + rng.below(3)).min(free.len());
            if size == 0 {
                break;
            }
            for _ in 0..size {
                splats.push(free.swap_remove(rng.below(free.len())));
            }
            sizes.push(size as u32);
        }
        let mut firsts = Vec::new();
        let mut at = 0;
        for &s in &sizes {
            firsts.push(splats[at]);
            at += s as usize;
        }
        let mut merged = doc.splats().subset(&firsts);
        for p in &mut merged.positions {
            p[1] += rng.unit();
        }
        if rng.chance(2) {
            merged.sh_rest = Vec::new();
            merged.sh_rest_count = 0;
        }
        Edit::MergeSplats {
            weights: splats.iter().map(|_| 0.5 + rng.unit()).collect(),
            splats,
            sizes,
            merged,
        }
    }

    /// A few splats moved and recolored, some with their higher SH cut.
    fn set_splats(rng: &mut Rng, doc: &Document) -> Edit {
        let n = doc.splats().len();
        let splats: Vec<u32> = (0..1 + rng.below(6)).map(|_| rng.below(n) as u32).collect();
        let k = splats.len();
        let sh = rng.chance(2).then(|| vec![0.25; k * 9]);
        Edit::SetSplats {
            values: SplatValues {
                positions: Some((0..k).map(|_| [rng.unit(), 2.0, 0.0]).collect()),
                sh_dc: rng.chance(2).then(|| vec![[0.1, 0.2, 0.3]; k]),
                sh_rest: sh,
                sh_rest_count: 9,
                ..SplatValues::default()
            },
            splats,
        }
    }

    /// Random paint on one placed primitive's vertices.
    fn paint_faces(rng: &mut Rng, doc: &Document) -> Edit {
        let placed = doc.placed_primitives();
        let faces = placed
            .get(rng.below(placed.len().max(1)))
            .map(|p| FacePaint {
                key: p.key,
                weights: p.primitive.positions.iter().map(|_| rng.unit()).collect(),
                only: rng.chance(2).then(|| {
                    let words = p.primitive.triangle_count().div_ceil(32);
                    (0..words).map(|_| rng.next() as u32).collect()
                }),
            })
            .into_iter()
            .collect();
        Edit::PaintFaces {
            faces,
            paint: Paint::default(),
        }
    }

    /// An edit of the scene's measurements, saved views or camera paths, of
    /// `kind`.
    fn scene_object(rng: &mut Rng, doc: &Document, kind: &str) -> Edit {
        let measurements = doc.measurements().len().max(1);
        let views = doc.views().len().max(1);
        let paths = doc.paths().len().max(1);
        match kind {
            "AddMeasurement" => Edit::AddMeasurement {
                measurement: measurement(rng),
            },
            "ChangeMeasurement" => Edit::ChangeMeasurement {
                index: rng.below(measurements),
                measurement: measurement(rng),
            },
            "RemoveMeasurement" => Edit::RemoveMeasurement {
                index: rng.below(measurements),
            },
            "AddView" => Edit::AddView {
                view: saved_view(rng),
            },
            "ChangeView" => Edit::ChangeView {
                index: rng.below(views),
                view: saved_view(rng),
            },
            "RemoveView" => Edit::RemoveView {
                index: rng.below(views),
            },
            "AddPath" => Edit::AddPath {
                path: camera_path(rng),
            },
            "ChangePath" => Edit::ChangePath {
                index: rng.below(paths),
                path: camera_path(rng),
            },
            "RemovePath" => Edit::RemovePath {
                index: rng.below(paths),
            },
            _ => unreachable!("{kind} isn't a scene object's edit"),
        }
    }

    fn random_edit(rng: &mut Rng, doc: &Document, kind: &str) -> Edit {
        let layers = doc.layers().len();
        let layer = rng.below(layers);
        let n = doc.splats().len();
        match kind {
            "Select" => Edit::Select {
                splats: splats(rng, doc),
                mode: mode(rng),
            },
            "SelectFaces" => Edit::SelectFaces {
                faces: faces(rng, doc),
                mode: mode(rng),
            },
            "SetStates" => Edit::SetStates {
                splats: splats(rng, doc),
                change: change(rng),
            },
            "SetFaceStates" => Edit::SetFaceStates {
                faces: faces(rng, doc),
                change: change(rng),
            },
            "SplitOffFaces" => Edit::SplitOffFaces {
                faces: faces(rng, doc),
            },
            "SetSplats" => set_splats(rng, doc),
            "MoveSelection" => Edit::MoveSelection {
                delta: Mat4::from_rotation_translation(
                    Quat::from_rotation_y(rng.unit()),
                    Vec3::new(rng.unit(), 1.0, 0.0),
                ),
                soft: rng.chance(2).then_some(2.0),
            },
            "AddLayer" => Edit::AddLayer {
                name: "new".into(),
                content: NewLayer::Splats(cloud(1 + rng.below(6), 10.0 * rng.unit())),
                settings: vec![LayerChange::Transform(Trs::from_matrix(Mat4::from_scale(
                    Vec3::splat(2.0),
                )))],
                select: rng.chance(2),
            },
            "AddMeshLayer" => Edit::AddLayer {
                name: "mesh".into(),
                content: NewLayer::Mesh(grid()),
                settings: vec![],
                select: rng.chance(2),
            },
            "DuplicateLayer" => Edit::DuplicateLayer { layer },
            "RemoveLayer" => Edit::RemoveLayer { layer },
            "MoveLayer" => Edit::MoveLayer {
                layer,
                target: rng.below(layers),
                above: rng.chance(2),
            },
            "MergeLayer" => Edit::MergeLayer {
                src: layer,
                dst: rng.below(layers),
            },
            "ChangeLayer" => Edit::ChangeLayer {
                layer,
                change: layer_change(rng, doc, layer),
            },
            "MoveScene" => Edit::MoveScene {
                scene_move: SceneMove {
                    rotation: Quat::from_rotation_y(rng.unit()),
                    scale: 0.5 + rng.unit(),
                    translation: Vec3::new(0.0, rng.unit(), 0.0),
                },
            },
            "SetUnits" => Edit::SetUnits {
                per_meter: (!rng.chance(3)).then(|| 0.5 + rng.unit()),
            },
            "SetPluginData" => Edit::SetPluginData {
                key: "k".into(),
                layer: rng.chance(2).then_some(layer),
                value: (!rng.chance(3)).then(|| format!("v{}", rng.below(4))),
            },
            "AddMeasurement" | "ChangeMeasurement" | "RemoveMeasurement" | "AddView"
            | "ChangeView" | "RemoveView" | "AddPath" | "ChangePath" | "RemovePath" => {
                scene_object(rng, doc, kind)
            }
            "SetLighting" | "SetEnvironment" => lighting(rng, kind),
            "Paint" => {
                let count = 1 + rng.below(10);
                let mut splats: Vec<u32> = (0..count).map(|_| rng.below(n) as u32).collect();
                splats.sort_unstable();
                splats.dedup();
                let weights = splats.iter().map(|_| rng.unit()).collect();
                Edit::Paint {
                    splats,
                    weights,
                    paint: Paint::default(),
                }
            }
            "PaintFaces" => paint_faces(rng, doc),
            "MergeSplats" => merge_splats(rng, doc),
            "Deform" => {
                let (lo, hi) = bounds(doc);
                let mut lattice =
                    Lattice::around(lo, hi, Quat::IDENTITY, [2, 2, 2], Interpolation::Smooth);
                let corner = rng.below(lattice.points.len());
                lattice.points[corner] += Vec3::new(0.0, 1.0 + rng.unit(), 0.0);
                Edit::Deform { lattice }
            }
            "ApplyCrop" => {
                let crop = Edit::ChangeLayer {
                    layer,
                    change: layer_change(&mut Rng(4), doc, layer),
                };
                Edit::Batch(vec![crop, Edit::ApplyCrop { layer }])
            }
            "ReduceSh" => Edit::ReduceSh {
                layer,
                keep: rng.below(3) as u8,
            },
            "RewriteSplats" => match set_splats(rng, doc) {
                Edit::SetSplats { splats, values } => Edit::RewriteSplats { splats, values },
                _ => unreachable!("set_splats makes a SetSplats"),
            },
            _ => {
                let mut part = || {
                    let kind = KINDS[rng.below(KINDS.len() - 1)];
                    random_edit(rng, doc, kind)
                };
                let first = part();
                Edit::Batch(vec![first, part()])
            }
        }
    }

    /// Every kind of edit undoes and redoes cleanly, made on documents that
    /// earlier edits left: whatever an edit makes, and whatever came before.
    #[test]
    fn every_kind_of_edit_undoes_and_redoes() {
        let mut changed = BTreeSet::new();
        for seed in 1..=6u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut doc = doc();
            for step in 0..120 {
                let kind = KINDS[step % KINDS.len()];
                let edit = random_edit(&mut rng, &doc, kind);
                if assert_edit_undoes(&mut doc, edit) == Ok(true) {
                    changed.insert(kind);
                }
            }
        }
        let missing: Vec<_> = KINDS.iter().filter(|k| !changed.contains(*k)).collect();
        assert!(missing.is_empty(), "never changed anything: {missing:?}");
    }

    #[test]
    fn a_scene_move_takes_the_measurements_along() {
        use crate::measure::MeasureKind;
        let mut doc = Document::new(cloud(4, 0.0), "a");
        let h = &mut History::default();
        let kept = Measurement {
            name: "m".into(),
            visible: true,
            kind: MeasureKind::Distance {
                points: vec![glam::Vec3::ZERO, glam::Vec3::X],
            },
        };
        apply(
            h,
            &mut doc,
            "Keep",
            Edit::AddMeasurement {
                measurement: kept.clone(),
            },
        )
        .unwrap();
        let scene_move = SceneMove::scale_about(glam::Vec3::ZERO, 2.0);
        apply(h, &mut doc, "Scale", Edit::MoveScene { scene_move }).unwrap();
        assert_eq!(doc.measurements()[0].length(), 2.0);
        h.undo(&mut doc);
        assert_eq!(doc.measurements(), [kept]);
        h.undo(&mut doc);
        assert!(doc.measurements().is_empty());
        let gone = Edit::ChangeMeasurement {
            index: 0,
            measurement: one_point(),
        };
        assert!(apply(h, &mut doc, "Change", gone).is_err());
    }

    /// A measurement no edit keeps: one point.
    fn one_point() -> Measurement {
        Measurement {
            name: "bad".into(),
            visible: true,
            kind: crate::measure::MeasureKind::Distance {
                points: vec![glam::Vec3::ZERO],
            },
        }
    }

    #[test]
    fn a_crop_deselects_what_it_cuts_away() {
        let mut doc = Document::new(cloud(40, 0.0), "a");
        let h = &mut History::default();
        let all = Edit::Select {
            splats: Splats::All,
            mode: SelectionMode::Set,
        };
        apply(h, &mut doc, "Select All", all).unwrap();
        // Keeping splats 0 to 20 (at (i, i / 2, -i)), with some room.
        let (lo, hi) = (
            glam::Vec3::new(-0.5, -0.5, -20.5),
            glam::Vec3::new(20.5, 10.5, 0.5),
        );
        let mut crop = Crop::around(crate::crop::CropShape::Box, lo, hi);
        let change = LayerChange::Crop(Some(crop.clone()));
        apply(h, &mut doc, "Crop", Edit::ChangeLayer { layer: 0, change }).unwrap();
        let kept = (0..40).filter(|&i| doc.is_kept(i)).count();
        assert_eq!(kept, 21);
        assert_eq!(doc.selected_count(), 21);
        // Without the crop, the splats it cut are back unselected.
        crop.volumes[0].enabled = false;
        let change = LayerChange::Crop(Some(crop));
        apply(h, &mut doc, "Off", Edit::ChangeLayer { layer: 0, change }).unwrap();
        assert_eq!(doc.selected_count(), kept);
        h.undo(&mut doc);
        h.undo(&mut doc);
        assert_eq!(doc.selected_count(), 40);
    }

    #[test]
    fn set_wide_kinds_are_the_active_layers() {
        let mut doc = doc();
        doc.set_active_layer(1);
        let h = &mut History::default();
        let hidden = |doc: &Document, layer: u16| {
            (0..doc.len())
                .filter(|&i| doc.layer_of()[i] == layer && doc.states()[i].is_hidden())
                .count()
        };
        let states = |splats, change| Edit::SetStates { splats, change };
        let hide = states(Splats::Unselected, StateChange::Hide);
        apply(h, &mut doc, "Hide Unselected", hide).unwrap();
        // Layer 1's splats are 40 to 59; every third one is selected.
        let selected = (40..60).filter(|i| i % 3 == 0).count();
        assert_eq!((hidden(&doc, 0), hidden(&doc, 1)), (0, 20 - selected));
        let hide_a = states(Splats::Layer(0), StateChange::Hide);
        apply(h, &mut doc, "Hide", hide_a).unwrap();
        let unhide = states(Splats::All, StateChange::Unhide);
        apply(h, &mut doc, "Unhide All", unhide).unwrap();
        assert_eq!((hidden(&doc, 0), hidden(&doc, 1)), (40, 0));

        // The mesh layer's faces only while it's active.
        let hide_faces = || Edit::SetFaceStates {
            faces: Faces::All,
            change: StateChange::Hide,
        };
        assert_eq!(apply(h, &mut doc, "Hide", hide_faces()), Ok(false));
        doc.set_active_layer(2);
        assert_eq!(apply(h, &mut doc, "Hide", hide_faces()), Ok(true));
        assert!(doc.face_counts().hidden > 0);
    }

    #[test]
    fn an_edit_that_changes_nothing_adds_no_step() {
        let mut doc = doc();
        doc.set_active_layer(0);
        let h = &mut History::default();
        let all = || Edit::Select {
            splats: Splats::All,
            mode: SelectionMode::Set,
        };
        assert_eq!(apply(h, &mut doc, "Select All", all()), Ok(true));
        assert_eq!(apply(h, &mut doc, "Select All", all()), Ok(false));
        // Splats' values set to what they are, in a document with SH.
        assert!(doc.splats().sh_rest_count > 0);
        let same = Edit::SetSplats {
            splats: vec![0, 1],
            values: SplatValues {
                opacities: Some(doc.splats().opacities[..2].to_vec()),
                ..SplatValues::default()
            },
        };
        assert_eq!(apply(h, &mut doc, "Set", same), Ok(false));
        assert_eq!(h.done_names().count(), 1);
    }

    #[test]
    fn set_splats_sets_the_selectable_ones_the_last_values_named_winning() {
        let mut doc = doc();
        let h = &mut History::default();
        let hide = Edit::SetStates {
            splats: Splats::Indices(vec![1]),
            change: StateChange::Hide,
        };
        apply(h, &mut doc, "Hide", hide).unwrap();
        let set = |splats: Vec<u32>, values| Edit::SetSplats { splats, values };
        let values = SplatValues {
            positions: Some(vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]]),
            rotations: Some(vec![[2.0, 0.0, 0.0, 0.0]; 3]),
            // Three bands for a document with one: cut to the first.
            sh_rest: Some((0..72).map(|k| k as f32).collect()),
            sh_rest_count: 24,
            ..SplatValues::default()
        };
        let before = doc.splats().clone();
        let edit = set(vec![0, 1, 0], values.clone());
        assert_eq!(apply(h, &mut doc, "Set", edit), Ok(true));
        let cloud = doc.splats();
        assert_eq!(cloud.positions[0], [7.0, 8.0, 9.0], "the later values");
        assert_eq!(cloud.rotations[0], [1.0, 0.0, 0.0, 0.0], "normalized");
        assert_eq!(cloud.positions[1], before.positions[1], "hidden: kept");
        let rest = &cloud.sh_rest[..9];
        assert_eq!(rest, [48.0, 49.0, 50.0, 56.0, 57.0, 58.0, 64.0, 65.0, 66.0]);
        assert_eq!(cloud.scales[0], before.scales[0], "not given: kept");

        let short = SplatValues {
            opacities: Some(vec![0.0]),
            ..SplatValues::default()
        };
        assert!(matches!(
            apply(h, &mut doc, "Set", set(vec![2, 3], short)),
            Err(EditError::Invalid(_))
        ));
        let zero = SplatValues {
            rotations: Some(vec![[0.0; 4]]),
            ..SplatValues::default()
        };
        assert!(apply(h, &mut doc, "Set", set(vec![2], zero)).is_err());
        let past = set(vec![u32::MAX], SplatValues::default());
        assert_eq!(
            apply(h, &mut doc, "Set", past),
            Err(EditError::NoSplat(u32::MAX))
        );
        let hidden = SplatValues {
            opacities: Some(vec![0.0]),
            ..SplatValues::default()
        };
        assert_eq!(apply(h, &mut doc, "Set", set(vec![1], hidden)), Ok(false));
    }

    #[test]
    fn a_batch_is_one_step_whose_parts_see_the_ones_before() {
        let mut doc = doc();
        let h = &mut History::default();
        let next = doc.layers().len();
        let batch = Edit::Batch(vec![
            Edit::AddLayer {
                name: "new".into(),
                content: NewLayer::Splats(cloud(3, 0.0)),
                settings: vec![],
                select: false,
            },
            Edit::ChangeLayer {
                layer: next,
                change: LayerChange::Name("renamed".into()),
            },
        ]);
        assert_eq!(apply(h, &mut doc, "Paste", batch), Ok(true));
        assert_eq!(doc.layers()[next].name, "renamed");
        assert_eq!(h.undo_name(), Some("Paste"));
        h.undo(&mut doc);
        assert_eq!(doc.layers().len(), next);
    }

    #[test]
    fn a_part_that_fails_leaves_nothing_of_the_batch() {
        let mut doc = doc();
        let h = &mut History::default();
        let selected = doc.selected_indices();
        let batch = Edit::Batch(vec![
            Edit::Select {
                splats: Splats::All,
                mode: SelectionMode::Set,
            },
            Edit::RemoveLayer { layer: 99 },
        ]);
        assert_eq!(apply(h, &mut doc, "t", batch), Err(EditError::NoLayer(99)));
        assert_eq!(doc.selected_indices(), selected);
        assert_eq!(h.done_names().count(), 0);
    }

    #[test]
    fn an_edit_naming_what_an_undo_took_away_since_is_refused() {
        let mut doc = doc();
        let h = &mut History::default();
        let added = doc.layers().len();
        let add = |name: &str| Edit::AddLayer {
            name: name.into(),
            content: NewLayer::Splats(cloud(3, 0.0)),
            settings: vec![],
            select: false,
        };
        apply(h, &mut doc, "Add", add("first")).unwrap();
        let hide = |layer| Edit::ChangeLayer {
            layer,
            change: LayerChange::Visible(false),
        };
        // Both made while layer \`added\` is "first".
        let stale = Named::new("Hide", hide(added), &doc);
        let still_fine = Named::new("Hide", hide(0), &doc);
        h.undo(&mut doc);
        apply(h, &mut doc, "Add", add("second")).unwrap();
        assert_eq!(doc.layers()[added].name, "second");
        assert_eq!(h.apply(&mut doc, stale), Err(EditError::Stale));
        assert!(doc.layers()[added].visible);
        assert_eq!(h.apply(&mut doc, still_fine), Ok(true));
        // Made after the undo, it names "second".
        assert_eq!(apply(h, &mut doc, "Hide", hide(added)), Ok(true));
    }

    #[test]
    fn an_edit_for_another_document_is_refused() {
        let other = doc();
        let mut doc = doc();
        let named = Named::new("Hide", Edit::RemoveLayer { layer: 0 }, &other);
        let h = &mut History::default();
        assert_eq!(h.apply(&mut doc, named), Err(EditError::OtherDocument));
    }

    #[test]
    fn an_edit_is_named_in_the_history_as_asked() {
        let mut doc = doc();
        let h = &mut History::default();
        apply(h, &mut doc, "Throw Away", Edit::RemoveLayer { layer: 1 }).unwrap();
        assert_eq!(h.undo_name(), Some("Throw Away"));
    }

    /// The edits that replace the editing menu's commands do what they do.
    /// Checks that `edit` does to a document with some splats and faces
    /// selected, hidden and locked, and layer `active` active, what the
    /// command `command` makes does.
    fn same(active: usize, edit: Edit, command: &dyn Fn(&Document) -> Option<Box<dyn Command>>) {
        let (mut a, mut b) = (doc(), doc());
        // Some faces selected, some hidden: faces 0 to 5, then 2 and 3.
        for d in [&mut a, &mut b] {
            let key = d.placed_primitives()[0].key;
            let select = |bits| Edit::SelectFaces {
                faces: Faces::Hits(FaceHits::from([(key, vec![bits])])),
                mode: SelectionMode::Set,
            };
            let h = &mut History::default();
            apply(h, d, "t", select(0b1100)).unwrap();
            apply(
                h,
                d,
                "t",
                Edit::SetFaceStates {
                    faces: Faces::Selected,
                    change: StateChange::Hide,
                },
            )
            .unwrap();
            // Face 0 and splat 0 locked, for the unlocking edits.
            let lock = StateChange::Lock;
            let face = Faces::Hits(FaceHits::from([(key, vec![1])]));
            apply(
                h,
                d,
                "t",
                Edit::SetFaceStates {
                    faces: face,
                    change: lock,
                },
            )
            .unwrap();
            let splat = Splats::Indices(vec![0]);
            apply(
                h,
                d,
                "t",
                Edit::SetStates {
                    splats: splat,
                    change: lock,
                },
            )
            .unwrap();
            apply(h, d, "t", select(0b11_0011)).unwrap();
            d.set_active_layer(active);
        }
        let shown = format!("{edit:?}");
        assert!(
            apply(&mut History::default(), &mut a, "t", edit).unwrap(),
            "{shown}"
        );
        command(&b).expect("changes something").apply(&mut b);
        assert_eq!(a.states(), b.states(), "{shown}");
        // Meshes get new ids in each document: compare what they hold.
        let layers = |d: &Document| {
            d.layers()
                .iter()
                .map(|l| {
                    let triangles: usize = l.mesh_scene().map_or(0, |s| {
                        s.nodes
                            .iter()
                            .filter_map(|n| n.mesh.as_ref())
                            .flat_map(|m| &m.primitives)
                            .map(Primitive::triangle_count)
                            .sum()
                    });
                    (l.name.clone(), l.visible, l.removed, triangles)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(layers(&a), layers(&b), "{shown}");
        let faces = |d: &Document| {
            [FaceFlag::Selected, FaceFlag::Hidden].map(|f| {
                d.flagged_faces(f)
                    .iter()
                    .map(|(_, b)| b.count())
                    .sum::<usize>()
            })
        };
        assert_eq!(faces(&a), faces(&b), "{shown}");
    }

    #[test]
    fn splat_edits_do_what_the_commands_they_replace_do() {
        // In the active layer, 0: the other one's selection is cleared by
        // `Set` and kept otherwise.
        let select = |splats, mode| Edit::Select { splats, mode };
        same(0, select(Splats::All, SelectionMode::Set), &|d| {
            boxed(SelectionChange::from_fn("t", d, |i, _| {
                d.layer_of()[i] == 0
            }))
        });
        same(0, select(Splats::All, SelectionMode::Subtract), &|d| {
            boxed(SelectionChange::from_fn("t", d, |i, s| {
                s && d.layer_of()[i] != 0
            }))
        });
        same(0, select(Splats::Unselected, SelectionMode::Set), &|d| {
            boxed(SelectionChange::from_fn("t", d, |i, s| {
                d.layer_of()[i] == 0 && !s
            }))
        });
        same(1, select(Splats::Layer(1), SelectionMode::Add), &|d| {
            boxed(SelectionChange::from_fn("t", d, |i, s| {
                s || d.layer_of()[i] == 1
            }))
        });
    }

    #[test]
    fn a_mask_within_leaves_out_splats_past_the_end() {
        let within = |words, len| match Splats::mask_within(words, len) {
            Splats::Mask(words) => words,
            other => panic!("{other:?}"),
        };
        assert_eq!(within(vec![u32::MAX; 3], 40), [u32::MAX, 0xff]);
        assert_eq!(within(vec![7], 64), [7]);
        assert_eq!(within(vec![u32::MAX; 2], 32), [u32::MAX]);
    }

    #[test]
    fn a_layer_added_with_all_its_parts_is_like_it() {
        let mut doc = doc();
        let h = &mut History::default();
        let scene = grid();
        let like = Layer {
            transform: Trs {
                translation: Vec3::X,
                ..Trs::IDENTITY
            },
            visible: false,
            relit: false,
            ..Layer::mesh("m", scene.clone())
        };
        let add = Edit::AddLayer {
            name: "m".into(),
            content: NewLayer::Mesh(scene),
            settings: LayerChange::settings_of(&like),
            select: false,
        };
        apply(h, &mut doc, "Add", add).unwrap();
        assert_eq!(doc.layers().last(), Some(&like));
    }

    #[test]
    fn a_mesh_added_selected_comes_with_its_faces_selected() {
        let mut doc = doc();
        let h = &mut History::default();
        let before = doc.selected_face_count();
        let add = Edit::AddLayer {
            name: "m".into(),
            content: NewLayer::Mesh(grid()),
            settings: vec![],
            select: true,
        };
        apply(h, &mut doc, "Paste", add).unwrap();
        assert_eq!(doc.selected_face_count(), before + 18);
        assert_eq!(h.done_names().count(), 1);
    }
}
