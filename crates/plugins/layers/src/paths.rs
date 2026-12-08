//! The outliner's Paths group, after the views: a row per camera path with
//! its eye, and the active one's header. A path belongs to the scene, not
//! to a layer; its Keys section, its timeline and its drawing in the
//! viewport are the Output plugin's, which also starts new ones (View →
//! New Camera Path).

use gw_plugin_api::egui;
use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::gw_core::camera_path::CameraPath;
use gw_plugin_api::{ActiveObject, EditorContext, icons};

use crate::tree::eye;
use crate::{Action, LayersPanel, count_line};

impl LayersPanel {
    /// The Paths group, if there are any.
    pub(crate) fn path_group(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        actions: &mut Vec<Action>,
    ) {
        let paths = ctx.document().paths();
        if paths.is_empty() {
            return;
        }
        let active = match ctx.active_object() {
            ActiveObject::Path(k) => Some(k),
            _ => None,
        };
        let id = ui.make_persistent_id("path group");
        let mut group = CollapsingState::load_with_default_open(ui.ctx(), id, true);
        if active.is_some() {
            group.set_open(true);
        }
        group
            .show_header(ui, |ui| ui.label(egui::RichText::new("Paths").weak()))
            .body(|ui| {
                for (k, path) in paths.iter().enumerate() {
                    self.path_row(ui, k, path, active == Some(k), actions);
                }
            });
    }

    /// Path `k`'s row: its eye, and its name, which makes it the active
    /// object (a double-click renames it).
    fn path_row(
        &mut self,
        ui: &mut egui::Ui,
        k: usize,
        path: &CameraPath,
        active: bool,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            // Lined up with the rows that have an arrow.
            ui.add_space(ui.spacing().indent);
            if eye(
                ui,
                path.visible,
                "Visible",
                "Show or hide the path in the viewport",
            ) {
                actions.push(Action::SetPathVisible(k, !path.visible));
            }
            if self.rename_path_line(ui, k, actions) {
                return;
            }
            let mut name = egui::RichText::new(format!("{}  {}", icons::PATH, path.name));
            if !path.visible {
                name = name.weak();
            }
            let response = ui
                .add(
                    egui::Button::selectable(active, name)
                        .right_text("")
                        .min_size(egui::vec2(ui.available_width(), 0.0)),
                )
                .on_hover_text("Double-click to rename, right-click for more.");
            if response.clicked() {
                actions.push(Action::ActivatePath(k));
            }
            if response.double_clicked() {
                actions.push(Action::StartRenamePath(k));
            }
            response.context_menu(|ui| Self::path_menu(ui, k, actions));
        });
    }

    /// The name being typed for path `k`, if it's being renamed: returns
    /// whether it is.
    fn rename_path_line(&mut self, ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) -> bool {
        let Some((_, name)) = self.renaming_path.as_mut().filter(|(i, _)| *i == k) else {
            return false;
        };
        let edit = ui.add(
            egui::TextEdit::singleline(name)
                .desired_width(f32::INFINITY)
                .hint_text("Path name"),
        );
        if !edit.has_focus() && !edit.lost_focus() {
            edit.request_focus();
        }
        if edit.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let (_, name) = self.renaming_path.take().expect("renaming this row");
            if !cancelled {
                actions.push(Action::RenamePath(k, name));
            }
        }
        true
    }

    /// The commands for path `k`: in its row's context menu and in its
    /// header's ⋯.
    fn path_menu(ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) {
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRenamePath(k));
            ui.close();
        }
        ui.separator();
        if ui
            .button("Delete")
            .on_hover_text("Delete the path and its keys.")
            .clicked()
        {
            actions.push(Action::RemovePath(k));
            ui.close();
        }
    }

    /// The active path's header: its name, its menu, and its keys.
    pub(crate) fn path_header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        k: usize,
        actions: &mut Vec<Action>,
    ) {
        let Some(path) = ctx.document().paths().get(k) else {
            return;
        };
        ui.horizontal(|ui| {
            let name = format!("{}  {}", icons::PATH, path.name);
            let name = ui
                .add(
                    egui::Label::new(egui::RichText::new(name).strong().size(15.0))
                        .truncate()
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Double-click to rename.");
            if name.double_clicked() {
                actions.push(Action::StartRenamePath(k));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(icons::DOTS_THREE, |ui| Self::path_menu(ui, k, actions))
                    .response
                    .on_hover_text("Rename or delete the path.");
            });
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(summary(path)));
    }

    /// Does an action on a camera path.
    pub(crate) fn run_path(&mut self, ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document();
        match action {
            Action::ActivatePath(k) => ctx.set_active_object(ActiveObject::Path(k)),
            Action::SetPathVisible(k, visible) => {
                let name = if visible { "Show Path" } else { "Hide Path" };
                Self::change_path(ctx, k, name, |p| p.visible = visible);
            }
            Action::StartRenamePath(k) => {
                self.renaming_path = doc.paths().get(k).map(|p| (k, p.name.clone()));
            }
            Action::RenamePath(k, name) => {
                let name = name.trim().to_owned();
                if !name.is_empty() {
                    Self::change_path(ctx, k, "Rename Path", |p| p.name = name);
                }
            }
            Action::RemovePath(index) => ctx.edit("Delete Path", Edit::RemovePath { index }),
            _ => {}
        }
    }

    /// Changes path `index` by `change`, as one edit.
    fn change_path(
        ctx: &mut EditorContext<'_>,
        index: usize,
        name: &str,
        change: impl FnOnce(&mut CameraPath),
    ) {
        let Some(mut path) = ctx.document().paths().get(index).cloned() else {
            return;
        };
        change(&mut path);
        ctx.edit(name, Edit::ChangePath { index, path });
    }
}

/// A path in a line: how many keys, and how long it takes.
fn summary(path: &CameraPath) -> String {
    let keys = path.keys.len();
    let s = if keys == 1 { "" } else { "s" };
    format!("{keys} key{s} · {:.1} s", path.duration())
}
