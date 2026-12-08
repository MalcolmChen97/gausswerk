//! The outliner's Views group, after the measurements: a row per saved view
//! with its eye and a button that goes there, and the active one's header.
//! A view belongs to the scene, not to a layer; its Viewpoint section (its camera,
//! for exact input) and its drawing in the viewport are the Output
//! plugin's, which also saves new ones (View → Save View).

use gw_plugin_api::egui;
use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::gw_core::saved_view::SavedView;
use gw_plugin_api::{ActiveObject, CameraMove, EditorContext, icons};
use gw_plugin_kit::widgets;

use crate::tree::eye;
use crate::{Action, LayersPanel, count_line};

impl LayersPanel {
    /// The Views group, if there are any.
    pub(crate) fn view_group(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        actions: &mut Vec<Action>,
    ) {
        let views = ctx.document().views();
        if views.is_empty() {
            return;
        }
        let active = match ctx.active_object() {
            ActiveObject::View(k) => Some(k),
            _ => None,
        };
        let id = ui.make_persistent_id("view group");
        let mut group = CollapsingState::load_with_default_open(ui.ctx(), id, true);
        if active.is_some() {
            group.set_open(true);
        }
        group
            .show_header(ui, |ui| ui.label(egui::RichText::new("Views").weak()))
            .body(|ui| {
                for (k, view) in views.iter().enumerate() {
                    self.view_row(ui, k, view, active == Some(k), actions);
                }
            });
    }

    /// View `k`'s row: its eye, its name, which makes it the active object
    /// (a double-click renames it), and a button that goes there.
    fn view_row(
        &mut self,
        ui: &mut egui::Ui,
        k: usize,
        view: &SavedView,
        active: bool,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            // Lined up with the rows that have an arrow.
            ui.add_space(ui.spacing().indent);
            if eye(
                ui,
                view.visible,
                "Visible",
                "Show or hide the view's camera",
            ) {
                actions.push(Action::SetViewVisible(k, !view.visible));
            }
            if self.rename_view_line(ui, k, actions) {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = ui
                    .add(egui::Button::new(icons::SIGN_IN).frame(false))
                    .on_hover_text("Go to the view.");
                if go.clicked() {
                    actions.push(Action::GoToView(k));
                }
                let mut name =
                    egui::RichText::new(format!("{}  {}", icons::VIDEO_CAMERA, view.name));
                if !view.visible {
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
                    actions.push(Action::ActivateView(k));
                }
                if response.double_clicked() {
                    actions.push(Action::StartRenameView(k));
                }
                response.context_menu(|ui| Self::view_menu(ui, k, actions));
            });
        });
    }

    /// The name being typed for view `k`, if it's being renamed: returns
    /// whether it is.
    fn rename_view_line(&mut self, ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) -> bool {
        let Some((_, name)) = self.renaming_view.as_mut().filter(|(i, _)| *i == k) else {
            return false;
        };
        let edit = ui.add(
            egui::TextEdit::singleline(name)
                .desired_width(f32::INFINITY)
                .hint_text("View name"),
        );
        if !edit.has_focus() && !edit.lost_focus() {
            edit.request_focus();
        }
        if edit.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let (_, name) = self.renaming_view.take().expect("renaming this row");
            if !cancelled {
                actions.push(Action::RenameView(k, name));
            }
        }
        true
    }

    /// The commands for view `k`: in its row's context menu and in its
    /// header's ⋯.
    fn view_menu(ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) {
        if ui
            .button("Go to View")
            .on_hover_text("Look from the view's camera.")
            .clicked()
        {
            actions.push(Action::GoToView(k));
            ui.close();
        }
        if ui
            .button("Set from Viewport")
            .on_hover_text("Make the view the viewport's camera as it is now.")
            .clicked()
        {
            actions.push(Action::SetViewFromViewport(k));
            ui.close();
        }
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRenameView(k));
            ui.close();
        }
        ui.separator();
        if ui
            .button("Delete")
            .on_hover_text("Delete the view.")
            .clicked()
        {
            actions.push(Action::RemoveView(k));
            ui.close();
        }
    }

    /// The active view's header: its name, its menu, and its camera.
    pub(crate) fn view_header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        k: usize,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document();
        let Some(view) = doc.views().get(k) else {
            return;
        };
        ui.horizontal(|ui| {
            let name = format!("{}  {}", icons::VIDEO_CAMERA, view.name);
            let name = ui
                .add(
                    egui::Label::new(egui::RichText::new(name).strong().size(15.0))
                        .truncate()
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Double-click to rename.");
            if name.double_clicked() {
                actions.push(Action::StartRenameView(k));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(icons::DOTS_THREE, |ui| Self::view_menu(ui, k, actions))
                    .response
                    .on_hover_text("Go to, set, rename or delete the view.");
            });
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(summary(view, doc.units_per_meter())));
    }

    /// Does an action on a saved view.
    pub(crate) fn run_view(&mut self, ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document();
        match action {
            Action::ActivateView(k) => ctx.set_active_object(ActiveObject::View(k)),
            Action::GoToView(k) => {
                if let Some(view) = doc.views().get(k) {
                    ctx.move_camera(CameraMove::Go(view.pose));
                }
            }
            Action::SetViewVisible(k, visible) => {
                let name = if visible { "Show View" } else { "Hide View" };
                Self::change_view(ctx, k, name, |v| v.visible = visible);
            }
            Action::SetViewFromViewport(k) => {
                let pose = ctx.camera().pose();
                Self::change_view(ctx, k, "Set View from Viewport", |v| v.pose = pose);
            }
            Action::StartRenameView(k) => {
                self.renaming_view = doc.views().get(k).map(|v| (k, v.name.clone()));
            }
            Action::RenameView(k, name) => {
                let name = name.trim().to_owned();
                if !name.is_empty() {
                    Self::change_view(ctx, k, "Rename View", |v| v.name = name);
                }
            }
            Action::RemoveView(index) => {
                ctx.edit(
                    "Delete View",
                    gw_plugin_api::gw_core::Edit::RemoveView { index },
                );
            }
            _ => {}
        }
    }

    /// Changes view `index` by `change`, as one edit.
    fn change_view(
        ctx: &mut EditorContext<'_>,
        index: usize,
        name: &str,
        change: impl FnOnce(&mut SavedView),
    ) {
        let Some(mut view) = ctx.document().views().get(index).cloned() else {
            return;
        };
        change(&mut view);
        ctx.edit(
            name,
            gw_plugin_api::gw_core::Edit::ChangeView { index, view },
        );
    }
}

/// A view's camera in a line: its projection, field of view (or height,
/// for an orthographic one) and distance to what it looks at.
pub(crate) fn summary(view: &SavedView, units_per_meter: Option<f32>) -> String {
    let pose = &view.pose;
    let distance = widgets::format_length(pose.distance(), units_per_meter);
    if pose.orthographic {
        let height = 2.0 * pose.distance() * (pose.fov_y * 0.5).tan();
        let height = widgets::format_length(height, units_per_meter);
        format!("Orthographic · {height} high · {distance} away")
    } else {
        let fov = pose.fov_y.to_degrees();
        format!("Perspective · {fov:.0}° · {distance} away")
    }
}
