//! A sandboxed plugin's widgets, as data: checked ([`check`]) and drawn
//! ([`draw`]) for panels and tools' options alike. The host works with one
//! widget type, `panels2`'s; the older `panels` interface's widgets (and
//! tools' options, which use them) are turned into it where they come in,
//! and its events back into theirs where they go out.

use std::collections::{HashMap, HashSet};

use gw_plugin_api::egui::{self, Pos2, Rect, Vec2};

use crate::bindings::optional::exports::gausswerk::plugin::panels as v1;
use crate::bindings::optional::exports::gausswerk::plugin::panels2::{
    Category, Choice, Event, PanelInfo, Plot, Slider, Value, Widget, WidgetKind,
};

/// More widgets than this is a mistake (or a plugin trying to slow the app
/// down): the panel shows an error instead.
pub const MAX_WIDGETS: usize = 1000;

/// The most pixels an image may have a side.
pub const MAX_IMAGE_SIDE: u32 = 1024;

/// The most bytes of pixels a view's images may have together: what it
/// can put on the GPU.
pub const MAX_IMAGE_BYTES: usize = 16 << 20;

/// The most points a view's plots may have together, since they're drawn
/// every frame.
pub const MAX_PLOT_POINTS: usize = 100_000;

/// Whether `widgets` can be drawn: groups closed, not too many, numbers
/// finite and in range, ids of widgets with state unique, images as large
/// as their pixels say and not too large, plots not too long.
pub fn check(widgets: &[Widget]) -> Result<(), String> {
    if widgets.len() > MAX_WIDGETS {
        return Err(format!("more than {MAX_WIDGETS} widgets"));
    }
    let finite = |values: &[f64]| values.iter().all(|v| v.is_finite());
    let mut depth = 0usize;
    let mut ids = HashSet::new();
    let (mut image_bytes, mut points) = (0usize, 0usize);
    for widget in widgets {
        let id = &widget.id;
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
                if !finite(&[s.value, s.min, s.max]) || s.min > s.max {
                    return Err(format!("slider {id}: bad range"));
                }
                true
            }
            WidgetKind::Choice(c) => {
                if c.selected as usize >= c.options.len() {
                    return Err(format!("choice {id}: no option {}", c.selected));
                }
                true
            }
            WidgetKind::Color(rgb) => {
                if !finite(&[rgb.0, rgb.1, rgb.2].map(f64::from)) {
                    return Err(format!("color {id}: not a number"));
                }
                true
            }
            WidgetKind::Number(n) => {
                // A missing limit is no limit: infinity, which is fine.
                let min = n.min.unwrap_or(f64::NEG_INFINITY);
                let max = n.max.unwrap_or(f64::INFINITY);
                let limits = [n.min, n.max].iter().flatten().all(|v| v.is_finite());
                if !n.value.is_finite() || !limits || min > max {
                    return Err(format!("number {id}: bad range"));
                }
                if !(n.speed.is_finite() && n.speed > 0.0) {
                    return Err(format!("number {id}: speed not above 0"));
                }
                if n.decimals.is_some_and(|d| d > 15) {
                    return Err(format!("number {id}: more than 15 decimals"));
                }
                true
            }
            WidgetKind::TextArea(t) => {
                if !(1..=100).contains(&t.rows) {
                    return Err(format!("text area {id}: {} rows", t.rows));
                }
                true
            }
            WidgetKind::Image(image) => {
                let (w, h) = (image.width, image.height);
                let sides = 1..=MAX_IMAGE_SIDE;
                if !sides.contains(&w) || !sides.contains(&h) {
                    return Err(format!(
                        "image {id}: {w}×{h} pixels (1 to {MAX_IMAGE_SIDE} a side)"
                    ));
                }
                let expected = w as usize * h as usize * 4;
                if image.pixels.len() != expected {
                    return Err(format!(
                        "image {id}: {} bytes for {w}×{h} pixels ({expected} expected)",
                        image.pixels.len()
                    ));
                }
                let (sw, sh) = image.size;
                let side = |s: f32| s > 0.0 && s <= 2048.0;
                if !(side(sw) && side(sh)) {
                    return Err(format!("image {id}: shown at a bad size"));
                }
                image_bytes += expected;
                if image_bytes > MAX_IMAGE_BYTES {
                    return Err(format!("more than {} MB of images", MAX_IMAGE_BYTES >> 20));
                }
                // Its texture is kept by id.
                true
            }
            WidgetKind::Plot(plot) => {
                if !(plot.height > 0.0 && plot.height <= 1000.0) {
                    return Err(format!("plot {id}: bad height"));
                }
                for series in &plot.series {
                    let (r, g, b) = series.color;
                    let numbers = series.points.iter().flat_map(|&(x, y)| [x, y]);
                    if !finite(&[r, g, b].map(f64::from))
                        || !numbers.into_iter().all(f64::is_finite)
                    {
                        return Err(format!("plot {id}: a number that isn't one"));
                    }
                    points += series.points.len();
                }
                if points > MAX_PLOT_POINTS {
                    return Err(format!("more than {MAX_PLOT_POINTS} points in plots"));
                }
                false
            }
            WidgetKind::Progress(p) => {
                if !p.is_finite() {
                    return Err(format!("progress {id}: not a number"));
                }
                false
            }
            WidgetKind::Button | WidgetKind::Checkbox(_) | WidgetKind::TextInput(_) => true,
        };
        if keeps_state && !ids.insert(id.as_str()) {
            return Err(format!("two widgets named {id}"));
        }
    }
    if depth > 0 {
        return Err("a `row` or `collapsing` without an `end`".into());
    }
    Ok(())
}

/// The textures of a view's images, by widget id, kept while their pixels
/// stay the same: a plugin sends its images again with every view (after
/// every event, while a slider is dragged), and uploading them to the GPU
/// each time would be wasted.
#[derive(Default)]
pub(crate) struct Images {
    /// A hash of each image's size and pixels, and its texture.
    textures: HashMap<String, (u64, egui::TextureHandle)>,
}

impl Images {
    /// Uploads the images in `widgets` (a [`check`]ed view) that are new or
    /// changed, and drops the textures of those no longer shown. Takes the
    /// pixels out of the widgets, since the textures have them now.
    /// `owner` (a panel's title) names the textures, which shows in egui's
    /// texture list.
    pub fn update(&mut self, ctx: &egui::Context, owner: &str, widgets: &mut [Widget]) {
        let mut shown = HashSet::new();
        for widget in widgets {
            let WidgetKind::Image(image) = &mut widget.kind else {
                continue;
            };
            let pixels = std::mem::take(&mut image.pixels);
            let size = [image.width as usize, image.height as usize];
            // A fast hash (aHash, which egui uses), not a cryptographic
            // one: a plugin that makes two of its images collide only
            // shows itself the wrong one.
            let hash = egui::epaint::util::hash((size, &pixels));
            shown.insert(widget.id.clone());
            if self
                .textures
                .get(&widget.id)
                .is_some_and(|(h, _)| *h == hash)
            {
                continue;
            }
            let picture = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
            let name = format!("{owner}/{}", widget.id);
            let texture = ctx.load_texture(name, picture, egui::TextureOptions::LINEAR);
            // Replaces (and so frees) the old texture, if any.
            self.textures.insert(widget.id.clone(), (hash, texture));
        }
        self.textures.retain(|id, _| shown.contains(id));
    }

    fn texture(&self, id: &str) -> Option<&egui::TextureHandle> {
        self.textures.get(id).map(|(_, texture)| texture)
    }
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

/// Draws `widgets` (a [`check`]ed list, or a group's contents), with the
/// images' textures from `images`, and adds what the user did to `events`.
/// Values are changed in place as the user edits them, so a slider follows
/// the mouse before the plugin answers.
pub(crate) fn draw(
    ui: &mut egui::Ui,
    widgets: &mut [Widget],
    images: &Images,
    events: &mut Vec<Event>,
) {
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
                let response = draw_one(ui, widget, body, images, events);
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
    images: &Images,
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
        WidgetKind::Number(number) => {
            ui.horizontal(|ui| {
                let range =
                    number.min.unwrap_or(f64::NEG_INFINITY)..=number.max.unwrap_or(f64::INFINITY);
                let mut drag = egui::DragValue::new(&mut number.value)
                    .range(range)
                    .speed(number.speed)
                    .suffix(number.suffix.as_str());
                if let Some(decimals) = number.decimals {
                    drag = drag.fixed_decimals(decimals as usize);
                }
                let response = ui.add(drag);
                if !label.is_empty() {
                    ui.label(label);
                }
                // Dragged, or typed in (each key changes it): done once the
                // drag ends or the field is left.
                let busy = response.dragged() || response.has_focus();
                if response.changed() {
                    send(Value::Number(number.value), !busy);
                } else if response.drag_stopped() || response.lost_focus() {
                    send(Value::Number(number.value), true);
                }
                response
            })
            .inner
        }
        WidgetKind::TextInput(text) => {
            ui.horizontal(|ui| {
                if !label.is_empty() {
                    ui.label(label);
                }
                let response = ui.text_edit_singleline(text);
                send_text(response, text, &mut send)
            })
            .inner
        }
        WidgetKind::TextArea(area) => {
            if !label.is_empty() {
                ui.label(label);
            }
            let response = ui.add(
                egui::TextEdit::multiline(&mut area.text)
                    .desired_rows(area.rows as usize)
                    .desired_width(f32::INFINITY),
            );
            send_text(response, &area.text, &mut send)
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
        WidgetKind::Image(image) => {
            // `Images::update` made it when the view came in.
            let texture = images.texture(&widget.id)?;
            let size = Vec2::new(image.size.0, image.size.1);
            let sized = egui::load::SizedTexture::new(texture.id(), size);
            ui.add(egui::Image::new(sized).alt_text(label))
        }
        WidgetKind::Plot(plot) => draw_plot(ui, label, plot),
        WidgetKind::Progress(fraction) => {
            let bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0));
            ui.add(match label {
                "" => bar.show_percentage(),
                text => bar.text(text),
            })
        }
        WidgetKind::Row => ui.horizontal(|ui| draw(ui, body, images, events)).response,
        WidgetKind::Collapsing(open) => {
            egui::CollapsingHeader::new(label)
                .default_open(*open)
                .show(ui, |ui| draw(ui, body, images, events))
                .header_response
        }
        // Consumed by the group it closes; `check` turned away stray ones.
        WidgetKind::End => return None,
    })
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
    if response.lost_focus() {
        send(Value::Text(text.to_owned()), true);
    }
    response
}

/// Draws a plot with egui's painter: a frame around axes that fit the
/// points, the lowest and highest value on each axis, the series as lines
/// with a legend, and, under the pointer, each series' point nearest to it
/// along x. (A plotting crate, `egui_plot`, would add zooming and ticks,
/// but also a dependency to keep in step with egui, for what a plugin's
/// panel needs: a curve to look at.)
fn draw_plot(ui: &mut egui::Ui, title: &str, plot: &Plot) -> egui::Response {
    let size = Vec2::new(ui.available_width(), plot.height);
    let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
    // Found by its title, as other widgets by their label (for screen
    // readers and tests).
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, title));
    let visuals = ui.visuals();
    let font = egui::TextStyle::Small.resolve(ui.style());
    let text_color = visuals.weak_text_color();
    let text = |pos, align, text: &str| {
        painter.text(pos, align, text, font.clone(), text_color);
    };

    // The data's range on each axis, a little larger so lines at the edges
    // show; a flat one gets some height.
    let all = plot.series.iter().flat_map(|s| &s.points);
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for &(x, y) in all {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    if lo.0 > hi.0 {
        (lo, hi) = ((0.0, 0.0), (1.0, 1.0));
    }
    let widen = |lo: f64, hi: f64| {
        let pad = if hi > lo { (hi - lo) * 0.05 } else { 0.5 };
        (lo - pad, hi + pad)
    };
    let ((x0, x1), (y0, y1)) = (widen(lo.0, hi.0), widen(lo.1, hi.1));
    // Points far apart enough (near ±1e308) make a span that isn't a
    // number, and positions that aren't either.
    if !(x1 - x0).is_finite() || !(y1 - y0).is_finite() {
        let message = "the plot's values are too far apart to draw";
        let center = response.rect.center();
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            message,
            font,
            text_color,
        );
        return response;
    }

    // Room on the left for the y values, and below for the x values.
    let (y_hi, y_lo) = (number(hi.1), number(lo.1));
    let width = |s: &str| {
        let galley = painter.layout_no_wrap(s.to_owned(), font.clone(), text_color);
        galley.size().x
    };
    let left = width(&y_hi).max(width(&y_lo)) + 4.0;
    let below = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
    let rect = response.rect;
    let area = Rect::from_min_max(
        rect.min + Vec2::new(left, 0.0),
        rect.max - Vec2::new(0.0, below),
    );
    painter.rect_stroke(
        area,
        0.0,
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let to_screen = |(x, y): (f64, f64)| {
        let fx = ((x - x0) / (x1 - x0)) as f32;
        let fy = ((y - y0) / (y1 - y0)) as f32;
        Pos2::new(
            area.left() + fx * area.width(),
            area.bottom() - fy * area.height(),
        )
    };
    use egui::Align2;
    let (top_y, bottom_y) = (to_screen((x0, hi.1)).y, to_screen((x0, lo.1)).y);
    text(
        Pos2::new(area.left() - 2.0, top_y),
        Align2::RIGHT_CENTER,
        &y_hi,
    );
    text(
        Pos2::new(area.left() - 2.0, bottom_y),
        Align2::RIGHT_CENTER,
        &y_lo,
    );
    let under = area.bottom() + 1.0;
    let (left_x, right_x) = (to_screen((lo.0, y0)).x, to_screen((hi.0, y0)).x);
    text(Pos2::new(left_x, under), Align2::CENTER_TOP, &number(lo.0));
    text(Pos2::new(right_x, under), Align2::CENTER_TOP, &number(hi.0));
    text(
        Pos2::new(area.center().x, under),
        Align2::CENTER_TOP,
        &plot.x_label,
    );
    let inside = area.shrink(4.0);
    text(inside.left_top(), Align2::LEFT_TOP, &plot.y_label);
    if !title.is_empty() {
        let color = visuals.text_color();
        painter.text(
            inside.center_top(),
            Align2::CENTER_TOP,
            title,
            font.clone(),
            color,
        );
    }

    let clipped = painter.with_clip_rect(area);
    let rgb = |(r, g, b): (f32, f32, f32)| crate::panel::color32((r, g, b, 1.0));
    let mut legend = inside.right_top();
    for series in &plot.series {
        let color = rgb(series.color);
        let points = series.points.iter().map(|&p| to_screen(p)).collect();
        clipped.line(points, egui::Stroke::new(1.5, color));
        if !series.name.is_empty() {
            let shown = painter.text(legend, Align2::RIGHT_TOP, &series.name, font.clone(), color);
            legend.y = shown.bottom();
        }
    }

    // Under the pointer: the nearest point (along x) of each series.
    if let Some(pointer) = response.hover_pos().filter(|p| area.contains(*p)) {
        let x = x0 + f64::from((pointer.x - area.left()) / area.width()) * (x1 - x0);
        clipped.vline(
            pointer.x,
            area.y_range(),
            visuals.widgets.noninteractive.bg_stroke,
        );
        let mut line = inside.left_bottom();
        for series in plot.series.iter().rev() {
            let nearest = series
                .points
                .iter()
                .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()));
            let Some(&point) = nearest else {
                continue;
            };
            let color = rgb(series.color);
            clipped.circle_filled(to_screen(point), 3.0, color);
            let (px, py) = point;
            let label = format!("{}: {}, {}", series.name, number(px), number(py));
            let shown = painter.text(line, Align2::LEFT_BOTTOM, label, font.clone(), color);
            line.y = shown.top();
        }
    }
    response
}

/// A number short enough for a plot's axis: three decimals at most, and
/// powers of ten for very large or small ones.
fn number(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && !(1e-3..1e6).contains(&a) {
        return format!("{v:.2e}");
    }
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The old `panels` interface's widgets (and tools' options, which use
/// them) as the newer ones, which have every kind they have: the host
/// draws only those.
impl From<v1::Widget> for Widget {
    fn from(w: v1::Widget) -> Self {
        use v1::WidgetKind as Old;
        let kind = match w.kind {
            Old::Heading => WidgetKind::Heading,
            Old::Text => WidgetKind::Text,
            Old::Separator => WidgetKind::Separator,
            Old::Button => WidgetKind::Button,
            Old::Checkbox(on) => WidgetKind::Checkbox(on),
            Old::Slider(s) => WidgetKind::Slider(Slider {
                value: s.value,
                min: s.min,
                max: s.max,
                logarithmic: s.logarithmic,
            }),
            Old::TextInput(text) => WidgetKind::TextInput(text),
            Old::Choice(c) => WidgetKind::Choice(Choice {
                options: c.options,
                selected: c.selected,
            }),
            Old::Color(rgb) => WidgetKind::Color(rgb),
            Old::Row => WidgetKind::Row,
            Old::Collapsing(open) => WidgetKind::Collapsing(open),
            Old::End => WidgetKind::End,
        };
        Self {
            id: w.id,
            label: w.label,
            hint: w.hint,
            enabled: w.enabled,
            kind,
        }
    }
}

/// An event for a widget of the old `panels` interface. The two `value`s
/// have the same cases: the new widgets send what the old ones did.
impl From<Event> for v1::Event {
    fn from(e: Event) -> Self {
        let value = match e.value {
            Value::Clicked => v1::Value::Clicked,
            Value::Toggled(on) => v1::Value::Toggled(on),
            Value::Number(n) => v1::Value::Number(n),
            Value::Text(text) => v1::Value::Text(text),
            Value::Picked(k) => v1::Value::Picked(k),
            Value::Color(rgb) => v1::Value::Color(rgb),
        };
        Self {
            id: e.id,
            value,
            done: e.done,
        }
    }
}

impl From<v1::PanelInfo> for PanelInfo {
    fn from(info: v1::PanelInfo) -> Self {
        use v1::Category as Old;
        let category = match info.category {
            Old::Scene => Category::Scene,
            Old::Edit => Category::Edit,
            Old::Setup => Category::Setup,
            Old::Generate => Category::Generate,
            Old::Process => Category::Process,
            Old::Other => Category::Other,
        };
        Self {
            id: info.id,
            title: info.title,
            category,
        }
    }
}
