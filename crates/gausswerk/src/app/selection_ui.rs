//! The selection bar at the bottom of the viewport, and the viewport's
//! right-click menu: the commands for what's selected, where the mouse is.

use eframe::egui;
use gw_plugin_kit::widgets::{self, format_count};

use gw_plugin_api::{Menu, icons};

use super::{GausswerkApp, edit, palette};

/// The Edit menu items the selection bar offers: (item name, icon, label).
/// Items without a label are icon buttons. Items missing from the build
/// (their plugin left out) are skipped.
const BAR_ITEMS: [(&str, &str, &str); 5] = [
    ("Hide Selected", icons::EYE_SLASH, "Hide"),
    ("Lock Selected", icons::LOCK_SIMPLE, "Lock"),
    ("Delete Selected", icons::TRASH, "Delete"),
    ("Invert Selection", icons::SELECTION_INVERSE, ""),
    ("Select None", icons::X, ""),
];

/// Gap between the selection bar and the viewport's bottom edge.
const BAR_MARGIN: f32 = 12.0;

/// "1,234 splats selected", with faces too if any are.
fn selected_text(splats: usize, faces: usize) -> String {
    match (splats, faces) {
        (n, 0) => format!("{} splats selected", format_count(n)),
        (0, f) => format!("{} faces selected", format_count(f)),
        (n, f) => format!(
            "{} splats and {} faces selected",
            format_count(n),
            format_count(f)
        ),
    }
}

impl GausswerkApp {
    fn selected(&self) -> (usize, usize) {
        (
            self.shared.counts.selected,
            self.shared.face_counts.selected,
        )
    }

    /// Points the camera at the selection, close enough to fill the view.
    pub(super) fn frame_selection(&mut self) {
        let Some(stats) = self.target_stats else {
            return;
        };
        // A single splat has no extent: keep some distance.
        let scene = self
            .document
            .as_ref()
            .and_then(|doc| edit::scene_sphere(doc, None))
            .map_or(1.0, |(_, radius)| radius);
        let radius = ((stats.max - stats.min).length() * 0.5).max(scene * 0.01);
        self.camera
            .frame_sphere((stats.min + stats.max) * 0.5, radius);
    }

    /// While anything is selected: how much, and buttons for what's most
    /// often done with it next, floating at the bottom of `rect`.
    pub(super) fn selection_bar(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let (splats, faces) = self.selected();
        if splats + faces == 0 || self.walk.navigating {
            return;
        }
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            return;
        };
        // Made before the closure, which may then only borrow the fields it
        // uses (`editor` borrows `self.shared`, which `self.registry`
        // doesn't overlap).
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let mut frame = false;
        egui::Area::new(egui::Id::new("selection_bar"))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(rect.center_bottom() - egui::vec2(0.0, BAR_MARGIN))
            .constrain_to(rect)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(selected_text(splats, faces));
                        ui.separator();
                        frame = ui
                            .button(icons::FRAME_CORNERS)
                            .on_hover_text("Frame Selection (F)")
                            .clicked();
                        let items = self.registry.menu_items_mut();
                        for (name, icon, label) in BAR_ITEMS {
                            let Some(item) = items
                                .iter_mut()
                                .find(|i| i.menu() == Menu::Edit && i.name() == name)
                            else {
                                continue;
                            };
                            let text = if label.is_empty() {
                                icon.to_owned()
                            } else {
                                format!("{icon} {label}")
                            };
                            let hint = match super::menus::item_shortcut(item.as_ref()) {
                                Some(keys) => format!("{name} ({})", ctx.format_shortcut(&keys)),
                                None => name.to_owned(),
                            };
                            let why_not = (!item.enabled(&editor))
                                .then(|| super::menus::why_disabled(item.as_ref(), Some(&editor)));
                            if widgets::add_unless(ui, why_not.as_deref(), egui::Button::new(text))
                                .on_hover_text(hint)
                                .clicked()
                            {
                                item.run(&mut editor);
                            }
                        }
                    });
                });
            });
        if frame {
            self.frame_selection();
        }
    }

    /// Undo and Redo, named after what they'd undo or redo.
    pub(super) fn undo_redo_items(&mut self, ui: &mut egui::Ui) {
        let why_not = self.why_no_edit();
        let undo = self.history.undo_name().map(|n| format!("Undo {n}"));
        let redo = self.history.redo_name().map(|n| format!("Redo {n}"));
        let item = |ui: &mut egui::Ui, text: &str, shortcut: &str, why_not: Option<String>| {
            let button = egui::Button::new(text).shortcut_text(shortcut);
            widgets::add_unless(ui, why_not.as_deref(), button).clicked()
        };
        let why_no_undo = why_not
            .clone()
            .or_else(|| undo.is_none().then(|| "There's nothing to undo.".into()));
        if item(ui, undo.as_deref().unwrap_or("Undo"), "Ctrl+Z", why_no_undo) {
            ui.close();
            self.undo();
        }
        let why_no_redo =
            why_not.or_else(|| redo.is_none().then(|| "There's nothing to redo.".into()));
        if item(ui, redo.as_deref().unwrap_or("Redo"), "Ctrl+Y", why_no_redo) {
            ui.close();
            self.redo();
        }
    }

    /// The menu a right click in the viewport opens: the Edit menu, and
    /// framing the selection. Not after a right drag, which flies.
    pub(super) fn viewport_menu(&mut self, response: &egui::Response) {
        let open = if response.secondary_clicked() && !self.navigation.flew() {
            Some(true)
        } else if response.clicked() {
            Some(false)
        } else {
            None
        };
        egui::Popup::context_menu(response)
            .open_memory(open.map(egui::SetOpenCommand::Bool))
            .show(|ui| {
                let (splats, faces) = self.selected();
                if splats + faces > 0 {
                    ui.label(egui::RichText::new(selected_text(splats, faces)).weak());
                    if ui.button("Frame Selection").clicked() {
                        ui.close();
                        self.frame_selection();
                    }
                    ui.separator();
                }
                self.undo_redo_items(ui);
                self.menu_items_ui(ui, Menu::Edit);
                ui.separator();
                let find = egui::Button::new("Find a Command…")
                    .shortcut_text(ui.ctx().format_shortcut(&palette::shortcut()));
                if ui.add(find).clicked() {
                    ui.close();
                    self.palette.open();
                }
            });
    }
}
