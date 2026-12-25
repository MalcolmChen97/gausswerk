//! What the app does when a job ends: its edit made, and what came of it
//! said, to the user and to the plugin that asked.

use eframe::egui;
use gw_plugin_api::{Answer, Message};

use super::toasts::Notice;
use super::{GausswerkApp, column, panel_infos, toasts};

/// How a job ended, for [`GausswerkApp::report_job`].
pub(super) struct JobEnd {
    notice: Notice,
    message: Message,
    /// What it left out, though it's done.
    warning: Option<Message>,
    /// The document's revision after its edit, if it made one.
    edited: Option<u64>,
    /// The command whose run it was, by title, if it failed.
    failed_command: Option<String>,
}

impl GausswerkApp {
    /// Advances the running job; once it has ended, makes its edit, then
    /// hands its result back to its plugin. Returns how it ended.
    pub(super) fn poll_job(&mut self, ctx: &egui::Context) -> Option<JobEnd> {
        // A finished job's edit waits until a project save has let go of
        // the document.
        if self.session.is_saving() {
            return None;
        }
        // The job running while the open command's run waits for its result
        // is the run's: noted before it can end.
        if let (Some(title), false) = (self.command_panel.command(), self.command_panel.applied())
            && self.command_panel.has_run()
        {
            self.jobs.note_command(title);
        }
        let finished = self.jobs.poll(ctx, self.render_state.as_ref())?;
        let mut edited = None;
        if let Some(named) = finished.edit {
            // Undo would take back the edit it answers with it, which the
            // toast doesn't name.
            let offers_undo = !named.joins;
            if self.apply_edit(named) && offers_undo {
                edited = self.session.document().map(|doc| doc.revision());
            }
        }
        if let Some(hand_back) = finished.hand_back {
            hand_back();
        }
        Some(JobEnd {
            notice: finished.notice,
            message: finished.message,
            warning: finished.warning,
            edited,
            failed_command: finished.failed_command,
        })
    }

    /// Says how a job ended: in a toast (with Undo for its edit), or in
    /// the header of the command panel it ran from. A command's failed run
    /// shows in its panel too, which then offers to try again; once the
    /// panel is closed, its toast offers to adjust it. What a job left out is
    /// a warning after that, its own toast: it stays while the other goes.
    pub(super) fn report_job(&mut self, mut end: JobEnd) {
        let warning = end.warning.take();
        self.report_end(end);
        if let Some(warning) = warning {
            self.toasts.push(Notice::Warning, warning);
        }
    }

    /// [`Self::report_job`] but for its warning.
    fn report_end(&mut self, end: JobEnd) {
        if end.edited.is_none() && end.message.text.is_empty() {
            return;
        }
        let failed_here = end
            .failed_command
            .as_deref()
            .is_some_and(|id| self.command_panel.command() == Some(id));
        if failed_here {
            self.command_panel.failed = Some(end.message.clone().into());
        }
        let toasted = if end.edited.is_none() {
            // A run that made no edit (a file saved, nothing found to do)
            // has no result in the document for its panel's header to
            // read: the panel is set up again, and the toast says it.
            self.toasts.status.clone_from(&end.message.text);
            self.toasts.push(end.notice, end.message);
            true
        } else {
            self.toast(end.notice, end.message)
        };
        if !toasted {
            return;
        }
        if let Some(revision) = end.edited {
            self.toasts.offer(toasts::Offer::Undo(revision));
        } else if let Some(id) = end.failed_command.filter(|_| !failed_here) {
            let panels = panel_infos(&mut self.registry);
            let title = column::Page::Panel(id.clone()).title(&panels).to_owned();
            self.toasts.offer(toasts::Offer::Adjust { id, title });
        }
    }

    /// Answers those who asked to hear when a job ends
    /// ([`gw_plugin_api::Request::JobEnded`]), for each job that has: after
    /// its edit and hand-back, which [`Self::poll_job`] makes as it ends.
    pub(super) fn answer_ended_jobs(&mut self) {
        let waiting = std::mem::take(&mut self.jobs.waiting);
        for (handle, asker, id) in waiting {
            match handle.outcome() {
                Some(outcome) => self.answer(asker, id, Answer::Job(outcome)),
                None => self.jobs.waiting.push((handle, asker, id)),
            }
        }
    }
}
