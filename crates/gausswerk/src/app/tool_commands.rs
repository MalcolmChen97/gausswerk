//! Commands with handles: a tool with a main action
//! ([`gw_plugin_api::Tool::action`]), such as Align, shows the command
//! panel while it's active, with its settings and the same footer as a
//! command with a panel: `Cancel  Esc` drops what was placed, the
//! action's button (`Enter`) applies it, and either way the tool used
//! before comes back. Leaving it another way (picking a tool, opening
//! another command) keeps its work, as leaving any tool does.

use gw_plugin_api::CommandAction;

use super::command_panel::{self, Main};
use super::*;

impl GausswerkApp {
    /// The main action of the tool `i`, if it's a command with handles,
    /// asked with the frame's context.
    pub(super) fn tool_action(&mut self, i: usize) -> Option<CommandAction> {
        let (camera, busy, target) = (
            self.camera_focus(),
            self.tool_busy(),
            self.transform_target(),
        );
        let (Some(doc), Some(target)) = (self.session.document(), target) else {
            return None;
        };
        let mut actions = Vec::new();
        let editor = self.shared.context(doc, busy, target, camera, &mut actions);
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

    /// The command panel of the command with handles `i`: its name, its
    /// settings ([`gw_plugin_api::Tool::options_ui`]) and its footer. Returns where it is.
    pub(super) fn tool_command_panel(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        i: usize,
    ) -> egui::Rect {
        // The axes editor stands in for the tool meanwhile.
        if self.target.editing_axes {
            return egui::Rect::NOTHING;
        }
        let Some(action) = self.tool_action(i) else {
            return egui::Rect::NOTHING;
        };
        let (camera, busy, target) = (
            self.camera_focus(),
            self.tool_busy(),
            self.transform_target(),
        );
        let Some(target) = target else {
            return egui::Rect::NOTHING;
        };
        let can_edit = self.tool_can_edit();
        let enter = std::mem::take(&mut self.command_panel.apply_key);
        let (icon, name) = {
            let tool = &self.registry.tools_mut()[i];
            (tool.about().icon.to_owned(), tool.about().name.to_owned())
        };
        let leave = self.command_leave();
        let (mut cancel, mut run) = (false, false);
        let shown = self.command_area(ctx, rect, |app, ui| {
            cancel = app.command_header(ui, &icon, &name);
            // Folded, its handles still work, and Enter and Escape.
            let open = !app.command_panel.folded;
            super::folding::fold_body(ui, egui::Id::new(("tool command body", i)), open, |ui| {
                let Some(doc) = app.session.document() else {
                    return;
                };
                ui.add_space(4.0);
                let tool = &mut app.registry.tools_mut()[i];
                let mut editor =
                    app.shared
                        .context(doc, busy, target, camera, &mut app.frame_actions);
                editor.set_asker(Some(Asker::Tool(i)));
                egui::ScrollArea::vertical()
                    .id_salt(("tool command", i))
                    .max_height(rect.height() * command_panel::MAX_SHARE)
                    .show(ui, |ui| tool.options_ui(ui, &mut editor));
                ui.separator();
                if !action.outcome.is_empty() {
                    // What applying would make.
                    ui.label(&action.outcome);
                }
                let why_not = if can_edit {
                    action.why_not.as_deref()
                } else {
                    Some("Wait for the running job to finish.")
                };
                let label = if action.label.is_empty() {
                    "Apply"
                } else {
                    action.label.as_str()
                };
                let main = Main {
                    label,
                    hint: &action.hint,
                    can: why_not.is_none(),
                    why_not,
                };
                let left;
                (left, run) = command_panel::footer_buttons(ui, leave, Some(&main), enter);
                cancel |= left;
                if run {
                    tool.run_action(&mut editor);
                }
            });
        });
        if cancel || run {
            self.leave_tool_command(cancel);
            // What it drew over the viewport goes.
            ctx.request_repaint();
        }
        shown
    }
}
