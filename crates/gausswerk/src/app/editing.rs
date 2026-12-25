//! Editing the scene: when edits run and when they wait, and what's said of
//! those refused or that didn't fit. What an edit does is the session's
//! ([`gw_session::Session`]), which says nothing to the user.

use glam::Mat4;
use gw_core::{Edit, EditError, Named};
use gw_plugin_api::{ActiveObject, Busy, StepKey};
use gw_session::Refused;

use super::{GausswerkApp, Notice};

impl GausswerkApp {
    /// Applies an edit through the undo history, or says why it couldn't.
    /// Returns whether it changed the document.
    pub(super) fn apply_edit(&mut self, named: Named) -> bool {
        let name = named.name.clone();
        let revision = |app: &Self| app.session.document().map(|doc| doc.revision());
        let joined = revision(self).filter(|_| named.joins);
        let made = self.session.apply(named);
        if let (Some(before), Some(after)) = (joined, revision(self)) {
            self.toasts.follow(before, after);
        }
        self.report_edit(&name, made)
    }

    /// Applies an edit in place of the last one made with `key` (see
    /// [`gw_session::Session::replace`]), and says why if it can't be.
    pub(super) fn replace_edit(&mut self, key: StepKey, named: Named) {
        let name = named.name.clone();
        let made = self.session.replace(key, named);
        self.report_edit(&name, made);
    }

    /// [`Self::apply_edit`] if edits can run now; else the instructions
    /// flash, if editing is paused. Whether it changed the document.
    pub(super) fn edit_if_free(&mut self, named: Named) -> bool {
        if self.can_edit() {
            self.apply_edit(named)
        } else {
            self.refused_edit();
            false
        }
    }

    /// Applies `edit`, made against the document as it is now, as one undo
    /// step named `name` (see [`Self::apply_edit`]).
    pub(super) fn edit(&mut self, name: impl Into<String>, edit: Edit) -> bool {
        let name = name.into();
        let made = self.session.edit(name.as_str(), edit);
        self.report_edit(&name, made)
    }

    /// Says why the edit `name` couldn't be made, if it couldn't. Whether it
    /// changed the document.
    fn report_edit(&mut self, name: &str, made: Result<bool, EditError>) -> bool {
        made.unwrap_or_else(|e| {
            self.notify(Notice::Error, format!("{name} not done: {e}"));
            false
        })
    }

    /// Applies a tool's transform of the target
    /// ([`gw_plugin_api::ToolAction::CommitTransform`]).
    pub(super) fn commit_transform(&mut self, delta: Mat4, name: &str) {
        if !self.tool_can_edit() {
            return;
        }
        let up_frame = self.camera_focus().up_frame;
        let moved = self.session.commit_transform(name, delta, up_frame);
        self.report_edit(name, moved);
    }

    /// Makes `layer` the active one ([`gw_session::Session::set_active_layer`]).
    /// Whether it is now.
    pub(super) fn set_active_layer(&mut self, layer: usize) -> bool {
        let set = self.session.set_active_layer(layer, &self.busy());
        self.unless_refused(set)
    }

    /// Makes `object` the active object, and its layer the active layer
    /// ([`gw_session::Session::set_active_object`]).
    pub(super) fn set_active_object(&mut self, object: ActiveObject) {
        let set = self.session.set_active_object(object, &self.busy());
        self.unless_refused(set);
    }

    /// Says that edits wait if the session refused for it
    /// ([`Self::refused_edit`]), which is false.
    fn unless_refused(&mut self, done: Result<bool, Refused>) -> bool {
        done.unwrap_or_else(|Refused| {
            self.refused_edit();
            false
        })
    }

    /// Records the walk scale (the slider's or the wheel's) as the document's
    /// `units_per_meter`, so it's saved with the project and isn't guessed
    /// again. Returns `false` if it has to wait (see [`Self::can_edit`]).
    pub(super) fn commit_units_per_meter(&mut self) -> bool {
        if !self.can_edit() {
            return false;
        }
        let new = Some(self.walk.settings.units_per_meter);
        let old = self
            .session
            .document()
            .and_then(|doc| doc.units_per_meter());
        if old != new {
            self.edit("Set Units", Edit::SetUnits { per_meter: new });
        }
        true
    }

    /// Edits wait for an in-flight selection, which was computed against the
    /// current state, and for a background job, whose edit will be made
    /// against the document it started from.
    pub(super) fn can_edit(&self) -> bool {
        self.session.document().is_some() && self.busy().allows_edits()
    }

    /// What keeps edits from running now, for the plugins'
    /// [`gw_plugin_api::EditorContext`].
    pub(super) fn busy(&self) -> Busy {
        Busy {
            selection: self.selecting.pending.is_some(),
            job: self.jobs.running().map(|(name, _)| name.to_owned()),
            saving: self.session.is_saving(),
            preview: self.viewport.preview.clone(),
        }
    }

    /// What keeps the active tool's edits from running: what keeps
    /// anyone's, but its own preview.
    pub(super) fn tool_busy(&self) -> Busy {
        Busy {
            preview: None,
            ..self.busy()
        }
    }

    /// Whether the active tool's edits run now: as [`Self::can_edit`], but
    /// its own preview doesn't stop them. Other edits that get this far
    /// came from the tool, as the others' contexts drop theirs meanwhile
    /// ([`gw_plugin_api::Busy::preview`]).
    pub(super) fn tool_can_edit(&self) -> bool {
        self.session.document().is_some() && self.tool_busy().allows_edits()
    }

    /// That editing is paused, and why, if it is: a job runs or a project
    /// is being saved (not the moment a selection takes, nor a command's
    /// preview, whose panel says so). The instructions say it.
    pub(super) fn paused(&self) -> Option<String> {
        self.session.document()?;
        if let Some((name, _)) = self.jobs.running() {
            Some(format!("Editing is paused while {name} runs."))
        } else {
            self.session
                .is_saving()
                .then(|| "Editing is paused while the project is saved.".to_owned())
        }
    }

    /// A key or click that would have changed the scene was held back: the
    /// instructions, which say editing is paused, flash, if it is; while a
    /// command's preview holds the scene, a remark says to apply or cancel
    /// it first. (Not for the moment a GPU selection takes: it ends by
    /// itself.)
    pub(super) fn refused_edit(&mut self) {
        if self.paused().is_some() {
            self.viewport.flash = true;
        } else if self.viewport.preview.is_some()
            && let Some(why) = self.why_no_edit()
        {
            self.say(why);
        }
    }

    /// Why [`Self::can_edit`] is false, for disabled items' tooltips.
    pub(super) fn why_no_edit(&self) -> Option<String> {
        if self.session.document().is_none() {
            Some("Open a file first.".into())
        } else {
            self.busy().why_no_edit()
        }
    }

    /// Undoes the active tool's last step if it has a pending edit (like a
    /// lattice being bent), else the last document edit.
    pub(super) fn undo(&mut self) {
        if !self.active_tool_mut().is_some_and(|t| t.undo()) {
            self.undo_document();
        }
    }

    pub(super) fn redo(&mut self) {
        if !self.active_tool_mut().is_some_and(|t| t.redo()) {
            self.redo_document();
        }
    }

    pub(super) fn undo_document(&mut self) {
        if self.can_edit() {
            self.session.undo();
        } else {
            self.refused_edit();
        }
    }

    pub(super) fn redo_document(&mut self) {
        if self.can_edit() {
            self.session.redo();
        } else {
            self.refused_edit();
        }
    }
}
