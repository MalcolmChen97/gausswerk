//! Panels that open as floating dialogs ([`gw_plugin_api::Panel::is_dialog`]):
//! operations set up and run now and then, such as Decimate, brought up from
//! the Splats menu or the command palette instead of taking a dock tab.

use eframe::egui;

use super::dock::{self, Tab};
use super::orientation::{CUBE_AREA, CUBE_MARGIN};
use super::{GausswerkApp, panel_infos};

/// The open dialogs, by panel title, in the order they were opened.
#[derive(Default)]
pub struct Dialogs {
    open: Vec<String>,
    /// To bring to the front next frame (it was asked for while open).
    raise: Option<String>,
}

impl Dialogs {
    pub fn is_open(&self, title: &str) -> bool {
        self.open.iter().any(|t| t == title)
    }

    #[cfg(test)]
    pub fn close(&mut self, title: &str) {
        self.open.retain(|t| t != title);
    }

    fn open(&mut self, title: &str) {
        if !self.is_open(title) {
            self.open.push(title.to_owned());
        }
        self.raise = Some(title.to_owned());
    }
}

/// The layer a dialog's window is drawn in, to bring it to the front.
fn layer(id: egui::Id) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Middle, id)
}

impl GausswerkApp {
    /// Shows `tab`: a dialog panel opens (or comes to the front), a section
    /// of Properties shows that tab with the section unfolded, any other tab
    /// becomes the active one of its dock group.
    pub(super) fn show_tab(&mut self, tab: Tab) {
        let panels = panel_infos(&mut self.registry);
        match &tab {
            Tab::Panel(title) if dock::is_dialog(&panels, title) => self.dialogs.open(title),
            Tab::Panel(title) if dock::is_section(&panels, title) => {
                self.reveal_section = Some(title.clone());
                dock::show_tab(&mut self.dock, Tab::Properties, &panels);
            }
            _ => dock::show_tab(&mut self.dock, tab, &panels),
        }
    }

    /// Draws the open dialogs, each a window holding its panel.
    pub(super) fn dialogs_ui(&mut self, ctx: &egui::Context) {
        let raise = self.dialogs.raise.take();
        // Cloned: drawing a panel needs `&mut self`.
        let titles = self.dialogs.open.clone();
        let max_height = ctx.content_rect().height() * 0.7;
        for (i, title) in titles.iter().enumerate() {
            let id = egui::Id::new(("dialog", title));
            if raise.as_ref() == Some(title) {
                ctx.move_to_top(layer(id));
            }
            let mut open = true;
            // Where it first appears (egui remembers where it was moved to):
            // at the viewport's right, under the view cube and clear of the
            // scene in the middle; each one a little further in. Pinned by
            // its top, so it grows downwards when its content changes,
            // rather than moving what was just clicked.
            let step = 28.0 * i as f32;
            let below_cube = CUBE_AREA + 2.0 * CUBE_MARGIN;
            let pos = self.viewport.rect.right_top() + egui::vec2(-16.0 - step, below_cube + step);
            egui::Window::new(title.as_str())
                .id(id)
                .open(&mut open)
                .collapsible(false)
                .default_width(300.0)
                .pivot(egui::Align2::RIGHT_TOP)
                .default_pos(pos)
                .resizable([true, false])
                .show(ctx, |ui| {
                    // As tall as the panel, but a tall one scrolls rather
                    // than running off the screen. (The window's own scroll
                    // area never shrinks to its content.)
                    egui::ScrollArea::vertical()
                        .max_height(max_height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.plugin_panel_tab(ui, title));
                });
            if !open {
                self.dialogs.open.retain(|t| t != title);
                // What it drew over the viewport goes (`OverlayContext::is_open`).
                ctx.request_repaint();
            }
        }
    }
}
