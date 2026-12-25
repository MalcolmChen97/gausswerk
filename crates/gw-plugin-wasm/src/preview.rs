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

use crate::answer::{Caller, Reply};
use crate::app_control::Request;
use crate::edit::{Labeled, Shown, ShownFilter, What};
use crate::{Action, Owner, shader_parts};

/// A plugin's previews, by whose they are.
#[derive(Default)]
pub(crate) struct Previews {
    kept: RefCell<BTreeMap<Owner, Kept>>,
    /// The panels shown this frame, by their ids.
    panels: RefCell<BTreeSet<String>>,
    /// The plugin's tool that's active, if one is.
    tool: RefCell<Option<Owner>>,
    /// Whose filter's preview was asked for last frame, so its stroke is
    /// under way, and whose this frame.
    selecting: RefCell<Option<Owner>>,
    asked: RefCell<Option<Owner>>,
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
    pub(crate) fn hear(&self, from: &Caller, reply: &mut Reply, key: impl Fn(u64) -> StepKey) {
        // A menu item's call opens none.
        let Some(from) = &from.owner else {
            return;
        };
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
                joins: false,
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
        self.kept.borrow_mut().insert(from.clone(), preview);
    }

    /// Whether `from` is the active tool or a panel.
    fn can_show(&self, from: &Owner) -> bool {
        matches!(from, Owner::Panel(_)) || self.tool.borrow().as_ref() == Some(from)
    }

    /// Whether `from` has a preview.
    pub(crate) fn has(&self, from: &Owner) -> bool {
        self.kept.borrow().contains_key(from)
    }

    /// Ends `from`'s preview, if it has one.
    pub(crate) fn end(&self, from: &Owner) {
        self.kept.borrow_mut().remove(from);
    }

    /// Notes that `tool` is the active one.
    pub(crate) fn tool_active(&self, tool: &Owner) {
        let mut active = self.tool.borrow_mut();
        if active.as_ref() != Some(tool) {
            *active = Some(tool.clone());
        }
    }

    /// Notes that `tool` was left, which ends its preview.
    pub(crate) fn tool_left(&self, tool: &Owner) {
        self.tool.borrow_mut().take_if(|active| active == tool);
        self.end(tool);
    }

    /// Whose filter's preview keeps edits from being made now, if one does.
    pub(crate) fn selecting(&self) -> Option<Owner> {
        // Finished this frame, it's the app's to read back.
        let under_way = !self.selected.get();
        self.selecting.borrow().clone().filter(|_| under_way)
    }

    /// Whether `from` can be told what the user does: edits can be made, or
    /// what keeps them from it is the filter it previews.
    pub(crate) fn hears(&self, from: &Owner, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() || self.selecting().is_some_and(|by| by == *from)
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
    pub(crate) fn show(&self, from: &Owner, ctx: &mut EditorContext<'_>) {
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
                *self.asked.borrow_mut() = Some(from.clone());
            }
        }
    }

    /// Notes that panel `id` is shown this frame, for
    /// [`Self::show_panels`].
    pub(crate) fn panel_shown(&self, id: &str) {
        self.panels.borrow_mut().insert(id.to_owned());
    }

    /// Whether panel `id` is shown this frame, until [`Self::show_panels`].
    pub(crate) fn is_shown(&self, id: &str) -> bool {
        self.panels.borrow().contains(id)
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
        self.kept.borrow_mut().retain(|from, kept| match from {
            Owner::Panel(id) => matches!(kept.what, What::Edits(_)) || shown.contains(id),
            Owner::Tool(_) => true,
        });
        for id in shown {
            self.show(&Owner::Panel(id), ctx);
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
        let hear = |from: &Owner| {
            let from = Caller::of(from, "Fit");
            previews.hear(&from, &mut hiding(&doc, None), |_| StepKey::new());
        };
        let tool = Owner::Tool("fit".into());
        previews.tool_active(&tool);
        hear(&tool);
        assert!(previews.has(&tool));
        previews.tool_left(&tool);
        assert!(!previews.has(&tool));
        hear(&tool);
        assert!(!previews.has(&tool));
        // A panel's waits for it to open.
        let panel = Owner::Panel("panel".into());
        hear(&panel);
        assert!(previews.has(&panel));
    }

    /// A panel and a tool may have one id and one name: each has a preview of
    /// its own, which the other's calls and leaving the tool don't end.
    #[test]
    fn a_tool_and_a_panel_of_one_name_have_a_preview_each() {
        let doc = Document::new(SplatCloud::with_capacity(0, 0), "test");
        let previews = Previews::default();
        let hear = |from: &Owner| {
            let from = Caller::of(from, "Fit");
            previews.hear(&from, &mut hiding(&doc, None), |_| StepKey::new());
        };
        let (tool, panel) = (Owner::Tool("fit".into()), Owner::Panel("fit".into()));
        // The tool isn't active, which is nothing to the panel.
        hear(&panel);
        assert!(previews.has(&panel) && !previews.has(&tool));
        previews.tool_active(&tool);
        hear(&tool);
        previews.tool_left(&tool);
        assert!(previews.has(&panel) && !previews.has(&tool));
    }

    /// Edits shown in place of a step take it back, with an edit of their own
    /// that makes nothing.
    #[test]
    fn a_preview_in_place_of_a_step_takes_it_back() {
        let doc = Document::new(SplatCloud::with_capacity(0, 0), "test");
        let previews = Previews::default();
        let mut reply = hiding(&doc, Some(7));
        assert!(reply.needs_edits());
        let panel = Owner::Panel("panel".into());
        previews.hear(&Caller::of(&panel, "Panel"), &mut reply, |_| StepKey::new());
        assert!(previews.has(&panel));
        let [back] = &reply.edits[..] else {
            panic!("one edit, not {:?}", reply.edits);
        };
        assert_eq!(
            (back.replaces, &back.edit),
            (Some(7), &Edit::Batch(Vec::new()))
        );
    }
}
