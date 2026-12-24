//! The previews a plugin's tools and panels show (`editing.open-preview`):
//! edits shown without being made, or what a filter would select. A native
//! plugin asks for its preview at each frame; a sandboxed one is only called
//! when something happens, so the host keeps its last and asks for it
//! ([`EditorContext::preview`], [`EditorContext::select`]) in its place, until
//! it shows another or makes an edit.
//!
//! Each call makes its preview anew. A step kept open from call to call,
//! refilled and then closed, would need rules for which later calls' edits are
//! its own, what an undo meanwhile does to it, and what becomes of a handle
//! the plugin forgets.
//!
//! A filter's preview is a selection stroke that isn't finished, during which
//! the app makes no edits ([`EditorContext::can_edit`]), its plugin's
//! neither. So the plugin that previews it goes on being called, and what it
//! answers is done if it goes on with the selection; for anything else the
//! preview ends first, and the answer waits until the app has let go of the
//! stroke ([`Previews::selecting`]).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gw_plugin_api::gw_core::{Base, Document, Edit, Preview, SelectionShape, ShaderFilter};
use gw_plugin_api::{EditorContext, SelectionStep, StepKey};

use crate::answer::Reply;
use crate::app_control::Request;
use crate::edit::{Labeled, Shown, ShownFilter, What};
use crate::{Action, shader_parts};

/// A plugin's previews, by whose they are: a tool's name or a panel's title,
/// as its answers have it (`Answer::from`).
#[derive(Default)]
pub(crate) struct Previews {
    kept: RefCell<BTreeMap<String, Kept>>,
    /// The panels shown this frame.
    panels: RefCell<BTreeSet<String>>,
    /// The plugin's tools, and the one of them that's active.
    tools: RefCell<BTreeSet<String>>,
    tool: RefCell<Option<String>>,
    /// Whose filter's preview was asked for last frame, so its stroke is
    /// under way, and whose this frame.
    selecting: RefCell<Option<String>>,
    asked: RefCell<Option<String>>,
    /// A selection by a filter was asked for this frame: the app takes one
    /// step a frame, so a preview would replace it.
    selected: Cell<bool>,
}

struct Kept {
    what: What,
    /// The key of the step a filter is shown in place of.
    replaces: Option<StepKey>,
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
        let fits = self.base.document == doc.id()
            && match &self.what {
                What::Edits(edits) => {
                    let mut shown = Preview::default();
                    (edits.iter()).all(|edit| shown.add(doc, edit.clone()).is_ok())
                }
                What::Filter(_) => true,
            };
        self.fits = fits.then_some(revision);
        fits
    }
}

impl Previews {
    /// Takes what `reply`, to a call of `from`'s, says of its preview: the
    /// one it opened, or none any more if it changes the document, which is
    /// then as the preview had it. Call it where the reply's edits are made,
    /// so that neither shows without the other. `key` gives the app's key for
    /// a `replace-preview`'s.
    ///
    /// One opened for a tool that was left since (in `answered`, whenever the
    /// answer came) isn't kept: the tool would show it when it's picked again.
    pub(crate) fn hear(&self, from: &str, reply: &mut Reply, key: impl Fn(u64) -> StepKey) {
        let moves = |r: &Request| matches!(r, Request::CommitTransform(..));
        let selects = |a: &Action| matches!(a, Action::SelectByFilter { .. });
        let changes = !reply.edits.is_empty()
            || reply.requests.iter().any(moves)
            || reply.actions.iter().any(selects);
        let Some(Shown { what, replaces }) = reply.preview.take() else {
            if changes {
                self.end(from);
            }
            return;
        };
        // For a filter, the app does it when the stroke begins.
        if let (What::Edits(_), Some(key)) = (&what, replaces) {
            reply.edits.push(Labeled {
                label: String::new(),
                edit: Edit::Batch(Vec::new()),
                replaces: Some(key),
            });
        }
        let nothing = matches!(&what, What::Edits(edits) if edits.is_empty());
        if nothing || !self.can_show(from) {
            self.end(from);
            return;
        }
        let preview = Kept {
            what,
            replaces: replaces.map(key),
            base: reply.base,
            fits: None,
        };
        self.kept.borrow_mut().insert(from.to_owned(), preview);
    }

    /// Whether `from` is the active tool or, as only those of tools and
    /// panels open previews, a panel.
    fn can_show(&self, from: &str) -> bool {
        self.tool.borrow().as_deref() == Some(from) || !self.tools.borrow().contains(from)
    }

    /// Whether `from` has a preview.
    pub(crate) fn has(&self, from: &str) -> bool {
        self.kept.borrow().contains_key(from)
    }

    /// Ends `from`'s preview, if it has one.
    pub(crate) fn end(&self, from: &str) {
        self.kept.borrow_mut().remove(from);
    }

    /// Notes that the plugin has a tool `name`.
    pub(crate) fn add_tool(&self, name: &str) {
        self.tools.borrow_mut().insert(name.to_owned());
    }

    /// Whether `from` is one of the plugin's tools.
    pub(crate) fn is_tool(&self, from: &str) -> bool {
        self.tools.borrow().contains(from)
    }

    /// Notes that tool `name` is the active one.
    pub(crate) fn tool_active(&self, name: &str) {
        let mut tool = self.tool.borrow_mut();
        if tool.as_deref() != Some(name) {
            *tool = Some(name.to_owned());
        }
    }

    /// Notes that tool `name` was left, which ends its preview.
    pub(crate) fn tool_left(&self, name: &str) {
        self.tool.borrow_mut().take_if(|tool| tool == name);
        self.end(name);
    }

    /// Whose filter's preview keeps edits from being made now, if one does.
    pub(crate) fn selecting(&self) -> Option<String> {
        // Finished this frame, it's the app's to read back.
        let under_way = !self.selected.get();
        self.selecting.borrow().clone().filter(|_| under_way)
    }

    /// Whether `from` can be told what the user does: edits can be made, or
    /// what keeps them from it is the filter it previews.
    pub(crate) fn hears(&self, from: &str, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() || self.selecting().is_some_and(|by| by == from)
    }

    /// Notes that a selection by a filter was asked for.
    pub(crate) fn note_selection(&self) {
        self.selected.set(true);
    }

    /// Ends the frame, once its previews were asked for.
    pub(crate) fn end_frame(&self) {
        self.selecting.replace(self.asked.take());
        self.selected.set(false);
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
        match &kept.what {
            What::Edits(edits) => {
                for edit in edits {
                    ctx.preview(edit.clone());
                }
            }
            // Kept for when the app has read back another selection, or a job
            // has ended.
            What::Filter(_) if self.selected.get() || !self.hears(from, ctx) => {}
            What::Filter(filter) => {
                ctx.select(preview_step(filter, kept.replaces));
                *self.asked.borrow_mut() = Some(from.to_owned());
            }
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
    ///
    /// A closed panel's edits wait until it opens again, but a filter ends: it
    /// would keep the scene from being edited as soon as the panel opened.
    pub(crate) fn show_panels(&self, ctx: &mut EditorContext<'_>) {
        let shown = std::mem::take(&mut *self.panels.borrow_mut());
        self.kept.borrow_mut().retain(|from, kept| {
            matches!(kept.what, What::Edits(_)) || self.is_tool(from) || shown.contains(from)
        });
        for title in shown {
            self.show(&title, ctx);
        }
    }
}

/// The step that previews `filter` for a frame, in place of the step made
/// with `replaces`.
fn preview_step(filter: &ShownFilter, replaces: Option<StepKey>) -> SelectionStep {
    let (source, params) = shader_parts(filter.shader.clone());
    SelectionStep {
        mode: filter.mode,
        finish: false,
        label: Some(filter.label.clone()),
        amend: replaces,
        ..SelectionStep::new(SelectionShape::Shader(Arc::new(ShaderFilter {
            source,
            params,
        })))
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::{LayerChange, SplatCloud};

    use super::*;

    /// What a call that opened a preview of `doc` without its layer gives.
    fn hiding(doc: &Document, replaces: Option<u64>) -> Reply {
        let hide = Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Visible(false),
        };
        Reply {
            actions: Vec::new(),
            edits: Vec::new(),
            preview: Some(Shown {
                what: What::Edits(vec![hide]),
                replaces,
            }),
            job: None,
            requests: Vec::new(),
            asks: Vec::new(),
            base: Base::of(doc),
        }
    }

    /// The answer to what a tool asked comes when it comes: after the tool
    /// was left, it shows nothing, then or when the tool is picked again.
    #[test]
    fn a_preview_for_a_tool_left_since_isnt_kept() {
        let doc = Document::new(SplatCloud::with_capacity(0, 0), "test");
        let previews = Previews::default();
        previews.add_tool("Fit");
        let hear = |from| previews.hear(from, &mut hiding(&doc, None), |_| StepKey::new());
        previews.tool_active("Fit");
        hear("Fit");
        assert!(previews.has("Fit"));
        previews.tool_left("Fit");
        assert!(!previews.has("Fit"));
        hear("Fit");
        assert!(!previews.has("Fit"));
        // A panel's waits for it to open.
        hear("Panel");
        assert!(previews.has("Panel"));
    }

    /// Edits shown in place of a step take it back, with an edit of their own
    /// that makes nothing.
    #[test]
    fn a_preview_in_place_of_a_step_takes_it_back() {
        let doc = Document::new(SplatCloud::with_capacity(0, 0), "test");
        let previews = Previews::default();
        let mut reply = hiding(&doc, Some(7));
        assert!(reply.needs_edits());
        previews.hear("Panel", &mut reply, |_| StepKey::new());
        assert!(previews.has("Panel"));
        let [back] = &reply.edits[..] else {
            panic!("one edit, not {:?}", reply.edits);
        };
        assert_eq!(
            (back.replaces, &back.edit),
            (Some(7), &Edit::Batch(Vec::new()))
        );
    }
}
