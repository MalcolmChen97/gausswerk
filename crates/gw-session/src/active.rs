//! Which layer and object are active, and what that has to do with the
//! selection, which lies in the active layer only (`docs/ux-grammar.md`).

use gw_core::{Edit, Faces, SelectionMode, Splats};
use gw_plugin_api::{ActiveObject, Busy};

use crate::Session;

/// What was asked waits, as edits do now ([`Busy`]): nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused;

impl Session {
    /// The object the sections adjust; `None` with no scene open.
    pub fn active_object(&self) -> Option<ActiveObject> {
        self.document().map(|doc| self.shared.active_object(doc))
    }

    /// Makes `layer` the active one; the transform target follows it.
    /// Which layer is active isn't an edit, but a selection in another one
    /// is cleared first, as an edit, whose undo brings it back with its
    /// layer. Whether it's `layer` now: not if there's no such layer.
    ///
    /// # Errors
    ///
    /// While edits wait and there's a selection to clear, or while the
    /// document is being saved.
    pub fn set_active_layer(&mut self, layer: usize, busy: &Busy) -> Result<bool, Refused> {
        let Some(doc) = self.document() else {
            return Ok(false);
        };
        if !doc.layers().get(layer).is_some_and(|l| !l.removed) {
            return Ok(false);
        }
        if layer != doc.active_layer() {
            self.clear_selection(busy)?;
            self.document_mut().ok_or(Refused)?.set_active_layer(layer);
            self.target.forget_current();
        }
        self.shared.active_object = None;
        Ok(true)
    }

    /// Makes `object` the active object, and its layer the active layer.
    /// Anything but a layer (a node, a crop volume, a measurement, the
    /// Scene) is picked instead of splats or faces: the selection is
    /// cleared. Whether it's `object` now: not if its layer is gone.
    ///
    /// # Errors
    ///
    /// As [`Self::set_active_layer`].
    pub fn set_active_object(
        &mut self,
        object: ActiveObject,
        busy: &Busy,
    ) -> Result<bool, Refused> {
        let part = !matches!(object, ActiveObject::Layer(_));
        // Before the layer changes: a refusal changes nothing.
        if part && self.has_selection() && !busy.allows_edits() {
            return Err(Refused);
        }
        if let Some(layer) = object.layer()
            && !self.set_active_layer(layer, busy)?
        {
            return Ok(false);
        }
        if part {
            self.clear_selection(busy)?;
        }
        self.shared.active_object = Some(object);
        Ok(true)
    }

    /// Whether any splat or face is selected.
    fn has_selection(&self) -> bool {
        self.document()
            .is_some_and(|doc| doc.selected_count() > 0 || doc.selected_face_count() > 0)
    }

    /// Clears the selection as an undoable edit, if there is one.
    fn clear_selection(&mut self, busy: &Busy) -> Result<(), Refused> {
        if !self.has_selection() {
            return Ok(());
        }
        if !busy.allows_edits() {
            return Err(Refused);
        }
        let mode = SelectionMode::Subtract;
        let none = Edit::Batch(vec![
            Edit::Select {
                splats: Splats::All,
                mode,
            },
            Edit::SelectFaces {
                faces: Faces::All,
                mode,
            },
        ]);
        // Made against the document as it is, it always fits.
        match self.edit("Clear Selection", none) {
            Ok(_) => Ok(()),
            Err(_) => Err(Refused),
        }
    }

    /// Hands the active object back to its layer when it's a part of one (a
    /// node, a crop volume), or to the active layer, where the selection
    /// lies, when it's a measurement or the Scene. For an edit that only
    /// selects (or selects nothing): Move then moves the selection, and the
    /// outline and handles of what it no longer moves go.
    pub(crate) fn hand_back_to_layer(&mut self) {
        if let (Some(object), Some(doc)) = (self.shared.active_object, self.document()) {
            let layer = object.layer().unwrap_or(doc.active_layer());
            self.shared.active_object = Some(ActiveObject::Layer(layer));
        }
    }

    /// Makes the layer the selection lies in the active one, after undo or
    /// redo brought a selection back, and an active part lets go of it, as
    /// when selecting.
    pub(crate) fn follow_selection(&mut self) {
        let Some(doc) = self.document_mut() else {
            return;
        };
        let splat = doc
            .selected_indices()
            .first()
            .map(|&i| usize::from(doc.layer_of()[i as usize]));
        let face = || doc.selected_faces().first().map(|(p, _)| p.key.layer);
        let Some(layer) = splat.or_else(face) else {
            return;
        };
        if layer != doc.active_layer() {
            doc.set_active_layer(layer);
            self.target.forget_current();
        }
        self.shared.active_object = Some(ActiveObject::Layer(layer));
    }
}

/// Whether `edit` changes the selection and nothing else.
pub(crate) fn only_selects(edit: &Edit) -> bool {
    match edit {
        Edit::Select { .. } | Edit::SelectFaces { .. } => true,
        Edit::Batch(parts) => !parts.is_empty() && parts.iter().all(only_selects),
        _ => false,
    }
}
