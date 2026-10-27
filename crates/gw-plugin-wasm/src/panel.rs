//! Sandboxed panels: the host's side of the `panels`, `overlays` and
//! `settings` interfaces of `wit/gausswerk.wit`. A plugin describes its
//! widgets as data (`view`); [`WasmPanel`] checks them, draws them with egui
//! and sends what the user did back as events (`update`), then asks for the
//! widgets again. Its shapes in the scene (`overlay`) are data too.

use std::rc::Rc;

use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::Document;
use gw_plugin_api::{EditorContext, OverlayContext, Panel, PanelCategory};

use crate::bindings::optional::exports::gausswerk::plugin::overlays::Shape;
use crate::bindings::optional::exports::gausswerk::plugin::panels::{
    Category, Event, PanelInfo, Value, Widget, WidgetKind,
};
use crate::{Instance, edit, host};

/// More widgets than this is a mistake (or a plugin trying to slow the app
/// down): the panel shows an error instead.
pub const MAX_WIDGETS: usize = 1000;

/// The most shapes a panel's overlay may have; with more it draws none.
pub const MAX_SHAPES: usize = 10_000;

/// The most a panel's or tool's saved settings may take, in bytes; larger
/// ones aren't kept.
const MAX_SETTINGS: usize = 64 << 10;

/// `saved`, if it's small enough to keep; `owner` (a panel's title, a
/// tool's name) tags the warning if it isn't.
pub(crate) fn kept_settings(saved: String, owner: &str) -> Option<String> {
    if saved.len() > MAX_SETTINGS {
        log::warn!("{owner}: settings over {MAX_SETTINGS} bytes not kept");
        return None;
    }
    Some(saved)
}

/// What a cached view or overlay is for: the document state
/// ([`host::revision`]) and the plugin's [`Instance::changes`].
type Key = (u64, u64);

/// One of a component's panels.
pub(crate) struct WasmPanel {
    id: String,
    title: String,
    category: PanelCategory,
    instance: Rc<Instance>,
    /// Whether the plugin exports `overlays`, so the other plugins' panels
    /// skip the call each frame.
    has_overlays: bool,
    /// What the last `view` gave, checked: the widgets, or why they can't
    /// be shown.
    view: Result<Vec<Widget>, String>,
    /// What `view` is for; `None` until the first.
    view_key: Option<Key>,
    /// What the last `overlay` gave (checked: empty if it couldn't be
    /// drawn), and what for.
    overlay: Option<(Key, Vec<Shape>)>,
}

impl WasmPanel {
    /// `title` is the tab's (made unique by the caller), not necessarily
    /// the plugin's.
    pub fn new(info: &PanelInfo, title: String, instance: Rc<Instance>) -> Self {
        Self {
            id: info.id.clone(),
            title,
            category: match info.category {
                Category::Scene => PanelCategory::Scene,
                Category::Edit => PanelCategory::Edit,
                Category::Setup => PanelCategory::Setup,
                Category::Generate => PanelCategory::Generate,
                Category::Process => PanelCategory::Process,
                Category::Other => PanelCategory::Other,
            },
            has_overlays: instance.has_overlays(),
            instance,
            view: Ok(Vec::new()),
            view_key: None,
            overlay: None,
        }
    }

    fn key(&self, doc: &Document) -> Key {
        (host::revision(doc), self.instance.changes.get())
    }

    fn refresh(&mut self, ui: &egui::Ui, doc: &Document) {
        self.view = match self.instance.view(&self.id, doc) {
            Ok(widgets) => check(&widgets).map(|()| widgets),
            Err(e) => Err(e.to_string()),
        };
        self.view_key = Some(self.key(doc));
        // `view` may have changed what the overlay shows (the example
        // counts in it), and the viewport may already have been drawn this
        // frame: ask again, next frame.
        if self.has_overlays {
            self.overlay = None;
            ui.ctx().request_repaint();
        }
    }
}

impl Panel for WasmPanel {
    fn title(&self) -> &str {
        &self.title
    }

    fn category(&self) -> PanelCategory {
        self.category
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(why) = self.instance.broken.get() {
            ui.label(egui::RichText::new(format!("The plugin stopped: {why}")).weak());
            return;
        }
        // Cached until the document or the plugin changes (an event below,
        // a menu item), so an idle panel costs no calls into the plugin.
        if self.view_key != Some(self.key(ctx.document)) {
            self.refresh(ui, ctx.document);
        }
        // Collected while drawing and sent afterwards: drawing borrows the
        // widgets, which an answer from the plugin replaces.
        let mut events = Vec::new();
        match &mut self.view {
            Ok(widgets) => {
                // Events may ask for edits, which can't be made while one is
                // under way.
                ui.add_enabled_ui(ctx.can_edit, |ui| draw(ui, widgets, &mut events));
            }
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        if events.is_empty() {
            return;
        }
        // A copy of the reference, so `commands` doesn't borrow `ctx`.
        let doc = ctx.document;
        let mut commands = edit::Commands::new(doc);
        for event in &events {
            match self.instance.update(&self.id, event, doc) {
                Ok(actions) => self.instance.finish(actions, ctx, &mut commands),
                Err(e) => ctx.set_status(format!("{}: {e}", self.title)),
            }
        }
        // Now rather than next frame, which may not come until the user
        // moves the mouse again.
        self.refresh(ui, doc);
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !self.has_overlays || self.instance.broken.get().is_some() {
            return;
        }
        let key = self.key(ctx.document);
        if self.overlay.as_ref().is_none_or(|(k, _)| *k != key) {
            let shapes = match self.instance.overlay(&self.id, ctx.document) {
                Ok(shapes) => match check_shapes(&shapes) {
                    Ok(()) => shapes,
                    Err(e) => {
                        log::warn!("{}: overlay not drawn: {e}", self.title);
                        Vec::new()
                    }
                },
                // Trapped: the panel says so.
                Err(_) => Vec::new(),
            };
            self.overlay = Some((key, shapes));
        }
        let Some((_, shapes)) = &self.overlay else {
            return;
        };
        let point = |(x, y, z): (f32, f32, f32)| Vec3::new(x, y, z);
        for shape in shapes {
            match *shape {
                Shape::Line(line) => {
                    let stroke = (line.width, color32(line.color));
                    ctx.scene.line(point(line.a), point(line.b), stroke);
                }
                Shape::Marker(marker) => {
                    let center = point(marker.center);
                    ctx.scene
                        .marker(center, marker.radius, color32(marker.color));
                }
            }
        }
    }

    fn save_settings(&self) -> Option<String> {
        // A trap has been logged, and has switched the plugin off.
        let saved = self.instance.save_settings(&self.id).ok()??;
        kept_settings(saved, &self.title)
    }

    fn load_settings(&mut self, saved: &str) {
        // A trap has been logged, and has switched the plugin off.
        let _ = self.instance.load_settings(&self.id, saved);
    }
}

/// An sRGB-encoded color from a plugin, 0 to 1.
pub(crate) fn color32((r, g, b, a): (f32, f32, f32, f32)) -> Color32 {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(byte(r), byte(g), byte(b), byte(a))
}

/// Whether `shapes` can be drawn: not too many, numbers finite, sizes from
/// 0 to 100 points.
pub fn check_shapes(shapes: &[Shape]) -> Result<(), String> {
    if shapes.len() > MAX_SHAPES {
        return Err(format!("more than {MAX_SHAPES} shapes"));
    }
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let size = |s: f32| (0.0..=100.0).contains(&s);
    let ok = shapes.iter().all(|shape| match *shape {
        Shape::Line(l) => {
            let ((ax, ay, az), (bx, by, bz)) = (l.a, l.b);
            finite(&[ax, ay, az, bx, by, bz]) && size(l.width)
        }
        Shape::Marker(m) => {
            let (x, y, z) = m.center;
            finite(&[x, y, z]) && size(m.radius)
        }
    });
    if ok {
        Ok(())
    } else {
        Err("a shape with a position that isn't a number, or a size out of range".into())
    }
}

/// Whether `widgets` can be drawn: groups closed, not too many, numbers
/// finite and in range, ids of widgets with state unique.
pub fn check(widgets: &[Widget]) -> Result<(), String> {
    if widgets.len() > MAX_WIDGETS {
        return Err(format!("more than {MAX_WIDGETS} widgets"));
    }
    let mut depth = 0usize;
    let mut ids = std::collections::HashSet::new();
    for widget in widgets {
        let keeps_state = match &widget.kind {
            WidgetKind::Heading | WidgetKind::Text | WidgetKind::Separator => false,
            WidgetKind::Row => {
                depth += 1;
                false
            }
            WidgetKind::Collapsing(_) => {
                depth += 1;
                true
            }
            WidgetKind::End => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("an `end` without a `row` or `collapsing`")?;
                false
            }
            WidgetKind::Slider(s) => {
                let finite = [s.value, s.min, s.max].iter().all(|v| v.is_finite());
                if !finite || s.min > s.max {
                    return Err(format!("slider {}: bad range", widget.id));
                }
                true
            }
            WidgetKind::Choice(c) => {
                if c.selected as usize >= c.options.len() {
                    return Err(format!("choice {}: no option {}", widget.id, c.selected));
                }
                true
            }
            WidgetKind::Color(rgb) => {
                if ![rgb.0, rgb.1, rgb.2].iter().all(|v| v.is_finite()) {
                    return Err(format!("color {}: not a number", widget.id));
                }
                true
            }
            WidgetKind::Button | WidgetKind::Checkbox(_) | WidgetKind::TextInput(_) => true,
        };
        if keeps_state && !ids.insert(widget.id.as_str()) {
            return Err(format!("two widgets named {}", widget.id));
        }
    }
    if depth > 0 {
        return Err("a `row` or `collapsing` without an `end`".into());
    }
    Ok(())
}

/// The index of the `end` closing the group `widgets[0]` opens, or 0 if it
/// opens none. `widgets` has been [`check`]ed.
fn group_end(widgets: &[Widget]) -> usize {
    let mut depth = 0;
    for (i, widget) in widgets.iter().enumerate() {
        match widget.kind {
            WidgetKind::Row | WidgetKind::Collapsing(_) => depth += 1,
            WidgetKind::End => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return i;
        }
    }
    0
}

/// Draws `widgets` (a [`check`]ed list, or a group's contents) and adds what
/// the user did to `events`. Values are changed in place as the user edits
/// them, so a slider follows the mouse before the plugin answers.
pub(crate) fn draw(ui: &mut egui::Ui, widgets: &mut [Widget], events: &mut Vec<Event>) {
    let mut i = 0;
    while i < widgets.len() {
        let end = i + group_end(&widgets[i..]);
        // Two borrows of one slice that can't overlap: the widget, and its
        // group's contents (without the closing `end`).
        let (widget, body) = widgets[i..=end].split_first_mut().expect("not empty");
        let body = match body {
            [contents @ .., _end] => contents,
            [] => body,
        };
        // Ids from the plugin's names rather than from the widgets'
        // positions, so a slider being dragged keeps its drag when a line
        // above it appears.
        // (An `Id` is a hash, so it doesn't keep `widget` borrowed.)
        let id = egui::Id::new(widget.id.as_str());
        ui.push_id(id, |ui| {
            ui.add_enabled_ui(widget.enabled, |ui| {
                let response = draw_one(ui, widget, body, events);
                if let (Some(response), Some(hint)) = (response, &widget.hint) {
                    response.on_hover_text(hint);
                }
            });
        });
        i = end + 1;
    }
}

/// Draws one widget (with `body`, if it's a group) and returns its
/// response, for the tooltip.
fn draw_one(
    ui: &mut egui::Ui,
    widget: &mut Widget,
    body: &mut [Widget],
    events: &mut Vec<Event>,
) -> Option<egui::Response> {
    let mut send = |value, done| {
        events.push(Event {
            id: widget.id.clone(),
            value,
            done,
        });
    };
    let label = widget.label.as_str();
    Some(match &mut widget.kind {
        WidgetKind::Heading => ui.heading(label),
        WidgetKind::Text => ui.label(label),
        WidgetKind::Separator => ui.separator(),
        WidgetKind::Button => {
            let response = ui.button(label);
            if response.clicked() {
                send(Value::Clicked, true);
            }
            response
        }
        WidgetKind::Checkbox(on) => {
            let response = ui.checkbox(on, label);
            if response.changed() {
                send(Value::Toggled(*on), true);
            }
            response
        }
        WidgetKind::Slider(slider) => {
            let response = ui.add(
                egui::Slider::new(&mut slider.value, slider.min..=slider.max)
                    .logarithmic(slider.logarithmic)
                    .text(label),
            );
            // Done once the drag ends, or straight away for a click or a
            // typed number.
            if response.changed() {
                send(Value::Number(slider.value), !response.dragged());
            } else if response.drag_stopped() {
                send(Value::Number(slider.value), true);
            }
            response
        }
        WidgetKind::TextInput(text) => {
            ui.horizontal(|ui| {
                if !label.is_empty() {
                    ui.label(label);
                }
                let response = ui.text_edit_singleline(text);
                if response.changed() {
                    send(Value::Text(text.clone()), false);
                }
                if response.lost_focus() {
                    send(Value::Text(text.clone()), true);
                }
                response
            })
            .inner
        }
        WidgetKind::Choice(choice) => {
            let selected = choice.options[choice.selected as usize].as_str();
            egui::ComboBox::from_label(label)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for (k, option) in choice.options.iter().enumerate() {
                        let k = k as u32;
                        if ui.selectable_label(choice.selected == k, option).clicked() {
                            choice.selected = k;
                            send(Value::Picked(k), true);
                        }
                    }
                })
                .response
        }
        WidgetKind::Color(color) => {
            let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mut rgb = [byte(color.0), byte(color.1), byte(color.2)];
            let response = ui
                .horizontal(|ui| {
                    let response = ui.color_edit_button_srgb(&mut rgb);
                    ui.label(label);
                    response
                })
                .inner;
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
        WidgetKind::Row => ui.horizontal(|ui| draw(ui, body, events)).response,
        WidgetKind::Collapsing(open) => {
            egui::CollapsingHeader::new(label)
                .default_open(*open)
                .show(ui, |ui| draw(ui, body, events))
                .header_response
        }
        // Consumed by the group it closes; `check` turned away stray ones.
        WidgetKind::End => return None,
    })
}
