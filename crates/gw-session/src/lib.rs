//! An editing session: the document open, its undo history, whether it's
//! saved, and what happened to it, with neither a window nor a GPU.
//!
//! The app holds one [`Session`] and draws around it. The session never says
//! anything to the user: it returns what came of a call, for the app to word.

#![warn(clippy::excessive_nesting)]

use std::sync::Arc;

use gw_core::faces::FaceCounts;
use gw_core::{Base, Dirty, Document, Edit, EditError, History, Named, StateCounts, StepId};
use gw_plugin_api::{AppEvent, Busy, CameraFocus, EditorContext, StepKey, ToolAction};

pub use self::active::Refused;
pub use self::shared::Shared;

mod active;
pub mod framing;
mod shared;
mod target;
mod testing;

/// The document open, if one is, and everything about editing it that
/// doesn't take a window.
#[derive(Default)]
pub struct Session {
    /// Shared with a project save while one is written
    /// ([`Self::is_saving`]): changes take it with `Arc::get_mut`, which
    /// gives it only while nothing else holds a share.
    document: Option<Arc<Document>>,
    history: History,
    /// The document as it was opened, or last saved as a project.
    saved: Option<Base>,
    /// The steps made with a key, oldest first. By step rather than by the
    /// document's revision, which undo and redo move on: a step redone, or
    /// the last again since a later one was undone, is still its key's.
    keyed: Vec<(StepId, StepKey)>,
    /// What happened since the plugins were last told, oldest first. The
    /// session adds what happens to the document; who holds it adds the
    /// rest (another tool picked), and takes them.
    pub events: Vec<AppEvent>,
    /// What plugins are lent beside the document ([`Self::context`]).
    pub shared: Shared,
    target: target::Target,
}

impl Session {
    /// The document, to read; `None` with no scene open.
    pub fn document(&self) -> Option<&Document> {
        self.document.as_deref()
    }

    /// A share of the document, for work that outlives a borrow of the
    /// session. It can't change until the share is dropped.
    pub fn share(&self) -> Option<Arc<Document>> {
        self.document.clone()
    }

    /// The document, for what isn't an edit (which layer is active, what
    /// the GPU has yet to be sent): edits go through [`Self::apply`], which
    /// can undo them. `None` with no scene open, or while it's shared.
    pub fn document_mut(&mut self) -> Option<&mut Document> {
        self.document.as_mut().and_then(Arc::get_mut)
    }

    /// The steps that can be undone and redone.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// The context tools, panels and menu items get. What they ask for goes
    /// into `actions`. `None` with no scene open.
    ///
    /// It borrows the session alone, so the caller can use what else it has
    /// (its plugins, say) alongside; the document is the context's to hand
    /// out meanwhile ([`EditorContext::document`]).
    pub fn context<'a>(
        &'a mut self,
        busy: Busy,
        camera: CameraFocus,
        actions: &'a mut Vec<ToolAction>,
    ) -> Option<EditorContext<'a>> {
        let target = self.transform_target(camera.up_frame)?;
        let doc = self.document.as_deref()?;
        Some(self.shared.context(doc, busy, target, camera, actions))
    }

    /// Takes what changed in the document since the last call, for what
    /// mirrors it (the GPU) to follow. `None` with no scene open, or while
    /// it's shared: what changed is kept until it isn't.
    pub fn take_dirty(&mut self) -> Option<Dirty> {
        let dirty = self.document_mut()?.take_dirty();
        self.shared.sh_usage.mark(&dirty);
        Some(dirty)
    }

    /// Counts the splats and faces selected, hidden and locked again
    /// ([`Shared::counts`]).
    pub fn count_states(&mut self) {
        if let Some(doc) = self.document.as_deref() {
            self.shared.counts = doc.state_counts();
            self.shared.face_counts = doc.face_counts();
        }
    }

    /// Counts some of the SH bands the layers use ([`Shared::sh_usage`]).
    /// Whether there's more to count: call it again next frame.
    pub fn count_sh_usage(&mut self) -> bool {
        self.document
            .as_deref()
            .is_some_and(|doc| self.shared.sh_usage.update(doc))
    }

    /// Makes `document`, opened as `name`, the one open, in place of the one
    /// before. It has nothing to save yet.
    pub fn open(&mut self, name: String, document: Document) {
        self.forget_document();
        self.document = Some(Arc::new(document));
        self.mark_saved();
        self.events.push(AppEvent::Opened { name });
    }

    /// Closes the document, if one is open.
    pub fn close(&mut self) {
        self.forget_document();
        self.saved = None;
        if self.document.take().is_some() {
            self.events.push(AppEvent::Closed);
        }
    }

    /// Forgets what was worked out from the document, before another takes
    /// its place.
    fn forget_document(&mut self) {
        self.history.clear();
        self.keyed.clear();
        self.target = target::Target::default();
        self.shared.histograms = None;
        self.shared.counts = StateCounts::default();
        self.shared.face_counts = FaceCounts::default();
    }

    /// Makes `edit`, made against the document as it is now, as one undo
    /// step named `name` ([`Self::apply`]).
    ///
    /// # Errors
    ///
    /// As [`Self::apply`].
    pub fn edit(&mut self, name: impl Into<String>, edit: Edit) -> Result<bool, EditError> {
        match self.document() {
            Some(doc) => self.apply(Named::new(name, edit, doc)),
            None => Ok(false),
        }
    }

    /// Makes an edit, as one undo step. Whether it changed the document
    /// (not while that's shared). One that only selects makes a layer the
    /// active object again. One that joins the last step ([`Named::joins`])
    /// does neither that, as it isn't the user's, nor tells of an event:
    /// plugins that answer each other's edits would never be done.
    ///
    /// # Errors
    ///
    /// If the edit doesn't fit the document (see [`History::apply`]), which
    /// is then as it was.
    pub fn apply(&mut self, named: Named) -> Result<bool, EditError> {
        let joins = named.joins;
        if !joins && active::only_selects(&named.edit) && !self.is_saving() {
            self.hand_back_to_layer();
        }
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            return Ok(false);
        };
        let name = named.name.clone();
        let changed = self.history.apply(doc, named)?;
        if changed && !joins {
            self.events.push(AppEvent::Edited { name });
        }
        Ok(changed)
    }

    /// Makes an edit as [`Self::apply`], in place of the last step made with
    /// `key` if that's the last one made ([`EditorContext::replace_edit`]).
    /// Whether the document changed.
    ///
    /// # Errors
    ///
    /// As [`Self::apply`]. The step it would have replaced stays then.
    pub fn replace(&mut self, key: StepKey, named: Named) -> Result<bool, EditError> {
        let taken_back = self.take_back(key);
        match self.apply(named) {
            Ok(made) => {
                if made {
                    self.mark_replaceable(key);
                }
                Ok(made || taken_back)
            }
            Err(e) => {
                if taken_back {
                    self.redo();
                }
                Err(e)
            }
        }
    }

    /// Undoes the last step if it was made with `key`, for another in its
    /// place. Whether it did.
    pub fn take_back(&mut self, key: StepKey) -> bool {
        let last = self.history.last_step();
        last.is_some_and(|step| self.keyed.contains(&(step, key)))
            && self.step_back(|name| AppEvent::Replaced { name })
    }

    /// Notes that the last step was made with `key`, for the next one with it
    /// to replace.
    pub fn mark_replaceable(&mut self, key: StepKey) {
        let Some(last) = self.history.last_step() else {
            return;
        };
        // A new step drops the undone ones, whose keys go with them.
        self.keyed
            .retain(|(step, _)| *step != last && self.history.is_done(*step));
        self.keyed.push((last, key));
    }

    /// Undoes the last edit. A selection it brings back has its layer active
    /// again. Whether there was one to undo.
    pub fn undo(&mut self) -> bool {
        self.step_back(|name| AppEvent::Undone { name })
    }

    /// Undoes the last edit, told as `event` of its name.
    fn step_back(&mut self, event: fn(String) -> AppEvent) -> bool {
        let name = self.history.undo_name().map(str::to_owned);
        let (Some(name), Some(doc)) = (name, self.document.as_mut().and_then(Arc::get_mut)) else {
            return false;
        };
        let undone = self.history.undo(doc);
        if undone {
            self.events.push(event(name));
            self.follow_selection();
            // Update asks a command about the document, and runs it, in the
            // frame it undoes the last result in.
            self.count_states();
        }
        undone
    }

    /// Makes the last edit undone again, as [`Self::undo`] undoes one.
    /// Whether there was one.
    pub fn redo(&mut self) -> bool {
        let name = self.history.redo_name().map(str::to_owned);
        let (Some(name), Some(doc)) = (name, self.document.as_mut().and_then(Arc::get_mut)) else {
            return false;
        };
        let redone = self.history.redo(doc);
        if redone {
            self.events.push(AppEvent::Redone { name });
            self.follow_selection();
            self.count_states();
        }
        redone
    }

    /// Whether a project save is writing the document, which then can't
    /// change until it's done.
    pub fn is_saving(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| Arc::strong_count(doc) > 1)
    }

    /// Whether the document has changed since it was opened or saved as a
    /// project.
    pub fn has_unsaved_changes(&self) -> bool {
        self.document()
            .is_some_and(|doc| self.saved != Some(Base::of(doc)))
    }

    /// Notes that the document, as it is now, has nothing to save.
    pub fn mark_saved(&mut self) {
        self.saved = self.document().map(|doc| Base::of(doc));
    }

    /// Notes that the document as it was at `base` was saved as a project
    /// at `path`. False if it's no longer the one open: another may have
    /// been opened while the file was written, whose file it isn't.
    pub fn saved_as(&mut self, base: Base, path: String) -> bool {
        let open = self.document().is_some_and(|doc| doc.id() == base.document);
        if open {
            self.saved = Some(base);
            self.events.push(AppEvent::Saved { path });
        }
        open
    }
}

#[cfg(test)]
mod tests;
