//! The Properties tab: what belongs to what's being worked on, in one
//! place. The active tool first, then the plugin panels that are sections
//! of it ([`gw_plugin_api::Panel::in_properties`]), such as Transform and
//! Layer, in registration order.

use eframe::egui;

use super::GausswerkApp;

impl GausswerkApp {
    pub(super) fn properties_tab(&mut self, ui: &mut egui::Ui) {
        self.tool_section(ui);
        let camera = self.camera_focus();
        let busy = self.busy();
        let reveal = self.reveal_section.take();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let mut ctx = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let sections = self
            .registry
            .panels_mut()
            .iter_mut()
            .filter(|p| p.in_properties() && !p.is_dialog());
        for panel in sections {
            // `title()` borrows the panel, which `ui` needs mutably.
            let title = panel.title().to_owned();
            egui::CollapsingHeader::new(egui::RichText::new(&title).strong())
                .id_salt(("properties", &title))
                .default_open(true)
                .open((reveal.as_ref() == Some(&title)).then_some(true))
                .show(ui, |ui| panel.ui(ui, &mut ctx));
        }
    }

    /// The active tool: what it is and how to use it. Its options are in
    /// the bar above the viewport.
    fn tool_section(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.active_tool else {
            return;
        };
        let tool = &self.registry.tools_mut()[i];
        let header = format!("{} {}", tool.icon(), tool.name());
        let hint = tool.hint();
        let mut leave = false;
        egui::CollapsingHeader::new(egui::RichText::new(header).strong())
            .id_salt("properties tool")
            .default_open(true)
            .show(ui, |ui| {
                if let Some(hint) = hint {
                    ui.label(hint);
                }
                leave = ui
                    .button("Leave Tool")
                    .on_hover_text("Back to navigating (Esc)")
                    .clicked();
            });
        if leave {
            self.set_tool(None);
        }
    }
}
