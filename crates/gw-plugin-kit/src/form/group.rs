//! Groups of a view's widgets: rows, indented options, popups, branches.

use gw_plugin_api::egui;

use super::draw::{draw_part, scope_of};
use super::item::draw_branch;
use super::seen::View;
use super::{Event, Value, Widget, WidgetKind};
use crate::widgets;

/// How wide the popup of an options bar is, whose lines are laid out as a
/// panel's, in points.
const MORE_OPTIONS_WIDTH: f32 = 300.0;

/// Whether `widget` is a row and nothing more: not greyed out, without a tooltip.
fn is_plain_row(widget: &Widget) -> bool {
    widget.kind == WidgetKind::Row && widget.enabled && widget.hint.is_none()
}

/// Draws the group `widget` opens, with `body` in it, whose lines `dims` is for.
pub(super) fn draw_group(
    ui: &mut egui::Ui,
    widget: &Widget,
    body: &mut [Widget],
    (view, dims): (&View<'_>, bool),
    events: &mut Vec<Event>,
) -> egui::Response {
    match &widget.kind {
        WidgetKind::Row => {
            ui.horizontal(|ui| draw_part(ui, body, view, false, events))
                .response
        }
        WidgetKind::LabeledRow => draw_labeled_row(ui, widget, body, view, events),
        WidgetKind::WrappedRow => {
            ui.horizontal_wrapped(|ui| {
                // Between its widgets, never in them.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                draw_part(ui, body, view, false, events);
            })
            .response
        }
        WidgetKind::AtEnd => {
            let leftwards = egui::Layout::right_to_left(egui::Align::Center);
            ui.with_layout(leftwards, |ui| draw_part(ui, body, view, false, events))
                .response
        }
        WidgetKind::Group => {
            ui.scope(|ui| draw_part(ui, body, view, dims, events))
                .response
        }
        WidgetKind::Indented => {
            ui.indent("indented", |ui| draw_part(ui, body, view, dims, events))
                .response
        }
        WidgetKind::MoreOptions => {
            let contents = |ui: &mut egui::Ui| {
                ui.set_max_width(MORE_OPTIONS_WIDTH);
                draw_part(ui, body, view, dims, events);
            };
            widgets::more_options(ui, contents).0
        }
        WidgetKind::Collapsing(open) => {
            egui::CollapsingHeader::new(&widget.label)
                .default_open(*open)
                .show(ui, |ui| draw_part(ui, body, view, dims, events))
                .header_response
        }
        WidgetKind::Branch(branch) => {
            let how = (*branch, view.unfolds(&widget.id));
            let (response, shows) = draw_branch(ui, how, body, |ui, part, under| {
                // A branch lays its line out as a row already: another `Ui` for
                // the same would cost each line of a long tree.
                match part {
                    [row, line @ .., _end] if !under && is_plain_row(row) => {
                        draw_part(ui, line, view, false, events);
                    }
                    part => draw_part(ui, part, view, dims && under, events),
                }
            });
            let mut now = view.now.borrow_mut();
            now.branches.push((widget.id.clone(), shows));
            response
        }
        WidgetKind::Footer => {
            ui.vertical(|ui| draw_part(ui, body, view, dims, events))
                .response
        }
        other => unreachable!("{other:?} is no group"),
    }
}

/// Draws the row `widget` opens after its label, with `body` in it. The ↺ of the
/// first that has one is at the line's end, where other lines have theirs.
fn draw_labeled_row(
    ui: &mut egui::Ui,
    widget: &Widget,
    body: &mut [Widget],
    view: &View<'_>,
    events: &mut Vec<Event>,
) -> egui::Response {
    // Its label's column is the panel's, by whose id the lines line up.
    let scope = scope_of(ui.id(), &widget.id, widget.enabled);
    let row = |ui: &mut egui::Ui, body: &mut [Widget], events: &mut Vec<Event>| {
        ui.scope_builder(scope, |ui| draw_part(ui, body, view, false, events))
            .response
    };
    if ui.layout().is_horizontal() {
        ui.label(&widget.label);
        return row(ui, body, events);
    }
    let resets = body.iter().position(|w| w.reset.is_some());
    let reset = resets.and_then(|k| body[k].reset.take());
    let (response, was_reset) =
        widgets::labeled_line_with_reset(ui, &widget.label, reset.as_deref(), |ui| {
            row(ui, body, events)
        });
    if let Some(k) = resets {
        body[k].reset = reset;
        if was_reset {
            events.push(Event {
                id: body[k].id.clone(),
                value: Value::Reset,
                done: true,
                held: ui.input(|i| i.modifiers),
            });
        }
    }
    response
}
