//! The previews a plugin's tools and panels show (`editing.open-preview`):
//! edits shown without being made. A native plugin asks for its preview at
//! each frame; a sandboxed one is only called when something happens, so the
//! host keeps its last and asks for it ([`EditorContext::preview`]) in its
//! place, until it shows another or makes an edit.
//!
//! Each call makes its preview anew. A step kept open from call to call,
//! refilled and then closed, would need rules for which later calls' edits are
//! its own, what an undo meanwhile does to it, and what becomes of a handle
//! the plugin forgets.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use gw_plugin_api::EditorContext;
use gw_plugin_api::gw_core::{Base, Document, Edit, Preview};

use crate::answer::Reply;
use crate::app_control::Request;

/// A plugin's previews, by whose they are: a tool's name or a panel's title,
/// as its answers have it (`Answer::from`).
#[derive(Default)]
pub(crate) struct Previews {
    kept: RefCell<BTreeMap<String, Kept>>,
    /// The panels shown this frame.
    panels: RefCell<BTreeSet<String>>,
}

struct Kept {
    edits: Vec<Edit>,
    /// The document of the call that asked for it.
    base: Base,
    /// The revision ([`crate::host::revision`]) it was last found to fit.
    fits: Option<u64>,
}

impl Kept {
    /// Whether its edits could still be made on `doc`.
    fn fits(&mut self, doc: &Document) -> bool {
        let revision = crate::host::revision(doc);
        if self.fits == Some(revision) {
            return true;
        }
        let mut shown = Preview::default();
        let fits = self.base.document == doc.id()
            && (self.edits.iter()).all(|edit| shown.add(doc, edit.clone()).is_ok());
        self.fits = fits.then_some(revision);
        fits
    }
}

impl Previews {
    /// Takes what `reply`, to a call of `from`'s, says of its preview: the
    /// one it opened, or none any more if it changes the document, which is
    /// then as the preview had it. Call it where the reply's edits are made,
    /// so that neither shows without the other.
    pub(crate) fn hear(&self, from: &str, reply: &mut Reply) {
        let moves = |r: &Request| matches!(r, Request::CommitTransform(..));
        let edits = !reply.edits.is_empty() || reply.requests.iter().any(moves);
        let mut kept = self.kept.borrow_mut();
        match reply.preview.take() {
            Some(edits) if !edits.is_empty() => {
                let preview = Kept {
                    edits,
                    base: reply.base,
                    fits: None,
                };
                kept.insert(from.to_owned(), preview);
            }
            Some(_) => {
                kept.remove(from);
            }
            None if edits => {
                kept.remove(from);
            }
            None => {}
        }
    }

    /// Whether `from` has a preview.
    pub(crate) fn has(&self, from: &str) -> bool {
        self.kept.borrow().contains_key(from)
    }

    /// Drops `from`'s preview, if it has one.
    pub(crate) fn drop(&self, from: &str) {
        self.kept.borrow_mut().remove(from);
    }

    /// Asks for `from`'s preview this frame, if it has one that still fits
    /// the document; one that doesn't is dropped.
    pub(crate) fn show(&self, from: &str, ctx: &mut EditorContext<'_>) {
        let mut all = self.kept.borrow_mut();
        let Some(kept) = all.get_mut(from) else {
            return;
        };
        if !kept.fits(ctx.document()) {
            all.remove(from);
            return;
        }
        for edit in &kept.edits {
            ctx.preview(edit.clone());
        }
    }

    /// Notes that panel `title` is shown this frame, for
    /// [`Self::show_panels`].
    pub(crate) fn panel_shown(&self, title: &str) {
        self.panels.borrow_mut().insert(title.to_owned());
    }

    /// Whether panel `title` is shown this frame, until [`Self::show_panels`].
    pub(crate) fn is_shown(&self, title: &str) -> bool {
        self.panels.borrow().contains(title)
    }

    /// Asks for the previews of the panels shown this frame. From the frame
    /// hook, after the answers it does: asked for by the panel, which is
    /// drawn before them, a preview would show once more over the edit that
    /// ends it.
    pub(crate) fn show_panels(&self, ctx: &mut EditorContext<'_>) {
        for title in std::mem::take(&mut *self.panels.borrow_mut()) {
            self.show(&title, ctx);
        }
    }
}
