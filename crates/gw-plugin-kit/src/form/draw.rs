//! Drawing a sandboxed plugin's widgets ([`check`]ed) with egui, and the
//! textures of their pictures.

use std::collections::{HashMap, HashSet};

use gw_core::attributes::format_significant;
use gw_plugin_api::egui::{self, Pos2, Vec2};

#[cfg(doc)]
use super::check;
use super::histogram::draw_histogram;
use super::item::{Did, Dropped, draw_branch, draw_item};
use super::plot::draw_plot;
use super::seen::{Seen, View};
use super::xyz::{draw_xyz, draw_xyz_buttons, draw_xyz_line};
use super::{
    Checkbox, CheckboxLook, Choice, Decimals, Event, Number, Pointed, Value, Widget, WidgetKind,
    WidgetMenu, footer, menu,
};
use crate::dropping::UNDROPPABLE_OPACITY;
use crate::widgets::{self, icon_toggle_default, line_with_reset, reset_button};

/// The textures of a view's images, by picture, kept while they're shown:
/// a plugin draws its view again after every event (while a slider is
/// dragged, too), and uploading its pictures to the GPU each time would be
/// wasted. A picture's pixels never change, so its number names them.
#[derive(Default)]
pub struct Images {
    textures: HashMap<u64, egui::TextureHandle>,
}

impl Images {
    /// Uploads the pictures in `widgets` (a [`check`]ed view) that are new,
    /// and drops the textures of those no longer shown. `owner` (a panel's
    /// title, a tool's name) names the textures, which shows in egui's
    /// texture list.
    pub fn update(&mut self, ctx: &egui::Context, owner: &str, widgets: &[Widget]) {
        let mut shown = HashSet::new();
        for widget in widgets {
            let WidgetKind::Image(image) = &widget.kind else {
                continue;
            };
            shown.insert(image.picture);
            if self.textures.contains_key(&image.picture) {
                continue;
            }
            let size = [image.width as usize, image.height as usize];
            let picture = egui::ColorImage::from_rgba_unmultiplied(size, &image.pixels);
            let name = format!("{owner}/{}", image.picture);
            let texture = ctx.load_texture(name, picture, egui::TextureOptions::LINEAR);
            self.textures.insert(image.picture, texture);
        }
        self.textures.retain(|picture, _| shown.contains(picture));
    }

    fn texture(&self, picture: u64) -> Option<&egui::TextureHandle> {
        self.textures.get(&picture)
    }
}

/// How many widgets the first of `widgets` is with the group it opens, its
/// `end` included: 1 if it opens none. `widgets` has been [`check`]ed.
pub(super) fn group_len(widgets: &[Widget]) -> usize {
    let mut depth = 0;
    let closing = widgets.iter().position(|widget| {
        depth += widget.kind.opens();
        depth == 0
    });
    closing.map_or(widgets.len(), |end| end + 1)
}

/// Draws `widgets` (a [`check`]ed view), with the images' textures from
/// `images`, and adds what the user did to `events`.
/// Values are changed in place as the user edits them, so a slider follows
/// the mouse before the plugin answers.
pub fn draw(ui: &mut egui::Ui, widgets: &mut [Widget], images: &Images, events: &mut Vec<Event>) {
    draw_view(ui, widgets, images, |ui, widgets, view, _| {
        draw_part(ui, widgets, view, true, events);
    });
}

/// As [`draw`], in a panel that has its room to itself: a footer stays at the
/// bottom while what's above it scrolls.
pub fn draw_panel(
    ui: &mut egui::Ui,
    widgets: &mut [Widget],
    images: &Images,
    events: &mut Vec<Event>,
) {
    draw_view(
        ui,
        widgets,
        images,
        |ui, widgets, view, seen| match footer::has_one(widgets) {
            true => footer::draw_over_footer(ui, widgets, view, seen, events),
            false => draw_part(ui, widgets, view, true, events),
        },
    );
}

/// Draws `widgets` with `draw_widgets`, as the view `ui` names.
fn draw_view(
    ui: &mut egui::Ui,
    widgets: &mut [Widget],
    images: &Images,
    draw_widgets: impl FnOnce(&mut egui::Ui, &mut [Widget], &View<'_>, &mut Seen),
) {
    let (ctx, id) = (ui.ctx().clone(), ui.id());
    let mut seen = Seen::take(&ctx, id);
    let view = View::new(ui, id, images, widgets, &mut seen);
    draw_widgets(ui, widgets, &view, &mut seen);
    view.end(&ctx, &mut seen);
    seen.keep(&ctx, id);
}

/// Draws a part of a view: all of it, or a group's contents. With `dims`, each
/// line that doesn't take the item being dragged is dimmed; a line's own
/// widgets are dimmed along with it, or not at all.
pub(super) fn draw_part(
    ui: &mut egui::Ui,
    widgets: &mut [Widget],
    view: &View<'_>,
    dims: bool,
    events: &mut Vec<Event>,
) {
    let mut i = 0;
    while i < widgets.len() {
        let end = i + group_len(&widgets[i..]);
        let dimmed = dims && view.dims(&widgets[i..end]);
        let dims = dims && !dimmed;
        // Set and put back, as not every widget has a `Ui` of its own.
        let opacity = ui.opacity();
        if dimmed {
            ui.multiply_opacity(UNDROPPABLE_OPACITY);
        }
        // Two borrows of one slice that can't overlap: the widget, and its
        // group's contents (without the closing `end`).
        let (widget, body) = widgets[i..end].split_first_mut().expect("not empty");
        let body = match body {
            [contents @ .., _end] => contents,
            [] => body,
        };
        let response = if widget.kind.has_line() {
            Some(draw_line(ui, widget, events))
        } else if flows(ui, widget) || widget.kind == WidgetKind::LabeledRow {
            draw_other(ui, widget, body, (view, dims), events)
        } else {
            // Plots that hear nothing keep no state, and needn't have ids of
            // their own.
            let id = match &widget.kind {
                WidgetKind::Plot(plot) if !plot.hears_pointer => "",
                _ => widget.id.as_str(),
            };
            let scope = scope_of(ui.id(), id, widget.enabled);
            ui.scope_builder(scope, |ui| {
                draw_other(ui, widget, body, (view, dims), events)
            })
            .inner
        };
        if let Some(response) = response {
            menu::show(&response, widget, view, events);
            // A toggle's tooltip has its hint in it, but not while it's greyed out.
            let told = widget.enabled && is_toggle(widget);
            if let Some(hint) = widget.hint.as_ref().filter(|_| !told) {
                // A greyed-out one says why with it. One the whole panel is
                // greyed out around leaves that to the panel.
                if widget.enabled {
                    response.on_hover_text(hint);
                } else {
                    response.on_disabled_hover_text(hint);
                }
            }
        }
        ui.set_opacity(opacity);
        i = end;
    }
}

fn is_toggle(widget: &Widget) -> bool {
    matches!(&widget.kind, WidgetKind::Checkbox(c) if matches!(c.look, CheckboxLook::Toggle(_)))
}

/// Whether `widget` is drawn in `ui` itself, not in a scope: in a row that
/// wraps, where a scope takes the room left in the line and what's in it
/// can't go on to the next. Its egui id is then from its place. One that's
/// greyed out, or remembers something by its scope's id, has a scope still.
fn flows(ui: &egui::Ui, widget: &Widget) -> bool {
    let stateful = matches!(
        widget.kind,
        WidgetKind::Choice(_) | WidgetKind::Color(_) | WidgetKind::TextInput(_)
    );
    ui.layout().main_wrap() && widget.enabled && !stateful
}

/// The scope a widget named `id` is drawn in, in the `Ui` with id `parent`:
/// its own id comes from the plugin's name rather than from its place, which
/// egui's count, so a slider being dragged keeps its drag when a line above it
/// appears.
fn scope_of(parent: egui::Id, id: &str, enabled: bool) -> egui::UiBuilder {
    let scope = match id {
        "" => egui::UiBuilder::new(),
        id => egui::UiBuilder::new().id(parent.with(id)),
    };
    if enabled { scope } else { scope.disabled() }
}

/// Draws a widget that [has a line](WidgetKind::has_line) and returns its
/// response, for the tooltip. In a panel, it's laid out as the built-in ones'
/// lines are (`crate::widgets::value_line`); in a row or an options
/// bar, its label follows it.
fn draw_line(ui: &mut egui::Ui, widget: &mut Widget, events: &mut Vec<Event>) -> egui::Response {
    let flows = flows(ui, widget);
    let Widget {
        id,
        label,
        hint,
        enabled,
        reset,
        kind,
        ..
    } = widget;
    // A checkbox's text is the widget's own.
    let column = match kind {
        WidgetKind::Checkbox(c) if c.look != CheckboxLook::Line => "",
        _ => label.as_str(),
    };
    // So is a slider's in a row, by which egui names its number too.
    let own_label = column.is_empty() || matches!(kind, WidgetKind::Slider(_));
    let to = reset.as_deref().filter(|_| *enabled);
    let name = format!("Reset {label}");
    let (ui_id, in_row) = (ui.id(), ui.layout().is_horizontal());
    let held = ui.input(|i| i.modifiers);
    let mut send = |value, done| {
        events.push(Event {
            id: id.clone(),
            value,
            done,
            held,
        });
    };
    if let WidgetKind::Xyz(xyz) = kind
        && !in_row
    {
        let scope = |axis| scope_of(ui_id, &format!("{id}/{axis}"), *enabled);
        let (response, was_reset) = draw_xyz_line(ui, (label, to), xyz, scope, &mut send);
        if was_reset {
            send(Value::Reset, true);
        }
        return response;
    }
    if let WidgetKind::XyzButtons(hints) = kind
        && !in_row
    {
        let hints = hints.each_ref().map(String::as_str);
        let (response, clicked) =
            widgets::xyz_buttons_of(ui, (label.as_str(), true), *enabled, hints);
        if let Some(axis) = clicked {
            send(Value::Picked(axis as u32), true);
        }
        return response;
    }
    if let WidgetKind::Checkbox(checkbox) = kind
        && let CheckboxLook::Toggle(icon) = checkbox.look
    {
        let default = checkbox.on != reset.is_some();
        let help = hint.as_deref().unwrap_or_default();
        let toggle =
            |ui: &mut egui::Ui| icon_toggle_default(ui, (checkbox.on, default), icon, label, help);
        let response = ui
            .scope_builder(scope_of(ui_id, id, *enabled), toggle)
            .inner;
        if response.clicked() {
            checkbox.on ^= true;
            send(Value::Toggled(checkbox.on), true);
        }
        return response;
    }
    // The lines share `ui`, by whose id their columns line up: only the value is in a
    // scope of its own.
    let scope = scope_of(ui_id, id, *enabled);
    let value = |ui: &mut egui::Ui| {
        if flows {
            return draw_value(ui, label, kind, in_row, &mut send);
        }
        ui.scope_builder(scope, |ui| draw_value(ui, label, kind, in_row, &mut send))
            .inner
    };
    let (response, was_reset) = if in_row {
        let response = value(ui);
        if !own_label {
            ui.add_enabled(*enabled, egui::Label::new(column));
        }
        let clicked = to.is_some_and(|to| reset_button(ui, &name, to).clicked());
        (response, clicked)
    } else {
        // The plugin has the default: the line is told only whether the value
        // is off it, which a click on ↺ takes back.
        let mut off_default = to.is_some();
        let response = line_with_reset(
            ui,
            (column, &name),
            (&mut off_default, &false),
            to.unwrap_or_default(),
            |ui, _| value(ui),
        );
        (response, to.is_some() && !off_default)
    };
    if was_reset {
        send(Value::Reset, true);
    }
    response
}

/// Draws the value of a widget that [has a line](WidgetKind::has_line).
fn draw_value(
    ui: &mut egui::Ui,
    label: &str,
    kind: &mut WidgetKind,
    in_row: bool,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    match kind {
        WidgetKind::Checkbox(checkbox) => {
            let (response, toggled) = draw_checkbox(ui, checkbox, label);
            if toggled {
                send(Value::Toggled(checkbox.on), true);
            }
            response
        }
        WidgetKind::Slider(slider) => {
            let mut widget = egui::Slider::new(&mut slider.value, slider.min..=slider.max)
                .logarithmic(slider.logarithmic)
                .suffix(&slider.suffix);
            if in_row {
                widget = widget.text(label);
            }
            if let Some(step) = slider.step {
                widget = widget.step_by(step);
            }
            widget = match slider.decimals {
                None => widget,
                Some(Decimals::Fixed(n)) => widget.fixed_decimals(n as usize),
                Some(Decimals::AtMost(n)) => widget.max_decimals(n as usize),
                Some(Decimals::Significant(n)) => {
                    widget.custom_formatter(move |v, _| significant(v, n))
                }
                // What's typed may have the gaps too: egui leaves them out.
                Some(Decimals::Grouped) => widget
                    .custom_formatter(|v, _| widgets::format_count(v as usize))
                    .integer(),
            };
            let response = ui.add(widget);
            send_number(&response, slider.value, send);
            response
        }
        WidgetKind::Number(number) => draw_number(ui, number, send),
        WidgetKind::Xyz(xyz) => draw_xyz(ui, label, xyz, send),
        WidgetKind::XyzButtons(hints) => {
            let (response, clicked) = draw_xyz_buttons(ui, label, hints);
            if let Some(axis) = clicked {
                send(Value::Picked(axis as u32), true);
            }
            response
        }
        WidgetKind::TextInput(input) => {
            let mut field = egui::TextEdit::singleline(&mut input.text);
            if !in_row || input.full_width {
                field = field.desired_width(f32::INFINITY);
            }
            if !input.placeholder.is_empty() {
                field = field.hint_text(&input.placeholder);
            }
            let response = ui.add(field);
            if input.focused {
                focus_as_it_appears(&response);
            }
            send_text(response, &input.text, send)
        }
        WidgetKind::Choice(choice) => draw_choice(ui, choice, in_row, send),
        WidgetKind::Color(color) => draw_color(ui, color, send),
        other => unreachable!("{other:?} has no line"),
    }
}

/// Draws a widget without a line (with `body`, if it's a group, whose lines
/// `dims` is for) and returns its response, for the tooltip.
fn draw_other(
    ui: &mut egui::Ui,
    widget: &mut Widget,
    body: &mut [Widget],
    (view, dims): (&View<'_>, bool),
    events: &mut Vec<Event>,
) -> Option<egui::Response> {
    let held = ui.input(|i| i.modifiers);
    let mut send = |value, done| {
        events.push(Event {
            id: widget.id.clone(),
            value,
            done,
            held,
        });
    };
    let label = widget.label.as_str();
    Some(match &mut widget.kind {
        WidgetKind::Heading => ui.heading(label),
        WidgetKind::Title => {
            let text = egui::RichText::new(label).strong().size(15.0);
            let title = egui::Label::new(text).truncate();
            let response = ui.add(title.sense(egui::Sense::click()));
            if response.double_clicked() {
                send(Value::DoubleClicked, true);
            }
            response
        }
        WidgetKind::Reading => {
            let text = egui::RichText::new(label).font(egui::FontId::monospace(10.5));
            ui.add(egui::Label::new(text.weak()).truncate())
        }
        WidgetKind::Text => ui.label(label),
        WidgetKind::Note => ui.label(egui::RichText::new(label).small().weak()),
        WidgetKind::Dim => ui.label(egui::RichText::new(label).weak()),
        WidgetKind::Warning => ui.label(warning_text(ui, label)),
        WidgetKind::Separator => ui.separator(),
        WidgetKind::Button(icon) => {
            let response = draw_button(ui, label, *icon, widget.hint.as_deref());
            // A click opens its menu instead.
            if response.clicked() && widget.menu == WidgetMenu::None {
                send(Value::Clicked, true);
            }
            response
        }
        WidgetKind::Link => {
            if !ui.layout().is_horizontal() {
                ui.add_space(4.0);
            }
            let response = ui.link(label);
            if response.clicked() {
                send(Value::Clicked, true);
            }
            response
        }
        WidgetKind::Item(item) => {
            let (response, did) = draw_item(ui, (view, &widget.id), label, item);
            match did {
                Some(Did::Clicked { twice: false }) => send(Value::Clicked, true),
                Some(Did::Clicked { twice: true }) => send(Value::DoubleClicked, true),
                // The event is of the item dragged here, not of this one.
                Some(Did::Took { id, place }) => {
                    let dropped = Dropped {
                        target: widget.id.clone(),
                        key: item.key,
                        place,
                    };
                    events.push(Event {
                        id,
                        value: Value::Dropped(dropped),
                        done: true,
                        held,
                    });
                }
                None => {}
            }
            response
        }
        WidgetKind::TextArea(area) => {
            ui.horizontal(|ui| {
                if !label.is_empty() {
                    ui.label(label);
                }
                if let Some(to) = &widget.reset
                    && reset_button(ui, &format!("Reset {label}"), to).clicked()
                {
                    send(Value::Reset, true);
                }
            });
            let response = ui.add(
                egui::TextEdit::multiline(&mut area.text)
                    .desired_rows(area.rows as usize)
                    .desired_width(f32::INFINITY),
            );
            send_text(response, &area.text, &mut send)
        }
        WidgetKind::Image(image) => {
            // `Images::update` made it when the view came in.
            let texture = view.images.texture(image.picture)?;
            let width = match image.full_width {
                true => ui.available_width(),
                false => image.size.0,
            };
            let size = Vec2::new(width, image.size.1);
            let sized = egui::load::SizedTexture::new(texture.id(), size);
            let picture = egui::Image::new(sized).alt_text(label);
            if !image.hears_pointer {
                return Some(ui.add(picture));
            }
            let response = ui.add(picture.sense(egui::Sense::click_and_drag()));
            let rect = response.rect;
            let at = |pos: Pos2| {
                let part = (pos - rect.min) / rect.size();
                (part.x.into(), part.y.into())
            };
            send_pointer(ui, &response, at, &mut send);
            response
        }
        WidgetKind::Plot(plot) => draw_plot(ui, label, plot, &mut send),
        WidgetKind::Histogram(histogram) => draw_histogram(ui, label, histogram, &mut send),
        WidgetKind::Progress(fraction) => {
            let bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0));
            ui.add(match label {
                "" => bar.show_percentage(),
                text => bar.text(text),
            })
        }
        WidgetKind::Row
        | WidgetKind::WrappedRow
        | WidgetKind::LabeledRow
        | WidgetKind::AtEnd
        | WidgetKind::Group
        | WidgetKind::Indented
        | WidgetKind::Collapsing(_)
        | WidgetKind::Branch(_)
        | WidgetKind::Footer => draw_group(ui, widget, body, (view, dims), events),
        // Consumed by the group it closes (`check` turned away stray ones), and
        // by the widget it's of.
        WidgetKind::End | WidgetKind::Menu(_) => return None,
        // On a line of its own ([`draw_line`]).
        WidgetKind::Checkbox(_)
        | WidgetKind::Slider(_)
        | WidgetKind::Number(_)
        | WidgetKind::Xyz(_)
        | WidgetKind::XyzButtons(_)
        | WidgetKind::TextInput(_)
        | WidgetKind::Choice(_)
        | WidgetKind::Color(_) => return None,
    })
}

/// Whether `widget` is a row and nothing more: not greyed out, without a tooltip.
fn is_plain_row(widget: &Widget) -> bool {
    widget.kind == WidgetKind::Row && widget.enabled && widget.hint.is_none()
}

/// Draws the group `widget` opens, with `body` in it, whose lines `dims` is for.
fn draw_group(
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

/// A checkbox, or the icon it's shown as, and whether it was clicked.
fn draw_checkbox(
    ui: &mut egui::Ui,
    checkbox: &mut Checkbox,
    label: &str,
) -> (egui::Response, bool) {
    let (on, off) = match checkbox.look {
        CheckboxLook::Icons(on, off) => (on, off),
        CheckboxLook::Toggle(icon) => (icon, icon),
        CheckboxLook::Pressed => {
            let response = ui.selectable_label(checkbox.on, label);
            let clicked = response.clicked();
            checkbox.on ^= clicked;
            return (response, clicked);
        }
        look => {
            let text = if look == CheckboxLook::Line {
                ""
            } else {
                label
            };
            let response = ui.checkbox(&mut checkbox.on, text);
            let changed = response.changed();
            return (response, changed);
        }
    };
    let glyph = egui::RichText::new(if checkbox.on { on } else { off });
    let glyph = if checkbox.on { glyph } else { glyph.weak() };
    let response = ui.add(egui::Button::new(glyph).frame(false));
    let clicked = response.clicked();
    checkbox.on ^= clicked;
    let (enabled, on) = (ui.is_enabled(), checkbox.on);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, label));
    (response, clicked)
}

/// A button, or its icon alone if it has no label, named `hint` then.
fn draw_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<&str>,
    hint: Option<&str>,
) -> egui::Response {
    let Some(icon) = icon else {
        return ui.button(label);
    };
    if !label.is_empty() {
        return ui.button(format!("{icon}  {label}"));
    }
    let response = ui.add(egui::Button::new(icon).frame(false));
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, hint.unwrap_or_default())
    });
    response
}

/// Gives the text field of `response` the keyboard if it wasn't there in the
/// last pass. Not whenever it has lost it: it's still drawn after the user
/// leaves it, until the plugin answers without it.
fn focus_as_it_appears(response: &egui::Response) {
    let key = response.id.with("last drawn");
    let now = response.ctx.cumulative_pass_nr();
    let last: Option<u64> = response.ctx.data(|d| d.get_temp(key));
    response.ctx.data_mut(|d| d.insert_temp(key, now));
    if last.is_none_or(|last| last + 1 < now) {
        response.request_focus();
    }
}

/// A choice's options: side by side on one track, as the built-in ones are, where
/// there's a line to fill and they fit in it, else a list that opens. As icons,
/// they're narrow enough for a row too.
fn draw_choice(
    ui: &mut egui::Ui,
    choice: &mut Choice,
    in_row: bool,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    let Choice {
        options,
        selected,
        hints,
        icons,
        headings,
        side_by_side: always,
    } = choice;
    let was = *selected;
    let shown = options[was as usize].as_str();
    let hint = |k: u32| hints.get(k as usize).map_or("", String::as_str);
    let fit = *always || !in_row && side_by_side(ui, options) <= ui.available_width();
    let mut add = |ui: &mut egui::Ui| {
        for (k, option) in (0..).zip(options.iter()) {
            if !fit && let Some((_, heading)) = headings.iter().find(|(at, _)| *at == k) {
                ui.label(egui::RichText::new(heading).weak());
            }
            let response = ui.selectable_value(selected, k, option);
            if !hint(k).is_empty() {
                response.on_hover_text(hint(k));
            }
        }
    };
    let response = if !icons.is_empty() {
        let add = |ui: &mut egui::Ui| {
            for ((k, option), icon) in (0..).zip(options.iter()).zip(icons.iter()) {
                widgets::icon_value_help(ui, selected, k, icon, option, hint(k));
            }
        };
        ui.scope(|ui| widgets::choice(ui, add)).response
    } else if fit {
        ui.scope(|ui| widgets::choice(ui, add)).response
    } else {
        egui::ComboBox::from_id_salt("choice")
            .selected_text(shown)
            .show_ui(ui, &mut add)
            .response
    };
    if *selected != was {
        send(Value::Picked(*selected), true);
    }
    response
}

/// How wide `options` are beside each other, as buttons without gaps.
fn side_by_side(ui: &egui::Ui, options: &[String]) -> f32 {
    let wrap = Some(egui::TextWrapMode::Extend);
    let text = |option: &String| {
        egui::WidgetText::from(option)
            .into_galley(ui, wrap, f32::INFINITY, egui::TextStyle::Button)
            .size()
            .x
    };
    let padding = 2.0 * ui.spacing().button_padding.x;
    options.iter().map(|option| text(option) + padding).sum()
}

fn significant(value: f64, digits: u32) -> String {
    format_significant(value as f32, digits as i32)
}

/// A number dragged or typed in.
pub(super) fn draw_number(
    ui: &mut egui::Ui,
    number: &mut Number,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    let (min, max) = (
        number.min.unwrap_or(f64::NEG_INFINITY),
        number.max.unwrap_or(f64::INFINITY),
    );
    let mut drag = egui::DragValue::new(&mut number.value)
        .range(min..=max)
        .speed(number.speed)
        .suffix(number.suffix.as_str());
    drag = match number.decimals {
        None => drag,
        Some(Decimals::Fixed(n)) => drag.fixed_decimals(n as usize),
        Some(Decimals::AtMost(n)) => drag.max_decimals(n as usize),
        Some(Decimals::Significant(n)) => drag.custom_formatter(move |v, _| significant(v, n)),
        Some(Decimals::Grouped) => drag
            .custom_formatter(|v, _| widgets::format_count(v as usize))
            .max_decimals(0),
    };
    let mut response = ui.add(drag);
    // A drag value has no steps of its own: the value is rounded to
    // them as it changes.
    if let Some(step) = number.step
        && response.changed()
    {
        let stepped = ((number.value / step).round() * step).clamp(min, max);
        if stepped != number.value {
            number.value = stepped;
            response.mark_changed();
        }
    }
    send_number(&response, number.value, send);
    response
}

/// Sends what `response`, a number's or a slider's, made of its `value`. Dragged,
/// or typed in (each key changes it), it's done once the drag ends or the field
/// is left.
fn send_number(response: &egui::Response, value: f64, send: &mut impl FnMut(Value, bool)) {
    let busy = response.dragged() || response.has_focus();
    let left = left(response);
    if response.changed() {
        send(Value::Number(value), !busy);
    } else if response.drag_stopped() || left {
        send(Value::Number(value), true);
    }
}

/// A `Warning`'s text.
pub(super) fn warning_text(ui: &egui::Ui, text: &str) -> egui::RichText {
    egui::RichText::new(format!("⚠ {text}"))
        .small()
        .color(ui.visuals().warn_fg_color)
}

/// A color button, which opens a picker.
fn draw_color(
    ui: &mut egui::Ui,
    color: &mut (f32, f32, f32),
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut rgb = [byte(color.0), byte(color.1), byte(color.2)];
    let response = ui.color_edit_button_srgb(&mut rgb);
    // The picker is dragged in a popup, which this response doesn't
    // see: done once no button is held. A change made by a drag
    // ends with the release, which changes nothing, so a flag in
    // egui's memory remembers to send it then.
    let unfinished = ui.id().with("unfinished");
    let held = ui.input(|i| i.pointer.any_down());
    if response.changed() {
        let float = |c: u8| f32::from(c) / 255.0;
        *color = (float(rgb[0]), float(rgb[1]), float(rgb[2]));
        send(Value::Color(*color), !held);
        ui.data_mut(|d| d.insert_temp(unfinished, held));
    } else if !held && ui.data(|d| d.get_temp(unfinished)).unwrap_or(false) {
        send(Value::Color(*color), true);
        ui.data_mut(|d| d.insert_temp(unfinished, false));
    }
    response
}

/// Whether the user just left the field of `response`, said once. egui's
/// `lost_focus` can say so in two passes in a row, and in the second the field may
/// have an older text or number again, from a view made before the plugin heard of
/// the first.
fn left(response: &egui::Response) -> bool {
    if !response.lost_focus() {
        return false;
    }
    let key = response.id.with("left");
    let now = response.ctx.cumulative_pass_nr();
    let last: Option<u64> = response.ctx.data(|d| d.get_temp(key));
    response.ctx.data_mut(|d| d.insert_temp(key, now));
    last.is_none_or(|last| last + 1 < now)
}

/// Sends a text field's events: one per change while typing, then a last,
/// done, once the field is left.
fn send_text(
    response: egui::Response,
    text: &str,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    if response.changed() {
        send(Value::Text(text.to_owned()), false);
    }
    if left(&response) {
        let cancelled = response.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let left = match cancelled {
            true => Value::Cancelled,
            false => Value::Text,
        };
        send(left(text.to_owned()), true);
    }
    response
}

/// Sends what the pointer does on an image or a plot that hears it: an event
/// as it's pressed, one per move, and a last, done, as it's let go. `at` is
/// what a place on the screen is on the widget.
pub(super) fn send_pointer(
    ui: &egui::Ui,
    response: &egui::Response,
    at: impl Fn(Pos2) -> (f64, f64),
    send: &mut impl FnMut(Value, bool),
) {
    // Where it was pressed is kept here: egui has forgotten by the frame it's
    // let go in.
    let key = response.id.with("pressed at");
    let began: Option<(f64, f64)> = ui.data(|d| d.get_temp(key));
    let (pos, origin, moved, down, released) = ui.input(|i| {
        let p = &i.pointer;
        (
            p.latest_pos(),
            p.press_origin(),
            p.delta() != Vec2::ZERO,
            p.primary_down(),
            p.primary_released(),
        )
    });
    let down = down && response.is_pointer_button_down_on();
    let pressed_at = began.or_else(|| {
        let pos = origin.or(pos)?;
        (down || response.clicked()).then(|| at(pos))
    });
    let (Some(pressed_at), Some(pos)) = (pressed_at, pos) else {
        return;
    };
    let mut point = |clicks, done| {
        let at = at(pos);
        let pointed = Pointed {
            at,
            pressed_at,
            clicks,
        };
        send(Value::Pointed(pointed), done);
    };
    if down {
        ui.data_mut(|d| d.insert_temp(key, pressed_at));
        if began.is_none() || moved {
            point(0, false);
        }
        return;
    }
    ui.data_mut(|d| d.remove_temp::<(f64, f64)>(key));
    // Not let go here: the widget was gone when it was, and the drag with it.
    if released {
        let clicks = if response.double_clicked() {
            2
        } else {
            u32::from(response.clicked())
        };
        point(clicks, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The events of a text field and a number, each focused in turn, typed in and
    /// left with `key`. The value is put back after each frame, as a view made
    /// before its owner heard of the change does.
    fn told(widget: WidgetKind, key: egui::Key) -> Vec<(Value, bool)> {
        let ctx = egui::Context::default();
        let mut told = Vec::new();
        let mut frame = |events: Vec<egui::Event>, focus: bool| {
            let mut kind = widget.clone();
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let mut send = |value, done| told.push((value, done));
                let response = match &mut kind {
                    WidgetKind::Number(number) => draw_number(ui, number, &mut send),
                    WidgetKind::TextInput(input) => {
                        let response = ui.text_edit_singleline(&mut input.text);
                        send_text(response, &input.text, &mut send)
                    }
                    other => unreachable!("{other:?}"),
                };
                if focus {
                    response.request_focus();
                }
            });
            output.textures_delta.clear();
        };
        frame(Vec::new(), true);
        frame(Vec::new(), false);
        frame(vec![egui::Event::Text("7".into())], false);
        let press = egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![press], false);
        for _ in 0..3 {
            frame(Vec::new(), false);
        }
        told
    }

    #[test]
    fn a_field_is_told_as_left_once() {
        let field = || WidgetKind::TextInput(super::super::TextInput::default());
        let done = |key| told(field(), key).into_iter().filter(|(_, done)| *done);
        let left: Vec<_> = done(egui::Key::Enter).map(|(value, _)| value).collect();
        assert!(matches!(left[..], [Value::Text(_)]), "{left:?}");
        let left: Vec<_> = done(egui::Key::Escape).map(|(value, _)| value).collect();
        assert!(matches!(left[..], [Value::Cancelled(_)]), "{left:?}");

        let number = Number {
            value: 1.0,
            min: None,
            max: None,
            speed: 1.0,
            step: None,
            decimals: None,
            suffix: String::new(),
        };
        let told = told(WidgetKind::Number(number), egui::Key::Enter);
        let done = told.iter().filter(|(_, done)| *done).count();
        assert_eq!(done, 1, "{told:?}");
    }
}
