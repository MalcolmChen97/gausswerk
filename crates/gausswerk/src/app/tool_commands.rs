//! Commands with handles: a tool with a main action
//! ([`gw_plugin_api::Tool::action`]), such as Align, shows the command
//! panel while it's active, with its settings and the same footer as a
//! command with a panel: `Cancel  Esc` drops what was placed, the
//! action's button (`Enter`) applies it, and either way the tool used
//! before comes back, once the action is made: one that fails shows why in
//! the panel, its tool still active. Leaving it another way (picking a
//! tool, opening another command) keeps its work, as leaving any tool does.

use gw_plugin_api::{CommandAction, RunState};

use super::command_panel::{self, Main};
use super::{Asker, GausswerkApp, egui};

impl GausswerkApp {
    /// The main action of the tool `i`, if it's a command with handles,
    /// asked with the frame's context.
    pub(super) fn tool_action(&mut self, i: usize) -> Option<CommandAction> {
        let (camera, busy) = (self.camera_focus(), self.tool_busy());
        let mut actions = Vec::new();
        let editor = self.session.context(busy, camera, &mut actions)?;
        self.registry.tools_mut()[i].action(&editor)
    }

    /// Opens the command panel for the active tool if it's a command with
    /// handles, closing the open command; closes the panel once its tool
    /// isn't active (left without its buttons, keeping its work).
    pub(super) fn sync_tool_command(&mut self) {
        let active = self.tool.active;
        let open = self.command_panel.tool_command();
        if open.is_some() && open != active {
            self.command_panel.close_command();
            self.command_panel.tool_before = None;
        }
        if let Some(i) = active
            && open != Some(i)
            && self.tool_action(i).is_some()
        {
            self.command_panel.close_command();
            self.command_panel.open_tool(i);
        }
    }

    /// Leaves the open command with handles for the tool used before it:
    /// `cancel`, dropping what it placed ([`gw_plugin_api::Tool::cancel`]); otherwise
    /// keeping it, a pending edit applied ([`gw_plugin_api::Tool::take_pending`]).
    pub(super) fn leave_tool_command(&mut self, cancel: bool) {
        let Some(i) = self.command_panel.tool_command() else {
            return;
        };
        if cancel {
            self.registry.tools_mut()[i].cancel();
        }
        let before = self
            .command_panel
            .tool_before
            .take()
            .or_else(|| self.rest_tool());
        // While it's still the open command, so it isn't remembered as the
        // tool before the next one.
        self.set_tool(before.filter(|&b| b != i));
        self.command_panel.close_command();
    }

    /// Follows the action of the open command with handles `i` once it ran
    /// ([`gw_plugin_api::Tool::run_state`]). True when it's made: the tool
    /// is to be left. One that failed says why, and can be tried again.
    fn settle_tool_run(&mut self, i: usize) -> bool {
        if !self.command_panel.tool_working {
            return false;
        }
        let state = self.registry.tools_mut()[i].run_state();
        self.command_panel.tool_working = state == RunState::Working;
        if let RunState::Failed(why) = &state {
            self.command_panel.failed = Some(why.clone().into());
        }
        state == RunState::Made
    }

    /// The command panel of the command with handles `i`: its name, its
    /// settings ([`gw_plugin_api::Tool::options_ui`]) and its footer. Returns where it is.
    pub(super) fn tool_command_panel(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        i: usize,
    ) -> egui::Rect {
        // The axes editor stands in for the tool meanwhile.
        if self.axes.editing {
            return egui::Rect::NOTHING;
        }
        let Some(action) = self.tool_action(i) else {
            return egui::Rect::NOTHING;
        };
        let (camera, busy) = (self.camera_focus(), self.tool_busy());
        let can_edit = self.tool_can_edit();
        let enter = std::mem::take(&mut self.command_panel.apply_key);
        let (icon, name) = {
            let tool = &self.registry.tools_mut()[i];
            (tool.about().icon.to_owned(), tool.about().name.to_owned())
        };
        let leave = self.command_leave();
        // Before drawing: an action made since the last frame leaves.
        let mut made = self.settle_tool_run(i);
        let mut cancel = false;
        let shown = self.command_area(ctx, rect, |app, ui| {
            cancel = app.command_header(ui, &icon, &name);
            // Folded, its handles still work, and Enter and Escape.
            let open = !app.command_panel.folded;
            super::folding::fold_body(ui, egui::Id::new(("tool command body", i)), open, |ui| {
                ui.add_space(4.0);
                let tool = &mut app.registry.tools_mut()[i];
                let Some(mut editor) = app.session.context(busy, camera, &mut app.frame_actions)
                else {
                    return;
                };
                editor.set_asker(Some(Asker::Tool(i)));
                egui::ScrollArea::vertical()
                    .id_salt(("tool command", i))
                    .max_height(rect.height() * command_panel::MAX_SHARE)
                    .show(ui, |ui| tool.options_ui(ui, &mut editor));
                ui.separator();
                if let Some(failure) = &mut app.command_panel.failed {
                    failure.ui(ui);
                }
                if !action.outcome.is_empty() {
                    // What applying would make.
                    ui.label(&action.outcome);
                }
                let why_not = if can_edit {
                    action.why_not.as_deref()
                } else {
                    Some("Wait for the running job to finish.")
                };
                let label = if app.command_panel.failed.is_some() {
                    "Try again"
                } else if action.label.is_empty() {
                    "Apply"
                } else {
                    action.label.as_str()
                };
                let main = Main {
                    label,
                    hint: &action.hint,
                    can: why_not.is_none() && !app.command_panel.tool_working,
                    why_not,
                };
                let (left, run) =
                    command_panel::footer_buttons(ui, leave, Some(&main), enter && !made);
                cancel |= left;
                if run {
                    app.command_panel.failed = None;
                    tool.run_action(&mut editor);
                    app.command_panel.tool_working = true;
                    made = app.settle_tool_run(i);
                }
            });
        });
        if cancel || made {
            self.leave_tool_command(cancel);
            // What it drew over the viewport goes.
            ctx.request_repaint();
        }
        shown
    }
}
