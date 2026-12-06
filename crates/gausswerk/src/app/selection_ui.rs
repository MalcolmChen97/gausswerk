//! The selection bar at the bottom of the viewport, and the viewport's
//! right-click menu: the commands for what's selected, where the mouse is.
//! The bar names the object the selection lies in, when one holds all of
//! it: a click on the name makes it the active object and clears the
//! selection, so Move then moves the object (`docs/ux-grammar.md`, "The
//! active object and the selection").

use eframe::egui;
use gw_core::{Document, Edit, Faces, SelectionMode, Splats};
use gw_plugin_kit::widgets::{self, format_count};

use gw_plugin_api::{ActiveObject, Menu};

use super::{GausswerkApp, edit, palette};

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

/// The object that holds all of the selection, if one does, and its name:
/// the layer of the selected splats; the node of the selected faces, or
/// their layer if they're in several of its nodes.
fn selection_home(doc: &Document) -> Option<(ActiveObject, String)> {
    let layer_of = doc.layer_of();
    let mut splat_layers = doc
        .selected_indices()
        .into_iter()
        .map(|i| usize::from(layer_of[i as usize]));
    let splat_layer = splat_layers.next();
    if splat_layer.is_some() && splat_layers.any(|l| Some(l) != splat_layer) {
        return None;
    }
    let mut nodes: Vec<(usize, usize)> = doc
        .selected_faces()
        .iter()
        .map(|(p, _)| (p.key.layer, p.key.node))
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    let object = match (splat_layer, nodes.as_slice()) {
        (Some(layer), []) => ActiveObject::Layer(layer),
        (None, [(layer, node)]) => ActiveObject::Node {
            layer: *layer,
            node: *node,
        },
        (None, [(layer, _), rest @ ..]) if rest.iter().all(|(l, _)| l == layer) => {
            ActiveObject::Layer(*layer)
        }
        _ => return None,
    };
    let layer = &doc.layers()[object.layer()?];
    let name = match object {
        ActiveObject::Node { node, .. } => layer.mesh_scene()?.nodes.get(node)?.name.clone(),
        _ => layer.name.clone(),
    };
    Some((object, name))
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
        let Some(stats) = self.target.stats else {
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
    /// often done with it next, floating at the bottom center of `rect`,
    /// clear of its corners' panels. Notes where it is for the toasts.
    pub(super) fn selection_bar(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let (splats, faces) = self.selected();
        if splats + faces == 0 || self.walk.navigating {
            return;
        }
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
            return;
        };
        let home = self
            .viewport
            .selection_home
            .get(doc, (), || selection_home(doc))
            .clone();
        let mut go_home = None;
        let id = egui::Id::new("selection_bar");
        // As wide as last frame.
        let width = ctx.memory(|m| m.area_rect(id)).map_or(0.0, |r| r.width());
        let pos = self.viewport.stack_anchor(width);
        // Made before the closure, which may then only borrow the fields it
        // uses (`editor` borrows `self.shared`, which `self.registry`
        // doesn't overlap).
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let area = egui::Area::new(id)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos)
            .constrain_to(rect);
        let shown = super::viewport_tab::show_pivoted(ctx, area, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(selected_text(splats, faces));
                    if let Some((object, name)) = home {
                        ui.label("in");
                        if ui
                            .button(&name)
                            .on_hover_text(format!(
                                "Make {name} the active object and clear the selection: \
                                 Move then moves {name}"
                            ))
                            .clicked()
                        {
                            go_home = Some(object);
                        }
                    }
                    ui.separator();
                    let items = self.registry.menu_items_mut();
                    for k in super::menus::bar_items(items) {
                        let item = &mut items[k];
                        let Some(button) = item.selection_bar() else {
                            continue;
                        };
                        let text = if button.label.is_empty() {
                            button.icon.to_owned()
                        } else {
                            format!("{} {}", button.icon, button.label)
                        };
                        let name = item.name().to_owned();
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
        self.viewport.selection_bar = Some(shown.response.rect);
        if let Some(object) = go_home {
            let mode = SelectionMode::Subtract;
            let none = Edit::Batch(vec![
                Edit::Select {
                    splats: Splats::All,
                    mode,
                },
                Edit::SelectFaces {
                    faces: Faces::All,
                    mode,
                },
            ]);
            self.edit("Clear Selection", none);
            // After it: clearing the selection hands a node back to its
            // layer.
            self.set_active_object(object);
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

    /// The menu a right click in the viewport opens: the Edit menu, and the
    /// selection bar's other items (such as framing the selection). Not after
    /// a right drag, which flies.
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
                    self.bar_items_ui(ui, Menu::Edit);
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
