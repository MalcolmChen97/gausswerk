//! A tool's options: its widgets, asked of the plugin (`tools.options`) and
//! drawn, and what the user does to them, told to it (`tools.set-option`).

use gw_plugin_api::{EditorContext, egui};

use super::WasmTool;
use crate::host;
use crate::widget::{Event, Images, draw};

impl WasmTool {
    /// Draws the options, as the plugin last gave them, and tells it what the
    /// user did.
    pub(super) fn show_options(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>) {
        let changes = (self.instance.changes.get(), host::revision(ctx.document()));
        let ask = || self.instance.ask_options(&self.spec.id);
        self.asking_options.ask_for(changes, ask);
        if let Some(answer) = self.asking_options.answer() {
            self.options = answer.map_err(|e| e.to_string());
            match &mut self.options {
                Ok(widgets) => {
                    self.typing.keep(ui.ctx(), widgets);
                    self.images.update(ui.ctx(), &self.spec.name, widgets);
                }
                Err(_) => self.images = Images::default(),
            }
        }
        let mut events = Vec::new();
        match &mut self.options {
            Ok(widgets) => draw(ui, widgets, &self.images, &mut events),
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        self.typing.hear(&events);
        for event in self.hearing.next(events, !self.answers.is_empty()) {
            self.send_option(event);
        }
    }

    /// Tells the plugin what the user did to one of its options.
    fn send_option(&mut self, event: Event) {
        let dragged = self.gizmo_dragged();
        let answer =
            (self.instance).ask_set_option(&self.spec.id, event, self.camera.clone(), dragged);
        self.answers.push_back(answer);
    }

    /// Tells it of the move of an option held back, if any: before a call that
    /// goes by it.
    pub(super) fn send_held_option(&mut self) {
        if let Some(event) = self.hearing.held() {
            self.send_option(event);
        }
    }
}
