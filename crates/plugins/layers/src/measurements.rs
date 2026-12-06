//! The outliner's Measurements group, after the layers: a row per kept
//! measurement with its eye, and the active one's header. A measurement
//! belongs to the scene, not to a layer; its section (with its points and
//! lengths) and its handles are the Measure plugin's.

use gw_plugin_api::egui;
use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::gw_core::measure::{MeasureKind, Measurement};
use gw_plugin_api::{ActiveObject, EditorContext, icons};
use gw_plugin_kit::widgets;

use crate::tree::eye;
use crate::{Action, LayersPanel, count_line};

impl LayersPanel {
    /// The Measurements group, if there are any.
    pub(crate) fn measurement_group(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        actions: &mut Vec<Action>,
    ) {
        let measurements = ctx.document().measurements();
        if measurements.is_empty() {
            return;
        }
        let active = match ctx.active_object() {
            ActiveObject::Measurement(k) => Some(k),
            _ => None,
        };
        let id = ui.make_persistent_id("measurement group");
        let mut group = CollapsingState::load_with_default_open(ui.ctx(), id, true);
        if active.is_some() {
            group.set_open(true);
        }
        group
            .show_header(ui, |ui| {
                ui.label(egui::RichText::new("Measurements").weak())
            })
            .body(|ui| {
                for (k, m) in measurements.iter().enumerate() {
                    self.measurement_row(ui, k, m, active == Some(k), actions);
                }
            });
    }

    /// Measurement `k`'s row: its eye and its name, which makes it the
    /// active object (a double-click renames it).
    fn measurement_row(
        &mut self,
        ui: &mut egui::Ui,
        k: usize,
        m: &Measurement,
        active: bool,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            // Lined up with the rows that have an arrow.
            ui.add_space(ui.spacing().indent);
            if eye(ui, m.visible, "Visible", "Show or hide the measurement") {
                actions.push(Action::SetMeasurementVisible(k, !m.visible));
            }
            if self.rename_line(ui, k, actions) {
                return;
            }
            let mut name = egui::RichText::new(format!("{}  {}", icons::RULER, m.name));
            if !m.visible {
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
                actions.push(Action::ActivateMeasurement(k));
            }
            if response.double_clicked() {
                actions.push(Action::StartRenameMeasurement(k));
            }
            response.context_menu(|ui| Self::measurement_menu(ui, k, actions));
        });
    }

    /// The name being typed for measurement `k`, if it's being renamed:
    /// returns whether it is.
    fn rename_line(&mut self, ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) -> bool {
        let Some((_, name)) = self.renaming_measurement.as_mut().filter(|(i, _)| *i == k) else {
            return false;
        };
        let edit = ui.add(
            egui::TextEdit::singleline(name)
                .desired_width(f32::INFINITY)
                .hint_text("Measurement name"),
        );
        if !edit.has_focus() && !edit.lost_focus() {
            edit.request_focus();
        }
        if edit.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let (_, name) = self.renaming_measurement.take().expect("renaming this row");
            if !cancelled {
                actions.push(Action::RenameMeasurement(k, name));
            }
        }
        true
    }

    /// The commands for measurement `k`: in its row's context menu and in
    /// its header's ⋯.
    fn measurement_menu(ui: &mut egui::Ui, k: usize, actions: &mut Vec<Action>) {
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRenameMeasurement(k));
            ui.close();
        }
        ui.separator();
        if ui
            .button("Delete")
            .on_hover_text("Delete the measurement.")
            .clicked()
        {
            actions.push(Action::RemoveMeasurement(k));
            ui.close();
        }
    }

    /// The active measurement's header: its name, its menu, and what it
    /// measures.
    pub(crate) fn measurement_header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        k: usize,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document();
        let Some(m) = doc.measurements().get(k) else {
            return;
        };
        ui.horizontal(|ui| {
            let name = format!("{}  {}", icons::RULER, m.name);
            let name = ui
                .add(
                    egui::Label::new(egui::RichText::new(name).strong().size(15.0))
                        .truncate()
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Double-click to rename.");
            if name.double_clicked() {
                actions.push(Action::StartRenameMeasurement(k));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(icons::DOTS_THREE, |ui| {
                    Self::measurement_menu(ui, k, actions);
                })
                .response
                .on_hover_text("Rename or delete the measurement.");
            });
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(summary(m, doc.units_per_meter())));
    }
}

/// What a measurement measures, in a line: its kind, how many points, and
/// its length.
pub(crate) fn summary(m: &Measurement, units_per_meter: Option<f32>) -> String {
    let length = widgets::format_length(m.length().abs(), units_per_meter);
    match &m.kind {
        MeasureKind::Distance { points } if points.len() > 2 => {
            format!("Distance · {} points · total {length}", points.len())
        }
        MeasureKind::Distance { .. } => format!("Distance · {length}"),
        MeasureKind::FromPlane { targets, .. } if targets.len() > 1 => {
            format!("From plane · {} points · last {length}", targets.len())
        }
        MeasureKind::FromPlane { .. } => format!("From plane · {length}"),
    }
}
