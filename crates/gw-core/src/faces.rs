//! Selected, hidden and locked faces of mesh layers: the mesh counterpart of
//! the splats' state flags, so the same tools and modes select triangles too.
//!
//! Meshes are shared and never changed in place, so the flags live next to
//! them, in [`Snapshot::faces`]: a bitset per flag and primitive as a node of
//! a layer places it ([`PlacedPrimitive`]; a mesh two nodes use is selected
//! in each on its own). Edits that change geometry make new primitives, which
//! start unselected (hidden and locked faces they keep carry their flags
//! over); the old entries stay, so undoing the edit brings their flags back.
//!
//! As with splats, hidden faces aren't drawn, and neither hidden nor locked
//! ones can be selected (so no edit touches them).
//!
//! Which faces a selection hits is worked out on the CPU ([`FaceStroke`]).

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat3, Mat4, Vec2, Vec3};

use crate::mesh::{Id, Mesh, MeshScene, Primitive};
use crate::selection::rasterize_polygon;
use crate::soft::SoftField;
use crate::{
    AddLayer, Batch, Command, DepthLimit, Document, Layer, LayerContent, SelectionMode,
    SelectionShape, SetLayer, Snapshot,
};
use rayon::prelude::*;

mod parts;
pub(crate) use parts::triangles_where;
pub use parts::{FaceMove, PreviewParts, Triangles};

/// A primitive where a node of a mesh layer places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlacedPrimitive {
    pub layer: usize,
    pub node: usize,
    pub primitive: Id,
}

/// One placed primitive's triangles with a flag: bit `t % 32` of word
/// `t / 32` is set if triangle `t` has it.
#[derive(Debug, PartialEq)]
pub struct FaceBits {
    /// New for every set, so a renderer can cache what it makes of one.
    pub id: Id,
    pub words: Vec<u32>,
}

impl FaceBits {
    fn new(words: Vec<u32>) -> Self {
        Self {
            id: Id::new(),
            words,
        }
    }

    pub fn contains(&self, triangle: usize) -> bool {
        bit(&self.words, triangle)
    }

    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }
}

/// A per-face state, like the splats' [`crate::SplatState`] flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceFlag {
    Selected,
    /// Not drawn, and can't be selected.
    Hidden,
    /// Drawn, but can't be selected.
    Locked,
}

/// The triangles of every mesh layer that have one flag (see the module
/// documentation).
#[derive(Clone, Debug, Default)]
pub struct FaceSet {
    sets: HashMap<PlacedPrimitive, Arc<FaceBits>>,
}

impl FaceSet {
    /// The flagged triangles of `key`, if it has any (whether or not a
    /// layer still places it).
    pub fn get(&self, key: &PlacedPrimitive) -> Option<&Arc<FaceBits>> {
        self.sets.get(key)
    }

    /// Every placed primitive with a set, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (&PlacedPrimitive, &Arc<FaceBits>)> {
        self.sets.iter()
    }

    /// The flags of `key`'s `triangles` triangles as words, all clear if
    /// it has none.
    pub(crate) fn words(&self, key: &PlacedPrimitive, triangles: usize) -> Vec<u32> {
        let mut words = self.get(key).map_or_else(Vec::new, |b| b.words.clone());
        words.resize(triangles.div_ceil(32), 0);
        words
    }

    fn replace(
        &mut self,
        key: PlacedPrimitive,
        bits: Option<Arc<FaceBits>>,
    ) -> Option<Arc<FaceBits>> {
        match bits {
            Some(bits) => self.sets.insert(key, bits),
            None => self.sets.remove(&key),
        }
    }
}

/// The flags of every mesh layer's faces, a [`FaceSet`] each.
#[derive(Clone, Debug, Default)]
pub struct FaceStates {
    pub selected: FaceSet,
    pub hidden: FaceSet,
    pub locked: FaceSet,
}

impl FaceStates {
    pub fn get(&self, flag: FaceFlag) -> &FaceSet {
        match flag {
            FaceFlag::Selected => &self.selected,
            FaceFlag::Hidden => &self.hidden,
            FaceFlag::Locked => &self.locked,
        }
    }

    /// Gives `key` the `flag` bits `words` (one per triangle, as in
    /// [`FaceBits::words`]), or none if all are clear. For building a
    /// document's flags, as a project is read: edits go through
    /// [`Edit`](crate::Edit)s, for undo.
    pub fn set(&mut self, flag: FaceFlag, key: PlacedPrimitive, words: Vec<u32>) {
        let bits = words
            .iter()
            .any(|&w| w != 0)
            .then(|| Arc::new(FaceBits::new(words)));
        self.get_mut(flag).replace(key, bits);
    }

    fn get_mut(&mut self, flag: FaceFlag) -> &mut FaceSet {
        match flag {
            FaceFlag::Selected => &mut self.selected,
            FaceFlag::Hidden => &mut self.hidden,
            FaceFlag::Locked => &mut self.locked,
        }
    }

    /// `key`'s hidden or locked faces (which can't be selected) as words;
    /// `None` if it has none.
    pub fn blocked(&self, key: &PlacedPrimitive) -> Option<Vec<u32>> {
        let (hidden, locked) = (self.hidden.get(key), self.locked.get(key));
        if hidden.is_none() && locked.is_none() {
            return None;
        }
        // A `fn` rather than a closure: its signature ties the returned
        // slice's lifetime to the argument's, which closures can't spell.
        fn words(b: Option<&Arc<FaceBits>>) -> &[u32] {
            b.map_or(&[], |b| &b.words)
        }
        let (h, l) = (words(hidden), words(locked));
        Some(
            (0..h.len().max(l.len()))
                .map(|i| h.get(i).copied().unwrap_or(0) | l.get(i).copied().unwrap_or(0))
                .collect(),
        )
    }
}

/// Face counts by flag (see [`Snapshot::face_counts`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceCounts {
    pub selected: usize,
    pub hidden: usize,
    pub locked: usize,
}

/// The faces of a placed primitive left to draw while some are hidden.
#[derive(Clone, Debug)]
pub struct DrawnFaces {
    pub key: PlacedPrimitive,
    /// The hidden set's [`FaceBits::id`]: new whenever it changes.
    pub id: Id,
    /// The shown triangles' vertex indices into the primitive (empty if
    /// all are hidden).
    pub indices: Vec<u32>,
}

/// A primitive as a layer places it, see [`Snapshot::placed_primitives`].
#[derive(Clone, Copy)]
pub struct Placed<'a> {
    pub key: PlacedPrimitive,
    pub primitive: &'a Primitive,
    /// Its local-to-world transform: the layer's and the nodes'.
    pub matrix: Mat4,
}

impl Snapshot {
    /// The primitives of the visible nodes of shown mesh layers: the faces
    /// that can be selected.
    pub fn placed_primitives(&self) -> Vec<Placed<'_>> {
        let mut out = Vec::new();
        for (layer, l) in self.layers().iter().enumerate() {
            let Some(scene) = l.mesh_scene().filter(|_| l.is_shown()) else {
                continue;
            };
            let model = self.layer_matrix(layer);
            for (node, (n, r)) in scene.nodes.iter().zip(scene.resolve()).enumerate() {
                let Some(mesh) = n.mesh.as_ref().filter(|_| r.visible) else {
                    continue;
                };
                for p in &mesh.primitives {
                    out.push(Placed {
                        key: PlacedPrimitive {
                            layer,
                            node,
                            primitive: p.id,
                        },
                        primitive: p,
                        matrix: model * r.matrix,
                    });
                }
            }
        }
        out
    }

    /// The placed primitives with selected faces, and their selection.
    pub fn selected_faces(&self) -> Vec<(Placed<'_>, &Arc<FaceBits>)> {
        self.flagged_faces(FaceFlag::Selected)
    }

    /// The placed primitives with faces flagged `flag`, and those faces.
    pub fn flagged_faces(&self, flag: FaceFlag) -> Vec<(Placed<'_>, &Arc<FaceBits>)> {
        let set = self.faces().get(flag);
        self.placed_primitives()
            .into_iter()
            .filter_map(|p| Some((p, set.get(&p.key)?)))
            .collect()
    }

    pub fn selected_face_count(&self) -> usize {
        self.selected_faces().iter().map(|(_, b)| b.count()).sum()
    }

    /// Placed faces counted by flag.
    pub fn face_counts(&self) -> FaceCounts {
        let count = |flag| {
            self.flagged_faces(flag)
                .iter()
                .map(|(_, b)| b.count())
                .sum()
        };
        FaceCounts {
            selected: count(FaceFlag::Selected),
            hidden: count(FaceFlag::Hidden),
            locked: count(FaceFlag::Locked),
        }
    }

    /// The faces left to draw of each placed primitive with hidden faces.
    pub fn drawn_faces(&self) -> Vec<DrawnFaces> {
        self.flagged_faces(FaceFlag::Hidden)
            .into_iter()
            .map(|(placed, hidden)| {
                let shown: Vec<u32> = hidden.words.iter().map(|w| !w).collect();
                DrawnFaces {
                    key: placed.key,
                    id: hidden.id,
                    indices: marked_indices(placed.primitive, &shown),
                }
            })
            .collect()
    }

    /// Mesh layer `layer`'s scene without its hidden faces (as drawn and
    /// exported); the scene itself if none are hidden.
    pub fn scene_as_shown(&self, layer: usize) -> Option<std::borrow::Cow<'_, MeshScene>> {
        let scene = self.layers().get(layer)?.mesh_scene()?;
        let hidden: HashMap<(usize, Id), &FaceBits> = self
            .flagged_faces(FaceFlag::Hidden)
            .into_iter()
            .filter(|(p, _)| p.key.layer == layer)
            .map(|(p, bits)| ((p.key.node, p.key.primitive), bits.as_ref()))
            .collect();
        if hidden.is_empty() {
            return Some(std::borrow::Cow::Borrowed(scene));
        }
        let mut out = scene.clone();
        for (n, node) in scene.nodes.iter().enumerate() {
            let Some(mesh) = &node.mesh else {
                continue;
            };
            if !mesh
                .primitives
                .iter()
                .any(|p| hidden.contains_key(&(n, p.id)))
            {
                continue;
            }
            let primitives: Vec<Primitive> = mesh
                .primitives
                .iter()
                .filter_map(|p| match hidden.get(&(n, p.id)) {
                    Some(bits) => {
                        let shown: Vec<bool> =
                            (0..p.triangle_count()).map(|t| !bits.contains(t)).collect();
                        p.subset(&shown)
                    }
                    None => Some(p.clone()),
                })
                .collect();
            out.nodes[n].mesh = (!primitives.is_empty())
                .then(|| Arc::new(Mesh::new(mesh.name.clone(), primitives)));
        }
        Some(std::borrow::Cow::Owned(out))
    }
}

/// Hit triangles per placed primitive, as bitsets like [`FaceBits::words`].
pub type FaceHits = HashMap<PlacedPrimitive, Vec<u32>>;

/// Changes which faces have a flag. Swapping is its own inverse, so apply
/// and revert are the same operation.
pub(crate) struct FaceChange {
    name: String,
    flag: FaceFlag,
    changes: Vec<(PlacedPrimitive, Option<Arc<FaceBits>>)>,
}

impl FaceChange {
    /// Gives each placed primitive the `flag` bits `new_words(placed, old)`
    /// makes of its current ones (one bit per triangle, as in
    /// [`FaceBits::words`]). Returns `None` if nothing changes.
    pub fn from_fn(
        name: impl Into<String>,
        doc: &Document,
        flag: FaceFlag,
        new_words: impl Fn(&Placed<'_>, &[u32]) -> Vec<u32>,
    ) -> Option<Self> {
        let mut changes = Vec::new();
        let set = doc.faces().get(flag);
        for placed in doc.placed_primitives() {
            let triangles = placed.primitive.triangle_count();
            let none = vec![0; triangles.div_ceil(32)];
            let old = set.get(&placed.key).map_or(&none, |b| &b.words);
            let mut words = new_words(&placed, old);
            words.resize(none.len(), 0);
            if triangles % 32 != 0
                && let Some(last) = words.last_mut()
            {
                *last &= (1 << (triangles % 32)) - 1;
            }
            if words != *old {
                let bits = words.iter().any(|&w| w != 0);
                changes.push((placed.key, bits.then(|| Arc::new(FaceBits::new(words)))));
            }
        }
        (!changes.is_empty()).then(|| Self {
            name: name.into(),
            flag,
            changes,
        })
    }

    /// Gives primitives no layer places yet (made by the same edit) these
    /// `flag` bits; `None` if none are set.
    fn new_primitives(
        name: impl Into<String>,
        flag: FaceFlag,
        entries: impl IntoIterator<Item = (PlacedPrimitive, Vec<u32>)>,
    ) -> Option<Self> {
        let changes: Vec<_> = entries
            .into_iter()
            .filter(|(_, words)| words.iter().any(|&w| w != 0))
            .map(|(key, words)| (key, Some(Arc::new(FaceBits::new(words)))))
            .collect();
        (!changes.is_empty()).then(|| Self {
            name: name.into(),
            flag,
            changes,
        })
    }

    /// Changes the selection to `new_words(placed, old)`, except of hidden
    /// and locked faces, which keep theirs.
    pub(crate) fn select(
        name: impl Into<String>,
        doc: &Document,
        new_words: impl Fn(&Placed<'_>, &[u32]) -> Vec<u32>,
    ) -> Option<Self> {
        Self::from_fn(name, doc, FaceFlag::Selected, |placed, old| {
            let mut words = new_words(placed, old);
            if let Some(blocked) = doc.faces().blocked(&placed.key) {
                for (i, w) in words.iter_mut().enumerate() {
                    let b = blocked.get(i).copied().unwrap_or(0);
                    let o = old.get(i).copied().unwrap_or(0);
                    *w = (*w & !b) | (o & b);
                }
            }
            words
        })
    }

    /// Combines `hits` with the current selection using `mode`.
    #[cfg(test)]
    pub fn from_hits(
        name: impl Into<String>,
        doc: &Document,
        hits: &FaceHits,
        mode: SelectionMode,
    ) -> Option<Self> {
        Self::select(name, doc, |placed, old| {
            let hit = hits.get(&placed.key);
            old.iter()
                .enumerate()
                .map(|(i, &s)| mode.combine_bits(s, hit.and_then(|h| h.get(i)).map_or(0, |&h| h)))
                .collect()
        })
    }

    #[cfg(test)]
    pub fn select_all(doc: &Document) -> Option<Self> {
        Self::select("Select All", doc, |_, old| vec![!0; old.len()])
    }

    #[cfg(test)]
    pub fn select_none(doc: &Document) -> Option<Self> {
        Self::select("Select None", doc, |_, old| vec![0; old.len()])
    }

    #[cfg(test)]
    pub fn invert(doc: &Document) -> Option<Self> {
        Self::select("Invert Selection", doc, |_, old| {
            old.iter().map(|w| !w).collect()
        })
    }

    /// Clears `flag` (hidden or locked) on every face that has it.
    #[cfg(test)]
    fn clear_all(name: &str, doc: &Document, flag: FaceFlag) -> Option<Self> {
        Self::from_fn(name, doc, flag, |_, old| vec![0; old.len()])
    }

    fn swap(&mut self, doc: &mut Document) {
        let set = doc.faces_mut().get_mut(self.flag);
        for (key, bits) in &mut self.changes {
            *bits = set.replace(*key, bits.take());
        }
    }
}

impl Command for FaceChange {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.swap(doc);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.swap(doc);
    }
}

/// Flags `flag` (hidden or locked) on the selected faces, or with
/// `unselected` on the selectable ones that aren't selected, and deselects
/// them; `None` if there are none.
#[cfg(test)]
fn flag_faces(name: &str, doc: &Document, flag: FaceFlag, unselected: bool) -> Option<Batch> {
    flag_faces_where(name, doc, flag, |p| {
        let selected = doc
            .faces()
            .selected
            .words(&p.key, p.primitive.triangle_count());
        if unselected {
            selected.iter().map(|w| !w).collect()
        } else {
            selected
        }
    })
}

/// Flags `flag` (hidden or locked) on the selectable faces among those
/// `target` gives for each placed primitive (bits as in
/// [`FaceBits::words`]), and deselects them; `None` if there are none.
pub(crate) fn flag_faces_where(
    name: &str,
    doc: &Document,
    flag: FaceFlag,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
) -> Option<Batch> {
    let targets = selectable_targets(doc, target);
    if targets.is_empty() {
        return None;
    }
    let target = |p: &Placed<'_>| targets.get(&p.key);
    let commands: Vec<Box<dyn Command>> = [
        FaceChange::from_fn(name, doc, flag, |p, old| match target(p) {
            Some(t) => old.iter().zip(t).map(|(o, t)| o | t).collect(),
            None => old.to_vec(),
        }),
        FaceChange::from_fn(name, doc, FaceFlag::Selected, |p, old| match target(p) {
            Some(t) => old.iter().zip(t).map(|(o, t)| o & !t).collect(),
            None => old.to_vec(),
        }),
    ]
    .into_iter()
    .flatten()
    .map(|c| Box::new(c) as Box<dyn Command>)
    .collect();
    Some(Batch {
        name: name.into(),
        commands,
    })
}

/// The faces `target` gives for each placed primitive that aren't hidden or
/// locked, cut to its triangles: only primitives with some.
fn selectable_targets(
    doc: &Document,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
) -> HashMap<PlacedPrimitive, Vec<u32>> {
    doc.placed_primitives()
        .iter()
        .map(|p| {
            let triangles = p.primitive.triangle_count();
            let blocked = doc.faces().blocked(&p.key).unwrap_or_default();
            let mut words = target(p);
            words.resize(triangles.div_ceil(32), 0);
            for (i, w) in words.iter_mut().enumerate() {
                *w &= !blocked.get(i).copied().unwrap_or(0);
            }
            if triangles % 32 != 0
                && let Some(last) = words.last_mut()
            {
                *last &= (1 << (triangles % 32)) - 1;
            }
            (p.key, words)
        })
        .filter(|(_, words)| words.iter().any(|&w| w != 0))
        .collect()
}

/// Clears `flag` (hidden or locked) on the faces `target` gives for each
/// placed primitive; `None` if none has it.
pub(crate) fn clear_faces_where(
    name: &str,
    doc: &Document,
    flag: FaceFlag,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
) -> Option<FaceChange> {
    FaceChange::from_fn(name, doc, flag, |p, old| {
        let t = target(p);
        old.iter()
            .enumerate()
            .map(|(i, &o)| o & !t.get(i).copied().unwrap_or(0))
            .collect()
    })
}

/// Hides the selected faces.
#[cfg(test)]
pub(crate) fn hide_selected_faces(doc: &Document) -> Option<Batch> {
    flag_faces("Hide", doc, FaceFlag::Hidden, false)
}

/// Hides every selectable face that isn't selected.
#[cfg(test)]
pub(crate) fn hide_unselected_faces(doc: &Document) -> Option<Batch> {
    flag_faces("Hide Unselected", doc, FaceFlag::Hidden, true)
}

/// Locks the selected faces: drawn, but no longer selectable.
#[cfg(test)]
pub(crate) fn lock_selected_faces(doc: &Document) -> Option<Batch> {
    flag_faces("Lock", doc, FaceFlag::Locked, false)
}

#[cfg(test)]
pub(crate) fn unhide_all_faces(doc: &Document) -> Option<FaceChange> {
    FaceChange::clear_all("Unhide All", doc, FaceFlag::Hidden)
}

#[cfg(test)]
pub(crate) fn unlock_all_faces(doc: &Document) -> Option<FaceChange> {
    FaceChange::clear_all("Unlock All", doc, FaceFlag::Locked)
}

/// A primitive an edit replaced by another in the same node: which of its
/// triangles the new one keeps, in order (`None`: all of them).
pub struct Replaced {
    pub node: usize,
    pub old: Id,
    pub new: Id,
    pub kept: Option<Vec<bool>>,
}

/// Commands giving the primitives that replace others in layer `layer` the
/// `flags` of the triangles they keep, so hidden or locked faces (or the
/// selection, for edits that keep it) stay so through geometry edits.
pub(crate) fn carry_flags(
    name: &str,
    doc: &Document,
    layer: usize,
    replaced: &[Replaced],
    flags: &[FaceFlag],
) -> Vec<Box<dyn Command>> {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for &flag in flags {
        let set = doc.faces().get(flag);
        let entries = replaced.iter().filter_map(|r| {
            let old = PlacedPrimitive {
                layer,
                node: r.node,
                primitive: r.old,
            };
            let bits = set.get(&old)?;
            let words = match &r.kept {
                None => bits.words.clone(),
                Some(kept) => {
                    let mut words = vec![0u32; kept.iter().filter(|&&k| k).count().div_ceil(32)];
                    let kept_triangles = (0..kept.len()).filter(|&old_t| kept[old_t]);
                    for (t, old_t) in kept_triangles.enumerate() {
                        if bits.contains(old_t) {
                            words[t / 32] |= 1 << (t % 32);
                        }
                    }
                    words
                }
            };
            let new = PlacedPrimitive {
                primitive: r.new,
                ..old
            };
            Some((new, words))
        });
        if let Some(change) = FaceChange::new_primitives(name, flag, entries) {
            commands.push(Box::new(change));
        }
    }
    commands
}

/// Mesh layer `layer`'s scene split into its unselected faces and its
/// selected ones; `None` if none are selected. Meshes without selected
/// faces stay shared with the layer's scene (in the first part). Also
/// returns the primitives of the first part that replace others. Without
/// `with_rest`, the first part is the layer's scene as it is (and none
/// replace others): copying the selection needs no copy of the rest.
fn split_layer(
    doc: &Document,
    layer: usize,
    with_rest: bool,
) -> Option<(MeshScene, MeshScene, Vec<Replaced>)> {
    let selected: HashMap<(usize, Id), &[u32]> = doc
        .selected_faces()
        .into_iter()
        .filter(|(p, _)| p.key.layer == layer)
        .map(|(p, bits)| ((p.key.node, p.key.primitive), bits.words.as_slice()))
        .collect();
    split_layer_by(doc, layer, with_rest, &selected)
}

/// [`split_layer`], into the faces not `chosen` and those that are (bits
/// as in [`FaceBits::words`], by node and primitive).
fn split_layer_by(
    doc: &Document,
    layer: usize,
    with_rest: bool,
    chosen: &HashMap<(usize, Id), &[u32]>,
) -> Option<(MeshScene, MeshScene, Vec<Replaced>)> {
    let scene = doc.layers().get(layer)?.mesh_scene()?;
    let selected = chosen;
    if selected.is_empty() {
        return None;
    }
    let mut rest = scene.clone();
    let mut part = scene.clone();
    let mut replaced = Vec::new();
    for (n, node) in scene.nodes.iter().enumerate() {
        let Some(mesh) = &node.mesh else {
            continue;
        };
        if !mesh
            .primitives
            .iter()
            .any(|p| selected.contains_key(&(n, p.id)))
        {
            part.nodes[n].mesh = None;
            continue;
        }
        let (mut kept, mut taken) = (Vec::new(), Vec::new());
        for p in &mesh.primitives {
            let Some(bits) = selected.get(&(n, p.id)) else {
                if with_rest {
                    kept.push(p.clone());
                }
                continue;
            };
            let chosen: Vec<bool> = (0..p.triangle_count())
                .map(|t| bits.get(t / 32).is_some_and(|w| w & (1 << (t % 32)) != 0))
                .collect();
            taken.extend(p.subset(&chosen));
            if !with_rest {
                continue;
            }
            let others: Vec<bool> = chosen.iter().map(|c| !c).collect();
            if let Some(subset) = p.subset(&others) {
                replaced.push(Replaced {
                    node: n,
                    old: p.id,
                    new: subset.id,
                    kept: Some(others),
                });
                kept.push(subset);
            }
        }
        let mesh_of = |primitives: Vec<Primitive>| {
            (!primitives.is_empty()).then(|| Arc::new(Mesh::new(mesh.name.clone(), primitives)))
        };
        if with_rest {
            rest.nodes[n].mesh = mesh_of(kept);
        }
        part.nodes[n].mesh = mesh_of(taken);
    }
    Some((rest, part, replaced))
}

/// Hidden and locked faces can't be selected, so the faces a split keeps
/// have all of them.
#[cfg(test)]
const KEPT_FLAGS: [FaceFlag; 2] = [FaceFlag::Hidden, FaceFlag::Locked];

/// Removes the selected faces from their layers' meshes; `None` if no face
/// is selected.
#[cfg(test)]
pub(crate) fn delete_selected_faces(doc: &Document) -> Option<Batch> {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers().iter().enumerate() {
        let Some((rest, _, replaced)) = split_layer(doc, index, true) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(rest);
        commands.push(Box::new(SetLayer {
            name: "Delete Faces".into(),
            index,
            old: layer.clone(),
            new,
        }));
        commands.extend(carry_flags(
            "Delete Faces",
            doc,
            index,
            &replaced,
            &KEPT_FLAGS,
        ));
    }
    (!commands.is_empty()).then(|| Batch {
        name: "Delete Faces".into(),
        commands,
    })
}

/// Removes the selectable faces among those `target` gives for each
/// placed primitive (bits as in [`FaceBits::words`]) from their layers'
/// meshes; `None` if there are none.
pub(crate) fn delete_faces_where(
    name: &str,
    doc: &Document,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
) -> Option<Batch> {
    let targets = selectable_targets(doc, target);
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers().iter().enumerate() {
        let chosen: HashMap<(usize, Id), &[u32]> = targets
            .iter()
            .filter(|(k, _)| k.layer == index)
            .map(|(k, words)| ((k.node, k.primitive), words.as_slice()))
            .collect();
        let Some((rest, _, replaced)) = split_layer_by(doc, index, true, &chosen) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(rest);
        commands.push(Box::new(SetLayer {
            name: name.into(),
            index,
            old: layer.clone(),
            new,
        }));
        // What's left of a split primitive keeps its selection too: the
        // faces deleted needn't be the selected ones.
        commands.extend(carry_flags(
            name,
            doc,
            index,
            &replaced,
            &[FaceFlag::Hidden, FaceFlag::Locked, FaceFlag::Selected],
        ));
    }
    (!commands.is_empty()).then(|| Batch {
        name: name.into(),
        commands,
    })
}

/// Moves the selected faces of each mesh layer to a new layer of their own
/// ("<name> part", with the same transform and settings); `None` if no
/// face is selected.
#[cfg(test)]
pub(crate) fn split_off_selected_faces(doc: &Document) -> Option<Batch> {
    split_off_faces_where("Split Off Selected Faces", doc, |p| {
        doc.faces()
            .selected
            .words(&p.key, p.primitive.triangle_count())
    })
}

/// Moves the selectable faces among those `target` gives for each placed
/// primitive (bits as in [`FaceBits::words`]) to a new layer per mesh layer
/// that has some ("<name> part", with the same transform and settings);
/// `None` if there are none.
pub(crate) fn split_off_faces_where(
    name: &str,
    doc: &Document,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
) -> Option<Batch> {
    let targets = selectable_targets(doc, target);
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers().iter().enumerate() {
        let chosen: HashMap<(usize, Id), &[u32]> = targets
            .iter()
            .filter(|(k, _)| k.layer == index)
            .map(|(k, words)| ((k.node, k.primitive), words.as_slice()))
            .collect();
        let Some((rest, part, replaced)) = split_layer_by(doc, index, true, &chosen) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(rest);
        commands.push(Box::new(SetLayer {
            name: name.into(),
            index,
            old: layer.clone(),
            new,
        }));
        // The faces left keep their selection: those split off needn't be
        // the selected ones.
        commands.extend(carry_flags(
            name,
            doc,
            index,
            &replaced,
            &[FaceFlag::Hidden, FaceFlag::Locked, FaceFlag::Selected],
        ));
        let mut split = layer.clone();
        split.name = format!("{} part", layer.name);
        split.content = LayerContent::Mesh(part);
        commands.push(Box::new(AddLayer::mesh(name, split)));
    }
    (!commands.is_empty()).then(|| Batch {
        name: name.into(),
        commands,
    })
}

/// The selected faces of each mesh layer that has some, as a layer of their
/// own: the layer (its name, transform and settings) holding only those
/// faces, as [`split_off_selected_faces`] makes it, leaving the document as
/// it is. For copying; [`select_added_faces`] selects them once pasted.
pub fn copy_selected_faces(doc: &Document) -> Vec<Layer> {
    (0..doc.layers().len())
        .filter_map(|index| {
            let (_, part, _) = split_layer(doc, index, false)?;
            Some(Layer {
                content: LayerContent::Mesh(part),
                ..doc.layers()[index].clone()
            })
        })
        .collect()
}

/// Selects every face of the visible nodes of `scene`: the scene of the
/// layer at index `layer` that the same edit adds, so that no layer places
/// it yet (pasted faces, say). `None` if it has no faces.
#[cfg(test)]
pub(crate) fn select_added_faces(
    name: impl Into<String>,
    layer: usize,
    scene: &MeshScene,
) -> Option<FaceChange> {
    let mut entries = Vec::new();
    for (node, (n, r)) in scene.nodes.iter().zip(scene.resolve()).enumerate() {
        let Some(mesh) = n.mesh.as_ref().filter(|_| r.visible) else {
            continue;
        };
        for p in &mesh.primitives {
            let triangles = p.triangle_count();
            let mut words = vec![!0u32; triangles.div_ceil(32)];
            if triangles % 32 != 0
                && let Some(last) = words.last_mut()
            {
                *last = (1 << (triangles % 32)) - 1;
            }
            let key = PlacedPrimitive {
                layer,
                node,
                primitive: p.id,
            };
            entries.push((key, words));
        }
    }
    FaceChange::new_primitives(name, FaceFlag::Selected, entries)
}

/// Mesh layer `layer`'s scene with its selected faces moved by
/// `world_delta` (and with `soft`, the vertices near the selection too),
/// and the primitives that replace others for it (keeping all their
/// triangles); `None` if nothing in it moves.
fn move_layer_faces(
    doc: &Document,
    layer: usize,
    world_delta: Mat4,
    soft: Option<&SoftField>,
) -> Option<(MeshScene, Vec<Replaced>)> {
    let scene = doc.layers().get(layer)?.mesh_scene()?;
    let selected: HashMap<(usize, Id), &FaceBits> = doc
        .selected_faces()
        .into_iter()
        .filter(|(p, _)| p.key.layer == layer)
        .map(|(p, bits)| ((p.key.node, p.key.primitive), bits.as_ref()))
        .collect();
    if selected.is_empty() && soft.is_none() {
        return None;
    }
    // Where each primitive of a visible node is in the world.
    let placed: HashMap<(usize, Id), Mat4> = doc
        .placed_primitives()
        .into_iter()
        .filter(|p| p.key.layer == layer)
        .map(|p| ((p.key.node, p.key.primitive), p.matrix))
        .collect();
    let mut out = scene.clone();
    let mut replaced = Vec::new();
    for (n, node) in scene.nodes.iter().enumerate() {
        let Some(mesh) = &node.mesh else {
            continue;
        };
        let mut changed = false;
        let primitives = mesh
            .primitives
            .iter()
            .map(|p| {
                let key = (n, p.id);
                let Some(&matrix) = placed.get(&key) else {
                    return p.clone();
                };
                let bits = selected.get(&key).copied();
                // Soft selection also reaches primitives near the selection.
                let soft = soft.filter(|f| overlaps(f, p, matrix));
                if bits.is_none() && soft.is_none() {
                    return p.clone();
                }
                let blocked = doc.faces().blocked(&PlacedPrimitive {
                    layer,
                    node: n,
                    primitive: p.id,
                });
                let moves = Moves {
                    matrix,
                    world_delta,
                    soft,
                };
                let Some(moved) = move_faces(p, bits, blocked.as_deref(), moves) else {
                    return p.clone();
                };
                changed = true;
                replaced.push(Replaced {
                    node: n,
                    old: p.id,
                    new: moved.id,
                    kept: None,
                });
                moved
            })
            .collect();
        if changed {
            out.nodes[n].mesh = Some(Arc::new(Mesh::new(mesh.name.clone(), primitives)));
        }
    }
    (!replaced.is_empty()).then_some((out, replaced))
}

/// Whether primitive `p`, placed in the world by `matrix`, is (partly)
/// inside `field`'s box.
fn overlaps(field: &SoftField, p: &Primitive, matrix: Mat4) -> bool {
    let (lo, hi) = field.bounds();
    let (min, max) = (p.min, p.max);
    let (mut a, mut b) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for i in 0..8 {
        let corner = Vec3::select(
            glam::BVec3::new(i & 1 != 0, i & 2 != 0, i & 4 != 0),
            max,
            min,
        );
        let w = matrix.transform_point3(corner);
        (a, b) = (a.min(w), b.max(w));
    }
    a.cmple(hi).all() && b.cmpge(lo).all()
}

/// How [`move_faces`] moves a primitive.
#[derive(Clone, Copy)]
struct Moves<'a> {
    /// Where the primitive is in the world: world = matrix · local.
    matrix: Mat4,
    /// The move, in world space.
    world_delta: Mat4,
    /// Soft selection's weights, if it's on.
    soft: Option<&'a SoftField>,
}

/// A copy of `p` (with a new id) with the triangles `bits` marks moved by
/// the move. Every vertex where a moved one is moves too, so surfaces split
/// there (a box's sharp edges, texture seams) stay closed and the faces
/// beside the moved ones stretch. With soft selection, the other vertices
/// move by its weights ([`crate::soft`]), except where a `blocked` face
/// (hidden or locked; words of bits) holds them. Moved vertices' normals
/// and tangents turn along; stretched faces' vertices get normals from
/// their faces. `None` if no vertex moves.
fn move_faces(
    p: &Primitive,
    bits: Option<&FaceBits>,
    blocked: Option<&[u32]>,
    moves: Moves<'_>,
) -> Option<Primitive> {
    let classes = MoveClasses::new(p, bits, blocked, moves.soft.is_some());
    moved_primitive(p, &classes, moves)
}

/// Which vertices of a primitive a move of some of its faces takes along
/// whole, and which soft selection may not move (see [`move_faces`]).
struct MoveClasses {
    /// Per vertex: where a moved face's corner is.
    moved: Vec<bool>,
    /// Per vertex: where a blocked face's corner is (with soft selection).
    held: Vec<bool>,
}

impl MoveClasses {
    fn new(p: &Primitive, bits: Option<&FaceBits>, blocked: Option<&[u32]>, soft: bool) -> Self {
        let triangles = p.indices.as_chunks::<3>().0;
        // Positions by their bits (with -0 as 0, so they compare like floats).
        let key = |v: [f32; 3]| v.map(|c| (c + 0.0).to_bits());
        // Per vertex, whether a corner of the triangles `marked` picks is
        // where it is.
        let corners = |marked: &dyn Fn(usize) -> bool| {
            let mut at = std::collections::HashSet::new();
            for (t, tri) in triangles.iter().enumerate() {
                if marked(t) {
                    at.extend(tri.iter().map(|&i| key(p.positions[i as usize])));
                }
            }
            p.positions.iter().map(|&v| at.contains(&key(v))).collect()
        };
        let moved = match bits {
            Some(bits) => corners(&|t| bits.contains(t)),
            None => vec![false; p.positions.len()],
        };
        let held = match (soft, blocked) {
            (true, Some(words)) => corners(&|t| bit(words, t)),
            _ => vec![false; p.positions.len()],
        };
        Self { moved, held }
    }

    /// The classes of the vertices `used` names, in its order.
    fn pick(&self, used: &[usize]) -> Self {
        Self {
            moved: used.iter().map(|&v| self.moved[v]).collect(),
            held: used.iter().map(|&v| self.held[v]).collect(),
        }
    }
}

/// A copy of `p` (with a new id) as `moves` moves the vertices `classes`
/// sorts (see [`move_faces`]); `None` if no vertex moves.
fn moved_primitive(p: &Primitive, classes: &MoveClasses, moves: Moves<'_>) -> Option<Primitive> {
    let Moves {
        matrix,
        world_delta,
        soft,
    } = moves;
    let MoveClasses { moved, held } = classes;
    let inverse = matrix.inverse();
    let m = inverse * world_delta * matrix;
    // Soft: each other vertex's new place and the Jacobian there, both in
    // the primitive's space.
    let (to_world, to_local) = (Mat3::from_mat4(matrix), Mat3::from_mat4(inverse));
    let softened: Vec<Option<(Vec3, Mat3)>> = match soft {
        Some(field) => p
            .positions
            .par_iter()
            .zip(moved.par_iter().zip(held))
            .map(|(&v, (&rigid, &held))| {
                if rigid || held {
                    return None;
                }
                let world = matrix.transform_point3(v.into());
                let (to, jacobian) = field.deform(world_delta, world);
                (to != world).then(|| {
                    let local = inverse.transform_point3(to);
                    (local, to_local * jacobian * to_world)
                })
            })
            .collect(),
        None => vec![None; p.positions.len()],
    };
    if !moved.contains(&true) && softened.iter().all(Option::is_none) {
        return None;
    }

    let mut q = p.clone();
    q.id = Id::new();
    let linear = Mat3::from_mat4(m);
    let normal_matrix = linear.inverse().transpose();
    let mirrors = linear.determinant() < 0.0;
    for (v, _) in q.positions.iter_mut().zip(moved).filter(|(_, m)| **m) {
        *v = m.transform_point3((*v).into()).into();
    }
    for (v, s) in q.positions.iter_mut().zip(&softened) {
        if let Some((to, _)) = s {
            *v = (*to).into();
        }
    }
    // Faces moved whole by a mirroring transform would turn inside out.
    let mut stretched = vec![false; p.positions.len()];
    for tri in q.indices.as_chunks_mut::<3>().0 {
        let count = tri.iter().filter(|&&i| moved[i as usize]).count();
        let bent = tri.iter().any(|&i| softened[i as usize].is_some());
        if count == 3 && mirrors && !bent {
            tri.swap(1, 2);
        } else if bent || (count > 0 && count < 3) {
            tri.iter().for_each(|&i| stretched[i as usize] = true);
        }
    }
    let mut sums = vec![Vec3::ZERO; p.positions.len()];
    for tri in q.indices.as_chunks::<3>().0 {
        if tri.iter().any(|&i| stretched[i as usize]) {
            let [a, b, c] = tri.map(|i| Vec3::from(q.positions[i as usize]));
            // Area-weighted: the cross product's length is twice the area.
            let normal = (b - a).cross(c - a);
            tri.iter().for_each(|&i| sums[i as usize] += normal);
        }
    }
    for i in 0..q.positions.len() {
        let n = &mut q.normals[i];
        if stretched[i] {
            *n = sums[i].try_normalize().map_or(*n, Vec3::into);
        } else if moved[i] {
            *n = (normal_matrix * Vec3::from(*n))
                .normalize_or(Vec3::Y)
                .into();
        }
    }
    if let Some(tangents) = &mut q.tangents {
        for (i, t) in tangents.iter_mut().enumerate() {
            let a = match softened[i] {
                Some((_, jacobian)) => jacobian,
                None if moved[i] => linear,
                None => continue,
            };
            let xyz = (a * Vec3::new(t[0], t[1], t[2])).normalize_or(Vec3::X);
            let w = if a.determinant() < 0.0 { -t[3] } else { t[3] };
            *t = [xyz.x, xyz.y, xyz.z, w];
        }
    }
    (q.min, q.max) = q
        .positions
        .iter()
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v.into()), hi.max(v.into()))
        });
    Some(q)
}

/// Moves the selected faces by `world_delta` (a world-space transform):
/// per mesh layer with selected faces, a [`SetLayer`] with new primitives,
/// which keep the old ones' flags (so the faces stay selected). With
/// `soft` (the field around the selection), the vertices near the
/// selection move too. Empty if no vertex moves.
pub(crate) fn transform_selected_faces(
    doc: &Document,
    world_delta: Mat4,
    name: &str,
    soft: Option<&SoftField>,
) -> Vec<Box<dyn Command>> {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers().iter().enumerate() {
        let Some((scene, replaced)) = move_layer_faces(doc, index, world_delta, soft) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(scene);
        commands.push(Box::new(SetLayer {
            name: name.into(),
            index,
            old: layer.clone(),
            new,
        }));
        let flags = [FaceFlag::Selected, FaceFlag::Hidden, FaceFlag::Locked];
        commands.extend(carry_flags(name, doc, index, &replaced, &flags));
    }
    commands
}

/// The vertex indices of the triangles of `primitive` that `words` marks
/// (one bit per triangle), for drawing them.
pub fn marked_indices(primitive: &Primitive, words: &[u32]) -> Vec<u32> {
    let triangles = primitive.indices.as_chunks::<3>().0;
    let mut out = Vec::new();
    for (w, &word) in words.iter().enumerate() {
        let mut rest = word;
        while rest != 0 {
            let t = w * 32 + rest.trailing_zeros() as usize;
            rest &= rest - 1;
            if let Some(tri) = triangles.get(t) {
                out.extend_from_slice(tri);
            }
        }
    }
    out
}

/// No face seen at a pixel of a [`render_faces`] image.
pub const NO_FACE: u32 = u32::MAX;

/// Which faces a selection stroke hits, worked out on the CPU from the
/// camera the stroke is made with:
///
/// - A face is hit if its centroid is inside the shape, or with `whole`, if
///   the shape touches it anywhere (like whole Gaussians); and, with the
///   Range depth limit, if its centroid is in that range.
/// - With the Surface limit, only faces seen are: a face is hit if the shape
///   covers a pixel where it's the nearest face.
/// - A click (a box of no size) hits the face seen under it.
///
/// Attribute filters select splats only.
pub struct FaceStroke {
    whole: bool,
    view_proj: Mat4,
    size: [usize; 2],
    primitives: Vec<StrokePrimitive>,
    /// What the stroke's geometry was made from, to tell whether another
    /// stroke can reuse it ([`FaceStroke::reusable`]).
    key: StrokeKey,
    /// The nearest face per pixel, made when first needed.
    seen: Option<Vec<u32>>,
}

/// The camera and placed geometry a [`FaceStroke`] was made for.
#[derive(Clone, Debug, PartialEq)]
struct StrokeKey {
    view: Mat4,
    proj: Mat4,
    size: [usize; 2],
    whole: bool,
    /// Per placed primitive: its key, transform, and the ids of its hidden
    /// and locked sets (hidden faces aren't seen, neither can be hit).
    placed: Vec<(PlacedPrimitive, Mat4, Option<Id>, Option<Id>)>,
}

impl StrokeKey {
    fn new(doc: &Document, view: Mat4, proj: Mat4, size: [usize; 2], whole: bool) -> Self {
        let id = |set: &FaceSet, key| set.get(key).map(|b| b.id);
        let placed = doc
            .placed_primitives()
            .iter()
            .map(|p| {
                let (hidden, locked) = (
                    id(&doc.faces().hidden, &p.key),
                    id(&doc.faces().locked, &p.key),
                );
                (p.key, p.matrix, hidden, locked)
            })
            .collect();
        Self {
            view,
            proj,
            size,
            whole,
            placed,
        }
    }
}

/// Triangles one worker of a [`FaceStroke::step`] tests: from `first`, as
/// many as `hits` has bits for.
struct StepChunk<'a> {
    first: usize,
    centroids: &'a [Vec3],
    corners: &'a [[Vec2; 3]],
    blocked: &'a [u32],
    hits: &'a mut [u32],
}

/// Triangles per [`StepChunk`] (whole words of hits).
const CHUNK_TRIANGLES: usize = 32 * 1024;

/// `f(i)` for every `i` in `0..n`, worked out on several threads.
fn par_map<T: Send + Clone + Default>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut out = vec![T::default(); n];
    let mut chunks: Vec<(usize, &mut [T])> = out
        .chunks_mut(CHUNK_TRIANGLES)
        .enumerate()
        .map(|(i, c)| (i * CHUNK_TRIANGLES, c))
        .collect();
    chunks.par_iter_mut().for_each(|(start, chunk)| {
        for (k, v) in chunk.iter_mut().enumerate() {
            *v = f(*start + k);
        }
    });
    out
}

struct StrokePrimitive {
    key: PlacedPrimitive,
    /// The index of its first triangle among all the stroke's triangles.
    first: u32,
    /// Each triangle's centroid in viewport pixels, and its view depth
    /// (`NAN` behind a perspective camera).
    centroids: Vec<Vec3>,
    /// Each triangle's corners in viewport pixels (`NAN` behind a
    /// perspective camera), for `whole`.
    corners: Vec<[Vec2; 3]>,
    /// Hidden or locked triangles, which can't be hit (empty if none are).
    blocked: Vec<u32>,
    hits: Vec<u32>,
}

impl StrokePrimitive {
    fn hit(&mut self, t: usize) {
        if !bit(&self.blocked, t) {
            self.hits[t / 32] |= 1 << (t % 32);
        }
    }
}

/// A selection shape as a test of viewport points.
enum Region {
    Rect {
        min: Vec2,
        max: Vec2,
    },
    Capsule {
        a: Vec2,
        b: Vec2,
        radius: f32,
    },
    /// One byte per pixel, 1 inside.
    Mask(Vec<u8>),
    Nothing,
}

impl FaceStroke {
    /// For the faces `doc` places, seen through `view` and `proj` in a
    /// viewport of `viewport_px` pixels; with `whole`, faces the shape
    /// touches anywhere are hit.
    pub fn new(doc: &Document, view: Mat4, proj: Mat4, viewport_px: [f32; 2], whole: bool) -> Self {
        let view_proj = proj * view;
        let size = viewport_px.map(|v| (v.round() as usize).max(1));
        let mut first = 0;
        let primitives = doc
            .placed_primitives()
            .iter()
            .map(|placed| {
                let p = placed.primitive;
                let to_clip = view_proj * placed.matrix;
                let to_view = view * placed.matrix;
                let triangles = p.indices.as_chunks::<3>().0;
                let centroids = par_map(triangles.len(), |t| {
                    let c = triangles[t]
                        .iter()
                        .map(|&i| Vec3::from(p.positions[i as usize]))
                        .sum::<Vec3>()
                        / 3.0;
                    let [x, y] = to_pixels(to_clip, c, size);
                    let depth = -to_view.transform_point3(c).z;
                    Vec3::new(x, y, depth)
                });
                let corners = if whole {
                    let pixels: Vec<Vec2> = par_map(p.positions.len(), |v| {
                        to_pixels(to_clip, p.positions[v].into(), size).into()
                    });
                    par_map(triangles.len(), |t| {
                        triangles[t].map(|i| pixels[i as usize])
                    })
                } else {
                    Vec::new()
                };
                let triangles = triangles.len();
                let primitive = StrokePrimitive {
                    key: placed.key,
                    first,
                    centroids,
                    corners,
                    blocked: doc.faces().blocked(&placed.key).unwrap_or_default(),
                    hits: vec![0; triangles.div_ceil(32)],
                };
                first += triangles as u32;
                primitive
            })
            .collect();
        Self {
            whole,
            view_proj,
            size,
            primitives,
            key: StrokeKey::new(doc, view, proj, size, whole),
            seen: None,
        }
    }

    /// Whether this stroke's geometry serves a new stroke with these
    /// arguments (as for [`FaceStroke::new`]): the camera, the placed meshes
    /// and their hidden and locked faces are the same. Making it again
    /// takes a while on heavy meshes, and the Surface depth limit's image
    /// of faces even longer.
    pub fn reusable(
        &self,
        doc: &Document,
        view: Mat4,
        proj: Mat4,
        viewport_px: [f32; 2],
        whole: bool,
    ) -> bool {
        let size = viewport_px.map(|v| (v.round() as usize).max(1));
        self.key == StrokeKey::new(doc, view, proj, size, whole)
    }

    /// Adds the faces `shape` hits (after clearing earlier hits, with `begin`).
    pub fn step(&mut self, doc: &Document, shape: &SelectionShape, depth: DepthLimit, begin: bool) {
        if begin {
            for p in &mut self.primitives {
                p.hits.fill(0);
            }
        }
        let [w, h] = self.size;
        let region = match shape {
            SelectionShape::Rect { min, max } => {
                let (min, max) = (Vec2::from(*min), Vec2::from(*max));
                let size = max - min;
                if size.x * size.y < 1.0 {
                    // A click: the face under it.
                    if let Some(face) = self.seen_at(doc, min) {
                        self.hit(face);
                    }
                    return;
                }
                Region::Rect { min, max }
            }
            SelectionShape::Capsule { a, b, radius } => Region::Capsule {
                a: (*a).into(),
                b: (*b).into(),
                radius: *radius,
            },
            SelectionShape::Lasso(points) => {
                Region::Mask(rasterize_polygon(points, w as u32, h as u32).0)
            }
            SelectionShape::Click { at, behind } => {
                if *behind == 0
                    && let Some(face) = self.seen_at(doc, Vec2::from(*at))
                {
                    self.hit(face);
                }
                return;
            }
            SelectionShape::Attributes(_) | SelectionShape::Shader(_) => Region::Nothing,
        };
        if matches!(region, Region::Nothing) {
            return;
        }
        if let DepthLimit::Surface { .. } = depth {
            // Every pixel the shape covers hits the face seen there.
            let (x0, y0, x1, y1) = region.pixels([w, h]);
            let seen = self.seen(doc);
            let faces: Vec<u32> = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter_map(|(x, y)| {
                    let face = seen[y * w + x];
                    let center = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    (face != NO_FACE && region.contains(center, w)).then_some(face)
                })
                .collect();
            faces.into_iter().for_each(|f| self.hit(f));
            return;
        }
        let range = match depth {
            DepthLimit::Range { near, far } => near..=far,
            _ => f32::NEG_INFINITY..=f32::INFINITY,
        };
        let whole = self.whole;
        // Chunks of triangles (whole words of hits each) on several threads.
        let mut chunks = Vec::new();
        for p in &mut self.primitives {
            let StrokePrimitive {
                centroids,
                corners,
                blocked,
                hits,
                ..
            } = p;
            for (c, hits) in hits.chunks_mut(CHUNK_TRIANGLES / 32).enumerate() {
                chunks.push(StepChunk {
                    first: c * CHUNK_TRIANGLES,
                    centroids,
                    corners,
                    blocked,
                    hits,
                });
            }
        }
        let region = &region;
        chunks.par_iter_mut().for_each(|chunk| {
            let end = (chunk.first + chunk.hits.len() * 32).min(chunk.centroids.len());
            for t in chunk.first..end {
                let c = chunk.centroids[t];
                // NAN (behind the camera) is in no range.
                if !range.contains(&c.z) || bit(chunk.blocked, t) {
                    continue;
                }
                let hit = match chunk.corners.get(t) {
                    // Reaching behind the camera: by its centroid.
                    Some(corners) if whole && corners.iter().all(|c| c.is_finite()) => {
                        region.touches(*corners, w)
                    }
                    _ => region.contains(c.truncate(), w),
                };
                if hit {
                    let i = t - chunk.first;
                    chunk.hits[i / 32] |= 1 << (i % 32);
                }
            }
        });
    }

    /// Whether a step with `shape` and `depth` needs the image of the faces
    /// seen ([`render_faces`]) and it isn't made yet: one can then be made
    /// faster elsewhere (on the GPU) and handed over with
    /// [`FaceStroke::set_seen`].
    pub fn needs_seen(&self, shape: &SelectionShape, depth: DepthLimit) -> bool {
        let click = match shape {
            SelectionShape::Rect { min, max } => (max[0] - min[0]) * (max[1] - min[1]) < 1.0,
            SelectionShape::Click { .. } => true,
            SelectionShape::Attributes(_) | SelectionShape::Shader(_) => return false,
            _ => false,
        };
        self.seen.is_none() && (click || matches!(depth, DepthLimit::Surface { .. }))
    }

    /// The camera (view-projection) and image size the stroke's image of
    /// faces seen is drawn with.
    pub fn seen_view(&self) -> (Mat4, [usize; 2]) {
        (self.view_proj, self.size)
    }

    /// Takes `seen` as the image of the faces seen, as [`render_faces`]
    /// would make it (from [`FaceStroke::seen_view`]); ignored if it's not
    /// the size.
    pub fn set_seen(&mut self, seen: Vec<u32>) {
        if seen.len() == self.size[0] * self.size[1] {
            self.seen = Some(seen);
        }
    }

    /// Clears the hits, for a new stroke made with the same geometry.
    pub fn reset(&mut self) {
        for p in &mut self.primitives {
            p.hits.fill(0);
        }
    }

    /// The hits so far.
    pub fn hits(&self) -> FaceHits {
        self.primitives
            .iter()
            .filter(|p| p.hits.iter().any(|&w| w != 0))
            .map(|p| (p.key, p.hits.clone()))
            .collect()
    }

    /// The selection the hits so far would make with `mode`: per placed
    /// primitive with selected faces, its bits.
    pub fn preview(&self, doc: &Document, mode: SelectionMode) -> Vec<(PlacedPrimitive, Vec<u32>)> {
        self.primitives
            .iter()
            .filter_map(|p| {
                let old = doc.faces().selected.get(&p.key);
                let words: Vec<u32> = p
                    .hits
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| {
                        let s = old.and_then(|b| b.words.get(i)).map_or(0, |&s| s);
                        mode.combine_bits(s, h)
                    })
                    .collect();
                words.iter().any(|&w| w != 0).then_some((p.key, words))
            })
            .collect()
    }

    fn hit(&mut self, face: u32) {
        let at = self.primitives.partition_point(|p| p.first <= face) - 1;
        let p = &mut self.primitives[at];
        let t = (face - p.first) as usize;
        p.hit(t);
    }

    /// The view depth at which viewport pixel `at` sees triangle
    /// `triangle` of `key` (where a click there hits it), to weigh it
    /// against splats seen there; `None` if `key` isn't placed, or the
    /// triangle is edge-on or partly behind the camera.
    pub fn depth_at(
        &self,
        doc: &Document,
        key: &PlacedPrimitive,
        triangle: usize,
        at: [f32; 2],
    ) -> Option<f32> {
        let placed = doc
            .placed_primitives()
            .into_iter()
            .find(|p| p.key == *key)?;
        let p = placed.primitive;
        let corners = p.indices.as_chunks::<3>().0.get(triangle)?;
        let to_clip = self.view_proj * placed.matrix;
        let [w, h] = self.size.map(|v| v as f32);
        // Pixels, and NDC depth: a plane's NDC depth is affine in screen
        // space, under perspective and orthographic projections alike.
        let mut screen = [Vec3::ZERO; 3];
        for (s, &i) in screen.iter_mut().zip(corners) {
            let clip = to_clip * Vec3::from(p.positions[i as usize]).extend(1.0);
            if clip.w <= 0.0 {
                return None;
            }
            let ndc = clip.truncate() / clip.w;
            *s = Vec3::new((ndc.x * 0.5 + 0.5) * w, (0.5 - ndc.y * 0.5) * h, ndc.z);
        }
        let [a, b, c] = screen;
        let (ab, ac, ap) = (
            b.truncate() - a.truncate(),
            c.truncate() - a.truncate(),
            Vec2::from(at) - a.truncate(),
        );
        let area = ab.perp_dot(ac);
        if area.abs() < 1e-9 {
            return None;
        }
        let (s, t) = (ap.perp_dot(ac) / area, ab.perp_dot(ap) / area);
        let z = a.z + s * (b.z - a.z) + t * (c.z - a.z);
        let ndc = Vec3::new(at[0] / w * 2.0 - 1.0, 1.0 - at[1] / h * 2.0, z);
        let world = self.view_proj.inverse().project_point3(ndc);
        Some(-self.key.view.transform_point3(world).z)
    }

    /// The camera's view matrix the stroke was made for.
    pub fn view(&self) -> Mat4 {
        self.key.view
    }

    fn seen_at(&mut self, doc: &Document, point: Vec2) -> Option<u32> {
        let [w, h] = self.size;
        let (x, y) = (point.x.floor(), point.y.floor());
        if x < 0.0 || y < 0.0 || x >= w as f32 || y >= h as f32 {
            return None;
        }
        let face = self.seen(doc)[y as usize * w + x as usize];
        (face != NO_FACE).then_some(face)
    }

    /// The nearest face per pixel (rows top to bottom), by its index among
    /// the stroke's triangles.
    fn seen(&mut self, doc: &Document) -> &[u32] {
        if self.seen.is_none() {
            let seen = render_faces(doc, self.view_proj, self.size);
            self.seen = Some(seen);
        }
        self.seen.as_deref().unwrap_or_default()
    }
}

impl Region {
    /// The pixels (first and past-the-last column and row) of a viewport of
    /// `size` it can cover.
    fn pixels(&self, size: [usize; 2]) -> (usize, usize, usize, usize) {
        let (min, max) = match self {
            Self::Rect { min, max } => (*min, *max),
            Self::Capsule { a, b, radius } => (a.min(*b) - *radius, a.max(*b) + *radius),
            Self::Mask(_) => (Vec2::ZERO, Vec2::new(size[0] as f32, size[1] as f32)),
            Self::Nothing => (Vec2::ZERO, Vec2::ZERO),
        };
        let clamp = |v: f32, n: usize| (v.max(0.0) as usize).min(n);
        (
            clamp(min.x.floor(), size[0]),
            clamp(min.y.floor(), size[1]),
            clamp(max.x.ceil(), size[0]),
            clamp(max.y.ceil(), size[1]),
        )
    }

    /// Whether viewport point `p` is inside; `width`: the viewport's, for masks.
    fn contains(&self, p: Vec2, width: usize) -> bool {
        match self {
            Self::Rect { min, max } => p.cmpge(*min).all() && p.cmple(*max).all(),
            Self::Capsule { a, b, radius } => {
                let ab = *b - *a;
                let t = if ab.length_squared() > 0.0 {
                    ((p - *a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                p.distance_squared(*a + ab * t) <= radius * radius
            }
            Self::Mask(mask) => {
                // Also false for NAN (behind the camera).
                if !(p.x >= 0.0 && p.y >= 0.0) {
                    return false;
                }
                let (x, y) = (p.x as usize, p.y as usize);
                x < width && mask.get(y * width + x).is_some_and(|&m| m != 0)
            }
            Self::Nothing => false,
        }
    }

    /// Whether it touches the triangle with corners `t` (viewport pixels)
    /// anywhere; `width`: the viewport's, for masks.
    fn touches(&self, t: [Vec2; 3], width: usize) -> bool {
        match self {
            Self::Rect { min, max } => triangle_meets_box(t, *min, *max),
            Self::Capsule { a, b, radius } => triangle_distance(t, *a, *b) <= *radius,
            Self::Mask(mask) => {
                if t.iter().any(|&c| self.contains(c, width)) {
                    return true;
                }
                // A pixel center of the mask inside the triangle.
                let height = mask.len() / width.max(1);
                let lo = t[0].min(t[1]).min(t[2]);
                let hi = t[0].max(t[1]).max(t[2]);
                let x0 = (lo.x - 0.5).ceil().max(0.0) as usize;
                let y0 = (lo.y - 0.5).ceil().max(0.0) as usize;
                let x1 = ((hi.x - 0.5).floor().max(-1.0) + 1.0).min(width as f32) as usize;
                let y1 = ((hi.y - 0.5).floor().max(-1.0) + 1.0).min(height as f32) as usize;
                (y0..y1).any(|y| {
                    (x0..x1).any(|x| {
                        mask[y * width + x] != 0
                            && inside_triangle(t, Vec2::new(x as f32 + 0.5, y as f32 + 0.5))
                    })
                })
            }
            Self::Nothing => false,
        }
    }
}

/// Whether point `p` is in triangle `t` (either winding, edges included).
fn inside_triangle(t: [Vec2; 3], p: Vec2) -> bool {
    // A triangle without area holds nothing: all of `d` would be 0 for any
    // point when its corners meet (its edges still measure distances to it).
    if (t[1] - t[0]).perp_dot(t[2] - t[0]) == 0.0 {
        return false;
    }
    let d = [0, 1, 2].map(|i| (t[(i + 1) % 3] - t[i]).perp_dot(p - t[i]));
    d.iter().all(|&v| v >= 0.0) || d.iter().all(|&v| v <= 0.0)
}

/// Whether triangle `t` overlaps the box `min..max`: no axis separates them
/// (the box's, or one square to an edge of the triangle).
fn triangle_meets_box(t: [Vec2; 3], min: Vec2, max: Vec2) -> bool {
    let lo = t[0].min(t[1]).min(t[2]);
    let hi = t[0].max(t[1]).max(t[2]);
    if lo.cmpgt(max).any() || hi.cmplt(min).any() {
        return false;
    }
    let corners = [min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)];
    (0..3).all(|i| {
        let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
        let normal = (b - a).perp();
        // The triangle is on the side of `c`; the box mustn't be all on
        // the other.
        let side = normal.dot(c - a);
        side == 0.0 || corners.iter().any(|&q| normal.dot(q - a) * side >= 0.0)
    })
}

/// The distance between triangle `t` and the segment `a`–`b` (0 where they
/// overlap).
pub fn triangle_distance(t: [Vec2; 3], a: Vec2, b: Vec2) -> f32 {
    if inside_triangle(t, a) {
        return 0.0;
    }
    (0..3)
        .map(|i| segment_distance(a, b, t[i], t[(i + 1) % 3]))
        .fold(f32::INFINITY, f32::min)
}

/// The distance between the segments `a`–`b` and `c`–`d`.
fn segment_distance(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> f32 {
    let (ab, cd) = (b - a, d - c);
    let (o1, o2) = (ab.perp_dot(c - a), ab.perp_dot(d - a));
    let (o3, o4) = (cd.perp_dot(a - c), cd.perp_dot(b - c));
    // Crossing (collinear ones are left to the distances below).
    if o1 * o2 <= 0.0 && o3 * o4 <= 0.0 && !(o1 == 0.0 && o2 == 0.0) {
        return 0.0;
    }
    let to = |p: Vec2, s: Vec2, e: Vec2| {
        let se = e - s;
        let t = if se.length_squared() > 0.0 {
            ((p - s).dot(se) / se.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        p.distance(s + se * t)
    };
    to(a, c, d)
        .min(to(b, c, d))
        .min(to(c, a, b))
        .min(to(d, a, b))
}

/// `point` (in the space `to_clip` maps from) in viewport pixels; NAN if
/// it's behind a perspective camera.
fn to_pixels(to_clip: Mat4, point: Vec3, size: [usize; 2]) -> [f32; 2] {
    let clip = to_clip * point.extend(1.0);
    if clip.w <= 0.0 {
        return [f32::NAN; 2];
    }
    let ndc = clip.truncate() / clip.w;
    [
        (ndc.x * 0.5 + 0.5) * size[0] as f32,
        (0.5 - ndc.y * 0.5) * size[1] as f32,
    ]
}

/// Draws the faces `doc` places through `view_proj` into a `size` image of
/// the nearest face's index per pixel (rows top to bottom; [`NO_FACE`]
/// where none is): numbered across [`Snapshot::placed_primitives`] in
/// order, each primitive's triangles after the last's. Faces too small to
/// cover a pixel center are drawn as a point at their centroid, so they
/// can still be picked. Hidden faces, and faces reaching behind a
/// perspective camera, are left out.
pub fn render_faces(doc: &Document, view_proj: Mat4, size: [usize; 2]) -> Vec<u32> {
    let [w, h] = size;
    // Every vertex in pixels, with its depth (0 at the near plane, 1 at the
    // far one: it's linear across a triangle on screen).
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for placed in doc.placed_primitives() {
        let p = placed.primitive;
        let to_clip = view_proj * placed.matrix;
        let base = vertices.len() as u32;
        vertices.extend(par_map(p.positions.len(), |v| {
            let clip = to_clip * Vec3::from(p.positions[v]).extend(1.0);
            if clip.w <= 0.0 {
                return Vec3::NAN;
            }
            let ndc = clip.truncate() / clip.w;
            Vec3::new(
                (ndc.x * 0.5 + 0.5) * w as f32,
                (0.5 - ndc.y * 0.5) * h as f32,
                ndc.z,
            )
        }));
        let hidden = doc.faces().hidden.get(&placed.key);
        let tris = p.indices.as_chunks::<3>().0;
        triangles.extend(par_map(tris.len(), |t| {
            let shown = hidden.is_none_or(|h| !h.contains(t));
            shown.then(|| tris[t].map(|i| base + i))
        }));
    }
    // Bands of rows, one worker each, each drawing only the triangles that
    // reach into it: sorted into bands first, in chunks on several threads
    // (keeping their order, so the nearer of two faces at the same depth is
    // always the same one).
    let rows = h.div_ceil(rayon::current_num_threads() * 2).max(1);
    let mut bands: Vec<Band> = (0..h)
        .step_by(rows)
        .map(|y0| Band::new(y0, (y0 + rows).min(h), w))
        .collect();
    let band_count = bands.len();
    let mut binned: Vec<(usize, Vec<Vec<u32>>)> = (0..triangles.len())
        .step_by(CHUNK_TRIANGLES)
        .map(|first| (first, Vec::new()))
        .collect();
    binned.par_iter_mut().for_each(|(first, lists)| {
        *lists = vec![Vec::new(); band_count];
        let end = (*first + CHUNK_TRIANGLES).min(triangles.len());
        for (id, t) in triangles.iter().enumerate().take(end).skip(*first) {
            let Some(t) = t else {
                continue;
            };
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            if !(a.is_finite() && b.is_finite() && c.is_finite()) {
                continue;
            }
            // A row past each end: `Band::triangle` looks that far.
            let lo = (a.y.min(b.y).min(c.y) - 1.0).max(0.0) as usize / rows;
            let hi = ((a.y.max(b.y).max(c.y) + 1.0).max(0.0) as usize / rows).min(band_count - 1);
            for list in lists.iter_mut().take(hi + 1).skip(lo) {
                list.push(id as u32);
            }
        }
    });
    bands.par_iter_mut().for_each(|band| {
        let index = band.y0 / rows;
        for (_, lists) in &binned {
            for &id in &lists[index] {
                let Some(t) = triangles[id as usize] else {
                    continue;
                };
                let [a, b, c] = t.map(|i| vertices[i as usize]);
                band.triangle(id, a, b, c);
            }
        }
    });
    bands.into_iter().flat_map(|b| b.ids).collect()
}

/// Rows `y0..y1` of a face image: depth and face per pixel.
struct Band {
    y0: usize,
    y1: usize,
    width: usize,
    depth: Vec<f32>,
    ids: Vec<u32>,
}

impl Band {
    fn new(y0: usize, y1: usize, width: usize) -> Self {
        let n = (y1 - y0) * width;
        Self {
            y0,
            y1,
            width,
            depth: vec![f32::INFINITY; n],
            ids: vec![NO_FACE; n],
        }
    }

    fn triangle(&mut self, id: u32, a: Vec3, b: Vec3, c: Vec3) {
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        if hi.y < self.y0 as f32 - 1.0 || lo.y > self.y1 as f32 + 1.0 {
            return;
        }
        let edge = |a: Vec3, b: Vec3, p: Vec2| (b - a).truncate().perp_dot(p - a.truncate());
        let area = edge(a, b, c.truncate());
        let last_x = self.width as f32 - 1.0;
        let mut covered = false;
        if area.abs() > 1e-12 {
            // The pixel centers (x + ½, y + ½) in the triangle's box.
            let x0 = (lo.x - 0.5).ceil().max(0.0);
            let x1 = (hi.x - 0.5).floor().min(last_x);
            let y0 = (lo.y - 0.5).ceil().max(self.y0 as f32);
            let y1 = (hi.y - 0.5).floor().min(self.y1 as f32 - 1.0);
            let inv = 1.0 / area;
            let mut y = y0;
            while y <= y1 {
                let mut x = x0;
                while x <= x1 {
                    let p = Vec2::new(x + 0.5, y + 0.5);
                    // Barycentric weights; all ≥ 0 inside, whichever way
                    // the triangle winds.
                    let wa = edge(b, c, p) * inv;
                    let wb = edge(c, a, p) * inv;
                    let wc = 1.0 - wa - wb;
                    if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                        covered = true;
                        self.test(x as usize, y as usize, wa * a.z + wb * b.z + wc * c.z, id);
                    }
                    x += 1.0;
                }
                y += 1.0;
            }
        }
        if !covered {
            // Smaller than a pixel, or seen edge on: a point at its centroid.
            let m = (a + b + c) / 3.0;
            let (x, y) = (m.x.floor(), m.y.floor());
            if x >= 0.0 && x <= last_x && y >= self.y0 as f32 && y < self.y1 as f32 {
                self.test(x as usize, y as usize, m.z, id);
            }
        }
    }

    fn test(&mut self, x: usize, y: usize, depth: f32, id: u32) {
        let i = (y - self.y0) * self.width + x;
        if depth < self.depth[i] {
            self.depth[i] = depth;
            self.ids[i] = id;
        }
    }
}

fn bit(words: &[u32], i: usize) -> bool {
    words.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{Material, MeshNode};
    use crate::{History, Layer};
    use glam::camera::rh::{proj, view};

    /// A `n` × `n` grid of quads (2 triangles each) on the plane z = `z`,
    /// spanning -1..1 in x and y, facing +z.
    pub(super) fn grid(n: usize, z: f32) -> Primitive {
        let mut positions = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                let s = |k: usize| k as f32 / n as f32 * 2.0 - 1.0;
                positions.push([s(i), s(j), z]);
            }
        }
        let mut indices = Vec::new();
        let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        for j in 0..n {
            for i in 0..n {
                let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
                indices.extend([a, b, c, a, c, d]);
            }
        }
        Primitive::new(positions, None, indices, Arc::new(Material::default()))
    }

    /// A mesh layer with a node per primitive.
    pub(super) fn doc(primitives: Vec<Primitive>) -> Document {
        let mut scene = MeshScene::default();
        for (i, p) in primitives.into_iter().enumerate() {
            let mut node = MeshNode::new(format!("node {i}"), None, Mat4::IDENTITY);
            node.mesh = Some(Arc::new(Mesh::new("mesh", vec![p])));
            scene.nodes.push(node);
        }
        Document::with_layer(Layer::mesh("mesh", scene))
    }

    /// Looking down -z from z = 5 at a 100 × 100 pixel viewport.
    fn camera() -> (Mat4, Mat4, [f32; 2]) {
        let view = view::look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = proj::directx::perspective(0.6, 1.0, 0.1, 100.0);
        (view, proj, [100.0, 100.0])
    }

    fn stroke(doc: &Document) -> FaceStroke {
        let (view, proj, size) = camera();
        FaceStroke::new(doc, view, proj, size, false)
    }

    fn count(hits: &FaceHits) -> usize {
        hits.values()
            .flatten()
            .map(|w| w.count_ones() as usize)
            .sum()
    }

    fn run(history: &mut History, doc: &mut Document, command: Option<impl Command + 'static>) {
        history.execute(doc, Box::new(command.expect("something changes")));
    }

    /// Runs the command `build` makes of the document.
    pub(super) fn apply<C: Command + 'static>(
        history: &mut History,
        doc: &mut Document,
        build: impl FnOnce(&Document) -> Option<C>,
    ) {
        let command = build(doc);
        run(history, doc, command);
    }

    #[test]
    fn modes_combine_and_undo() {
        let mut doc = doc(vec![grid(4, 0.0)]);
        let key = doc.placed_primitives()[0].key;
        let h = &mut History::default();
        let hits = |ts: &[usize]| {
            let mut words = vec![0u32; 1];
            for &t in ts {
                words[t / 32] |= 1 << (t % 32);
            }
            FaceHits::from([(key, words)])
        };
        let change = FaceChange::from_hits("t", &doc, &hits(&[1, 2]), SelectionMode::Set);
        run(h, &mut doc, change);
        let change = FaceChange::from_hits("t", &doc, &hits(&[2, 5]), SelectionMode::Add);
        run(h, &mut doc, change);
        assert_eq!(doc.selected_face_count(), 3);
        let change = FaceChange::from_hits("t", &doc, &hits(&[1]), SelectionMode::Subtract);
        run(h, &mut doc, change);
        let selected = doc.faces().selected.get(&key).unwrap();
        assert!(!selected.contains(1) && selected.contains(2) && selected.contains(5));
        // 32 triangles: inverting leaves no stray bits past the last.
        let invert = FaceChange::invert(&doc);
        run(h, &mut doc, invert);
        assert_eq!(doc.selected_face_count(), 30);
        let none = FaceChange::select_none(&doc);
        run(h, &mut doc, none);
        assert!(doc.faces().selected.get(&key).is_none());
        assert!(FaceChange::select_none(&doc).is_none());
        h.undo(&mut doc);
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 2);
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 3);
    }

    #[test]
    fn a_mesh_placed_twice_is_selected_in_each_place() {
        let mut doc = doc(vec![grid(2, 0.0)]);
        let LayerContent::Mesh(scene) = &mut doc.layer_mut(0).content else {
            unreachable!()
        };
        let mut twin = scene.nodes[0].clone();
        twin.local = Mat4::from_translation(Vec3::X * 3.0);
        scene.nodes.push(twin);
        let placed: Vec<_> = doc.placed_primitives().iter().map(|p| p.key).collect();
        assert_eq!(placed.len(), 2);
        let hits = FaceHits::from([(placed[1], vec![0b11])]);
        let change = FaceChange::from_hits("t", &doc, &hits, SelectionMode::Set).unwrap();
        History::default().execute(&mut doc, Box::new(change));
        assert!(doc.faces().selected.get(&placed[0]).is_none());
        assert_eq!(doc.selected_face_count(), 2);
    }

    #[test]
    fn delete_and_split_off_keep_the_rest() {
        let mut doc = doc(vec![grid(4, 0.0), grid(2, 1.0)]);
        let h = &mut History::default();
        let key = doc.placed_primitives()[0].key;
        let hits = FaceHits::from([(key, vec![0xff])]);
        let change = FaceChange::from_hits("t", &doc, &hits, SelectionMode::Set);
        run(h, &mut doc, change);
        let untouched = doc.layers()[0].mesh_scene().unwrap().nodes[1].mesh.clone();

        let split = split_off_selected_faces(&doc);
        run(h, &mut doc, split);
        let triangles =
            |doc: &Document, l: usize| doc.layers()[l].mesh_scene().unwrap().stats().triangles;
        assert_eq!(doc.layers().len(), 2);
        assert_eq!((triangles(&doc, 0), triangles(&doc, 1)), (24 + 8, 8));
        assert_eq!(doc.layers()[1].name, "mesh part");
        // The node without selected faces still shares its mesh.
        let rest = doc.layers()[0].mesh_scene().unwrap();
        assert!(Arc::ptr_eq(
            rest.nodes[1].mesh.as_ref().unwrap(),
            untouched.as_ref().unwrap()
        ));
        // The new faces start unselected.
        assert_eq!(doc.selected_face_count(), 0);

        // Undo brings the selection back with the faces.
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 8);
        let delete = delete_selected_faces(&doc);
        run(h, &mut doc, delete);
        assert_eq!(doc.layers().len(), 1);
        assert_eq!(triangles(&doc, 0), 24 + 8);
    }

    #[test]
    fn copied_faces_paste_as_a_selected_layer() {
        let mut doc = doc(vec![grid(4, 0.0), grid(2, 1.0), grid(2, 2.0)]);
        doc.layer_mut(0).transform.translation = Vec3::X;
        let h = &mut History::default();
        let keys: Vec<_> = doc.placed_primitives().iter().map(|p| p.key).collect();
        // 3 of the first grid's faces and 2 of the second's.
        let hits = FaceHits::from([(keys[0], vec![0b1011]), (keys[1], vec![0b110])]);
        let change = FaceChange::from_hits("t", &doc, &hits, SelectionMode::Set);
        run(h, &mut doc, change);
        let before = doc.layers()[0].clone();

        let copied = copy_selected_faces(&doc);
        assert_eq!(copied.len(), 1);
        let scene = copied[0].mesh_scene().unwrap();
        assert_eq!(scene.stats().triangles, 5);
        // Only the nodes with selected faces keep a mesh.
        assert!(scene.nodes[2].mesh.is_none());
        assert_eq!(copied[0].transform, before.transform);
        // The document is as it was.
        let layer = &doc.layers()[0];
        assert!(Arc::ptr_eq(
            layer.mesh_scene().unwrap().nodes[0].mesh.as_ref().unwrap(),
            before.mesh_scene().unwrap().nodes[0].mesh.as_ref().unwrap()
        ));

        // Pasted: deselect, add the layer, select what it holds.
        let index = doc.layers().len();
        let paste = Batch {
            name: "Paste".into(),
            commands: vec![
                Box::new(FaceChange::select_none(&doc).unwrap()),
                Box::new(AddLayer::mesh("Paste", copied[0].clone())),
                Box::new(select_added_faces("Paste", index, scene).unwrap()),
            ],
        };
        crate::assert_undoes(&mut doc, paste);
        assert_eq!(doc.layers().len(), 2);
        assert_eq!(doc.selected_face_count(), 5);
        assert!(
            doc.selected_faces()
                .iter()
                .all(|(p, _)| p.key.layer == index)
        );
    }

    #[test]
    fn strokes_hit_by_centroid_or_by_what_is_seen() {
        // Two grids, one in front of the other, seen from the front.
        let doc = doc(vec![grid(8, 0.0), grid(8, 1.0)]);
        let [back, front] = [0, 1].map(|i| doc.placed_primitives()[i].key);
        let left_half = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [50.0, 100.0],
        };

        // Off: both grids' left halves.
        let mut s = stroke(&doc);
        s.step(&doc, &left_half, DepthLimit::Off, true);
        let hits = s.hits();
        assert_eq!(count(&hits), 2 * 64);
        assert_eq!(hits[&back].iter().map(|w| w.count_ones()).sum::<u32>(), 64);

        // Range: the front one only (at 4 from the camera; the back one at 5).
        s.step(
            &doc,
            &left_half,
            DepthLimit::Range {
                near: 3.5,
                far: 4.5,
            },
            true,
        );
        let hits = s.hits();
        assert_eq!((count(&hits), hits.contains_key(&front)), (64, true));

        // Surface: the front grid, nearer and so bigger on screen, hides
        // the back one.
        s.step(&doc, &left_half, DepthLimit::SURFACE, true);
        let hits = s.hits();
        assert!(hits.contains_key(&front) && !hits.contains_key(&back));

        // A click: the face under it.
        let click = SelectionShape::Rect {
            min: [50.5, 50.5],
            max: [50.5, 50.5],
        };
        s.step(&doc, &click, DepthLimit::Off, true);
        let hits = s.hits();
        assert_eq!((count(&hits), hits.contains_key(&front)), (1, true));
        // Seen there at the front grid's depth, 4.
        let words = &hits[&front];
        let (w, bits) = words.iter().enumerate().find(|(_, b)| **b != 0).unwrap();
        let triangle = w * 32 + bits.trailing_zeros() as usize;
        let depth = s.depth_at(&doc, &front, triangle, [50.5, 50.5]).unwrap();
        assert!((depth - 4.0).abs() < 1e-3, "{depth}");

        // A brush adds up over steps.
        let dab = |x: f32| SelectionShape::Capsule {
            a: [x, 50.0],
            b: [x, 50.0],
            radius: 2.0,
        };
        s.step(&doc, &dab(30.0), DepthLimit::SURFACE, true);
        let one = count(&s.hits());
        s.step(&doc, &dab(70.0), DepthLimit::SURFACE, false);
        assert!(one > 0 && count(&s.hits()) > one);

        // A lasso around everything.
        let lasso = SelectionShape::Lasso(Arc::from(
            [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]].as_slice(),
        ));
        s.step(&doc, &lasso, DepthLimit::Off, true);
        assert_eq!(count(&s.hits()), 2 * 128);
    }

    #[test]
    fn whole_faces_are_hit_where_the_shape_touches_them() {
        // The 6 of the 8 triangles that meet at the middle vertex, which
        // is at the viewport's center; no centroid is near it.
        let doc = doc(vec![grid(2, 0.0)]);
        let (view, proj, size) = camera();
        let mut whole = FaceStroke::new(&doc, view, proj, size, true);
        let mut centers = stroke(&doc);
        let shapes = [
            SelectionShape::Rect {
                min: [49.0, 49.0],
                max: [51.0, 51.0],
            },
            SelectionShape::Capsule {
                a: [50.0, 50.0],
                b: [50.0, 50.0],
                radius: 1.0,
            },
            SelectionShape::Lasso(Arc::from(
                [[49.0, 49.0], [51.0, 49.0], [51.0, 51.0], [49.0, 51.0]].as_slice(),
            )),
        ];
        for shape in &shapes {
            whole.step(&doc, shape, DepthLimit::Off, true);
            centers.step(&doc, shape, DepthLimit::Off, true);
            assert_eq!(count(&whole.hits()), 6, "{shape:?}");
            assert_eq!(count(&centers.hits()), 0, "{shape:?}");
        }
        // Away from every triangle: nothing.
        let outside = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [5.0, 5.0],
        };
        whole.step(&doc, &outside, DepthLimit::Off, true);
        assert_eq!(count(&whole.hits()), 0);
    }

    #[test]
    fn touching_tests() {
        let t = [Vec2::ZERO, Vec2::new(4.0, 0.0), Vec2::new(0.0, 4.0)];
        // A box past the hypotenuse, inside the triangle's bounds: apart.
        assert!(!triangle_meets_box(
            t,
            Vec2::new(3.0, 3.0),
            Vec2::new(4.0, 4.0)
        ));
        assert!(triangle_meets_box(
            t,
            Vec2::new(1.5, 1.5),
            Vec2::new(4.0, 4.0)
        ));
        // A box inside the triangle, and one holding it.
        assert!(triangle_meets_box(t, Vec2::splat(0.5), Vec2::splat(1.0)));
        assert!(triangle_meets_box(t, Vec2::splat(-1.0), Vec2::splat(9.0)));
        // A segment crossing the triangle, and one a bit away from it.
        assert_eq!(
            triangle_distance(t, Vec2::new(-1.0, 1.0), Vec2::new(5.0, 1.0)),
            0.0
        );
        let d = triangle_distance(t, Vec2::new(3.0, 3.0), Vec2::new(3.0, 3.0));
        assert!((d - 2f32.sqrt()).abs() < 1e-5, "{d}");
        // A face collapsed to a point or a line is as far as its edges.
        let point = [Vec2::splat(1.0); 3];
        let far = triangle_distance(point, Vec2::new(4.0, 5.0), Vec2::new(4.0, 5.0));
        assert_eq!(far, 5.0);
        let line = [Vec2::ZERO, Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)];
        let beyond = triangle_distance(line, Vec2::new(5.0, 0.0), Vec2::new(5.0, 0.0));
        assert_eq!(beyond, 3.0);
    }

    #[test]
    fn hidden_and_locked_faces_cant_be_selected_and_survive_edits() {
        // A front grid (z = 1) over a back one, both 8 × 8 quads.
        let mut doc = doc(vec![grid(8, 0.0), grid(8, 1.0)]);
        let [back, front] = [0, 1].map(|i| doc.placed_primitives()[i].key);
        let h = &mut History::default();
        let select = |doc: &Document, key, words: Vec<u32>| {
            FaceChange::from_hits(
                "t",
                doc,
                &FaceHits::from([(key, words)]),
                SelectionMode::Set,
            )
        };
        // Hide the front grid's left half (columns 0..4 of each row: the
        // first 8 triangles of every 16).
        let left = vec![0x00ff_00ff; 4];
        apply(h, &mut doc, |d| select(d, front, left.clone()));
        apply(h, &mut doc, hide_selected_faces);
        let counts = doc.face_counts();
        assert_eq!((counts.selected, counts.hidden), (0, 64));
        // What's drawn: the other half.
        let shown = doc.drawn_faces();
        assert_eq!((shown.len(), shown[0].indices.len()), (1, 64 * 3));
        assert_eq!(doc.scene_as_shown(0).unwrap().stats().triangles, 128 + 64);

        // Select All leaves them out.
        apply(h, &mut doc, FaceChange::select_all);
        assert_eq!(doc.selected_face_count(), 128 + 64);
        // Lock the back grid's selected faces.
        apply(h, &mut doc, |d| select(d, back, vec![0xf, 0, 0, 0]));
        apply(h, &mut doc, lock_selected_faces);
        assert_eq!(doc.face_counts().locked, 4);
        assert!(FaceChange::invert(&doc).is_some());
        apply(h, &mut doc, FaceChange::invert);
        assert_eq!(doc.selected_face_count(), 128 - 4 + 64);

        // Strokes don't hit them; hidden faces don't hide what's behind.
        let left_half = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [50.0, 100.0],
        };
        let mut s = stroke(&doc);
        s.step(&doc, &left_half, DepthLimit::SURFACE, true);
        let hits = s.hits();
        assert!(!hits.contains_key(&front), "{hits:?}");
        assert!(hits[&back].iter().map(|w| w.count_ones()).sum::<u32>() > 0);
        let mut s = stroke(&doc);
        s.step(&doc, &left_half, DepthLimit::Off, true);
        assert!(!s.hits().contains_key(&front));
        assert_eq!(s.hits()[&back][0] & 0xf, 0);

        // Deleting selected faces keeps the rest's hidden and locked ones.
        apply(h, &mut doc, |d| select(d, front, vec![0xff00_ff00; 4]));
        apply(h, &mut doc, delete_selected_faces);
        let counts = doc.face_counts();
        assert_eq!((counts.hidden, counts.locked), (64, 4));
        assert_eq!(
            doc.layers()[0].mesh_scene().unwrap().stats().triangles,
            128 + 64
        );
        h.undo(&mut doc);
        assert_eq!(doc.face_counts().selected, 64);

        apply(h, &mut doc, unhide_all_faces);
        apply(h, &mut doc, unlock_all_faces);
        let counts = doc.face_counts();
        assert_eq!((counts.hidden, counts.locked), (0, 0));
        assert!(doc.drawn_faces().is_empty());
        h.undo(&mut doc);
        h.undo(&mut doc);
        assert_eq!(doc.face_counts().hidden, 64);
    }

    #[test]
    fn moving_faces_stretches_their_neighbours_and_keeps_the_selection() {
        use crate::primitive::{MeshDetail, Shape};
        use crate::transform::{Trs, transform_command};
        let cube = Shape::Box { size: Vec3::ONE }
            .triangles(MeshDetail::default(), Arc::new(Material::default()));
        let mut doc = doc(vec![cube]);
        // The layer is turned so its +Y (the box's top) points along world +Z.
        doc.layer_mut(0).transform = Trs {
            translation: Vec3::new(3.0, 0.0, 0.0),
            rotation: glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            scale: Vec3::ONE,
        };
        let key = doc.placed_primitives()[0].key;
        let h = &mut History::default();
        // The top face (+Y) is the third: triangles 4 and 5.
        let top = FaceHits::from([(key, vec![0b11_0000])]);
        apply(h, &mut doc, |d| {
            FaceChange::from_hits("t", d, &top, SelectionMode::Set)
        });
        let (stats, _) = doc.target_stats().unwrap();
        assert_eq!(stats.count, 4);
        assert!(
            (stats.mean - Vec3::new(3.0, 0.0, 0.5)).length() < 1e-5,
            "{}",
            stats.mean
        );

        let up = Mat4::from_translation(Vec3::Z);
        let command = transform_command(&doc, up, "Move").expect("faces move");
        h.execute(&mut doc, command);
        let p = &doc.layers()[0].mesh_scene().unwrap().nodes[0]
            .mesh
            .as_ref()
            .unwrap()
            .primitives[0];
        // The top moved up one, the sides' top edges with it.
        assert_eq!((p.min.y, p.max.y), (-0.5, 1.5));
        assert_eq!(p.triangle_count(), 12);
        let side_tops = p
            .positions
            .iter()
            .zip(&p.normals)
            .filter(|(v, n)| v[1] > 1.0 && n[1].abs() < 1e-5)
            .count();
        assert_eq!(side_tops, 8);
        // Side faces stay flat and square to their plane.
        for (v, n) in p.positions.iter().zip(&p.normals) {
            if (v[0].abs() - 0.5).abs() < 1e-5 && n[0].abs() > 0.5 {
                assert!((Vec3::from(*n).abs() - Vec3::X).length() < 1e-5, "{n:?}");
            }
        }
        // Still selected, so it can be moved again.
        assert_eq!(doc.selected_face_count(), 2);
        let mean = doc.target_stats().unwrap().0.mean;
        assert!((mean - Vec3::new(3.0, 0.0, 1.5)).length() < 1e-5, "{mean}");

        h.undo(&mut doc);
        let (_, max) = doc.mesh_bounds(Some(0)).unwrap();
        assert!((max.z - 0.5).abs() < 1e-5, "{max}");
        assert_eq!(doc.selected_face_count(), 2);
    }

    #[test]
    fn soft_moves_bend_the_faces_around_the_selection() {
        use crate::soft::SoftField;
        use crate::transform::transform_command_soft;
        // A ground grid (8 × 8 quads over -1..1, z = 0) and a separate one
        // beside it (x from 2), both in one layer.
        let mut beside = grid(8, 0.0);
        beside.positions.iter_mut().for_each(|v| v[0] += 3.0);
        let mut doc = doc(vec![grid(8, 0.0), beside]);
        let [ground, other] = [0, 1].map(|i| doc.placed_primitives()[i].key);
        let h = &mut History::default();
        // Lock the ground's last row of quads (triangles 112..128), then
        // select its quad at column 3, row 3 (over -0.25..0): triangles 54, 55.
        let last_row = vec![0, 0, 0, 0xffff_0000];
        apply(h, &mut doc, |d| {
            FaceChange::from_hits(
                "t",
                d,
                &FaceHits::from([(ground, last_row.clone())]),
                SelectionMode::Set,
            )
        });
        apply(h, &mut doc, lock_selected_faces);
        let quad = vec![0, 0b11 << 22, 0, 0];
        apply(h, &mut doc, |d| {
            FaceChange::from_hits(
                "t",
                d,
                &FaceHits::from([(ground, quad.clone())]),
                SelectionMode::Set,
            )
        });

        let field = Arc::new(SoftField::around_selection(&doc, 1.2).unwrap());
        let up = Mat4::from_translation(Vec3::Z);
        let command = transform_command_soft(&doc, up, "Move", Some(&field)).unwrap();
        crate::assert_undoes(&mut doc, command);
        let primitives: Vec<&Primitive> = doc.layers()[0]
            .mesh_scene()
            .unwrap()
            .nodes
            .iter()
            .map(|n| &n.mesh.as_ref().unwrap().primitives[0])
            .collect();
        let z_at = |p: &Primitive, x: f32, y: f32| {
            let i = p
                .positions
                .iter()
                .position(|v| (v[0] - x).abs() < 1e-4 && (v[1] - y).abs() < 1e-4)
                .unwrap();
            p.positions[i][2]
        };
        let p = primitives[0];
        // The selected quad's corners move all the way, the ground around it
        // part way (less farther out), the locked row (y = 0.75..1) not.
        assert_eq!(z_at(p, -0.25, 0.0), 1.0);
        let (near, far) = (z_at(p, 0.25, 0.0), z_at(p, 0.5, 0.0));
        assert!(near < 1.0 && far < near && far > 0.0, "{near} {far}");
        assert_eq!(z_at(p, 0.0, 0.75), 0.0, "held by the locked row");
        assert_eq!(z_at(p, 0.0, 1.0), 0.0, "locked");
        // Bent faces get normals from their new shape: tilted away from the
        // raised quad.
        let i = p
            .positions
            .iter()
            .position(|v| (v[0] - 0.5).abs() < 1e-4 && v[1].abs() < 1e-4)
            .unwrap();
        assert!(p.normals[i][0] > 0.05, "{:?}", p.normals[i]);
        // The grid beside it is out of reach: kept as it was.
        assert_eq!(primitives[1].id, other.primitive);
        // Still selected, still locked.
        assert_eq!(doc.selected_face_count(), 2);
        assert_eq!(doc.face_counts().locked, 16);
    }

    #[test]
    fn strokes_are_reused_while_nothing_they_depend_on_changes() {
        let mut doc = doc(vec![grid(4, 0.0)]);
        let (view, proj, size) = camera();
        let mut s = FaceStroke::new(&doc, view, proj, size, false);
        assert!(s.reusable(&doc, view, proj, size, false));
        // Selecting changes nothing it depends on.
        let key = doc.placed_primitives()[0].key;
        let hits = FaceHits::from([(key, vec![0b1])]);
        let h = &mut History::default();
        apply(h, &mut doc, |d| {
            FaceChange::from_hits("t", d, &hits, SelectionMode::Set)
        });
        assert!(s.reusable(&doc, view, proj, size, false));
        // Another camera, whole faces, or hidden faces do.
        let moved = Mat4::from_translation(Vec3::X) * view;
        assert!(!s.reusable(&doc, moved, proj, size, false));
        assert!(!s.reusable(&doc, view, proj, size, true));
        apply(h, &mut doc, hide_selected_faces);
        assert!(!s.reusable(&doc, view, proj, size, false));
        // Reset, it starts with no hits.
        s.step(
            &doc,
            &SelectionShape::Rect {
                min: [0.0; 2],
                max: [100.0; 2],
            },
            DepthLimit::Off,
            true,
        );
        s.reset();
        assert!(s.hits().is_empty());
    }

    /// Times the steps of selecting faces of a heavy mesh (2M triangles):
    /// `cargo test --release -p gw-core -- --ignored face_selection_timing --nocapture`.
    #[test]
    #[ignore]
    fn face_selection_timing() {
        use std::time::Instant;
        let mut doc = doc(vec![grid(1000, 0.0)]);
        let (view, proj, _) = camera();
        let size = [1600.0, 1000.0];
        let half = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [800.0, 1000.0],
        };
        let lasso = SelectionShape::Lasso(Arc::from(
            [[0.0, 0.0], [800.0, 0.0], [800.0, 1000.0], [0.0, 1000.0]].as_slice(),
        ));
        let time = |label: &str, f: &mut dyn FnMut()| {
            let start = Instant::now();
            f();
            eprintln!("{label}: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
        };
        let mut s = None;
        time("stroke new", &mut || {
            s = Some(FaceStroke::new(&doc, view, proj, size, false))
        });
        let mut s = s.unwrap();
        time("step box (Off)", &mut || {
            s.step(&doc, &half, DepthLimit::Off, true)
        });
        time("step lasso (Off)", &mut || {
            s.step(&doc, &lasso, DepthLimit::Off, true)
        });
        time("step box (Surface, first)", &mut || {
            s.step(&doc, &half, DepthLimit::SURFACE, true)
        });
        time("step box (Surface, again)", &mut || {
            s.step(&doc, &half, DepthLimit::SURFACE, true)
        });
        let mut w = None;
        time("stroke new (whole)", &mut || {
            w = Some(FaceStroke::new(&doc, view, proj, size, true))
        });
        let mut w = w.unwrap();
        time("step box (whole)", &mut || {
            w.step(&doc, &half, DepthLimit::Off, true)
        });
        time("step lasso (whole)", &mut || {
            w.step(&doc, &lasso, DepthLimit::Off, true)
        });
        s.step(&doc, &half, DepthLimit::Off, true);
        let mut preview = Vec::new();
        time("preview", &mut || {
            preview = s.preview(&doc, SelectionMode::Set)
        });
        let mut indices = Vec::new();
        time("marked indices", &mut || {
            indices = marked_indices(doc.placed_primitives()[0].primitive, &preview[0].1)
        });
        let mut change = None;
        time("change from hits", &mut || {
            change = FaceChange::from_hits("t", &doc, &s.hits(), SelectionMode::Set)
        });
        History::default().execute(&mut doc, Box::new(change.unwrap()));
        time("counts", &mut || {
            std::hint::black_box(doc.face_counts());
        });
        time("target stats", &mut || {
            std::hint::black_box(doc.target_stats());
        });
        eprintln!("{} faces selected", doc.selected_face_count());
    }

    #[test]
    fn previews_show_the_selection_a_stroke_makes() {
        let doc = doc(vec![grid(2, 0.0)]);
        let mut s = stroke(&doc);
        let all = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [100.0, 100.0],
        };
        s.step(&doc, &all, DepthLimit::Off, true);
        let preview = s.preview(&doc, SelectionMode::Set);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].1, [0xff]);
        assert!(s.preview(&doc, SelectionMode::Subtract).is_empty());
        let indices = marked_indices(doc.placed_primitives()[0].primitive, &[0b10]);
        assert_eq!(indices.len(), 3);
    }
}
