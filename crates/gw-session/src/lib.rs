//! An editing session: the document open, its undo history, whether it's
//! saved, and what happened to it, with neither a window nor a GPU.
//!
//! The app holds one [`Session`] and draws around it. The session never says
//! anything to the user: it returns what came of a call, for the app to word.

use std::sync::Arc;

use gw_core::{Base, Document, EditError, History, Named};
use gw_plugin_api::AppEvent;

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
    /// What happened since the plugins were last told, oldest first. The
    /// session adds what happens to the document; who holds it adds the
    /// rest (another tool picked), and takes them.
    pub events: Vec<AppEvent>,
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

    /// Makes `document`, opened as `name`, the one open, in place of the one
    /// before. It has nothing to save yet.
    pub fn open(&mut self, name: String, document: Document) {
        self.history.clear();
        self.document = Some(Arc::new(document));
        self.mark_saved();
        self.events.push(AppEvent::Opened { name });
    }

    /// Closes the document, if one is open.
    pub fn close(&mut self) {
        self.history.clear();
        self.saved = None;
        if self.document.take().is_some() {
            self.events.push(AppEvent::Closed);
        }
    }

    /// Makes an edit, as one undo step. Whether it changed the document
    /// (not while that's shared).
    ///
    /// # Errors
    ///
    /// If the edit doesn't fit the document (see [`History::apply`]), which
    /// is then as it was.
    pub fn apply(&mut self, named: Named) -> Result<bool, EditError> {
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            return Ok(false);
        };
        let name = named.name.clone();
        let changed = self.history.apply(doc, named)?;
        if changed {
            self.events.push(AppEvent::Edited { name });
        }
        Ok(changed)
    }

    /// Undoes the last edit. Whether there was one to undo.
    pub fn undo(&mut self) -> bool {
        let name = self.history.undo_name().map(str::to_owned);
        let (Some(name), Some(doc)) = (name, self.document.as_mut().and_then(Arc::get_mut)) else {
            return false;
        };
        let undone = self.history.undo(doc);
        if undone {
            self.events.push(AppEvent::Undone { name });
        }
        undone
    }

    /// Makes the last edit undone again. Whether there was one.
    pub fn redo(&mut self) -> bool {
        let name = self.history.redo_name().map(str::to_owned);
        let (Some(name), Some(doc)) = (name, self.document.as_mut().and_then(Arc::get_mut)) else {
            return false;
        };
        let redone = self.history.redo(doc);
        if redone {
            self.events.push(AppEvent::Redone { name });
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
