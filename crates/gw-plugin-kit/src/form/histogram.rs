//! Drawing a histogram, with the range picked on it.

use glam::Vec3;
use gw_plugin_api::egui::{self, Align2, Pos2, Rect, Stroke};

use super::{Histogram, Rgb, Value};
use crate::overlay::HANDLE_REACH;
use crate::widgets::to_color32;

/// How high the strip of colors under the bars is, in points.
const STRIP: f32 = 6.0;

/// Which part of a range a drag moves, kept while it lasts.
#[derive(Clone, Copy)]
enum Grab {
    Start,
    End,
    /// A new range, from where the drag began (a place on the screen).
    New(f32),
}

/// Draws `histogram`, named `label` for screen readers and tests. A drag
/// changes its range before it's drawn, so the range follows the pointer
/// without waiting for the panel's code; a double click lets everything in.
pub(super) fn draw_histogram(
    ui: &mut egui::Ui,
    label: &str,
    histogram: &mut Histogram,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    let strip = if histogram.strip.is_empty() {
        0.0
    } else {
        STRIP
    };
    let size = egui::vec2(ui.available_width().max(60.0), histogram.height + strip);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, label));
    let bars = rect.with_max_y(rect.top() + histogram.height);

    if drag_range(ui, &response, histogram, bars) {
        send(Value::Range(histogram.range), !response.dragged());
    }
    if response.double_clicked() {
        histogram.range = [f32::NEG_INFINITY, f32::INFINITY];
        send(Value::Range(histogram.range), true);
    }

    let painter = ui.painter_at(rect);
    paint_range(&painter, ui.visuals(), histogram, bars);
    paint_bars(&painter, ui.visuals(), histogram, bars);
    paint_ends(&painter, histogram, bars);
    let cell = bars.width() / histogram.strip.len().max(1) as f32;
    for (k, &color) in histogram.strip.iter().enumerate() {
        let left = bars.left() + k as f32 * cell;
        let cell = Rect::from_x_y_ranges(left..=left + cell, bars.bottom()..=rect.bottom());
        painter.rect_filled(cell, 0.0, color32(color));
    }
    response.on_hover_ui_at_pointer(|ui| {
        let bar = ui.ctx().pointer_latest_pos().and_then(|pos| {
            let part = ((pos.x - bars.left()) / bars.width()).clamp(0.0, 1.0);
            let last = histogram.hints.len().checked_sub(1)?;
            Some(((part * histogram.hints.len() as f32) as usize).min(last))
        });
        if let Some(bar) = bar {
            ui.label(&histogram.hints[bar]);
        }
        let how = "Drag to pick a range · past an edge: no limit · double-click: reset";
        ui.label(egui::RichText::new(how).weak());
    })
}

/// Moves the range as `response` is dragged, and returns whether it's being
/// dragged or was let go now.
fn drag_range(
    ui: &egui::Ui,
    response: &egui::Response,
    histogram: &mut Histogram,
    bars: Rect,
) -> bool {
    let key = response.id.with("grab");
    let place = |x: f32| match (x - bars.left()) / bars.width() {
        t if t <= 0.0 => f32::NEG_INFINITY,
        t if t >= 1.0 => f32::INFINITY,
        t => t,
    };
    // From where the button went down: a drag only starts once the pointer
    // has moved a little.
    if response.drag_started()
        && let Some(pos) =
            (ui.input(|i| i.pointer.press_origin())).or(response.interact_pointer_pos())
    {
        let [start, end] = histogram
            .range
            .map(|t| (pos.x - (bars.left() + t.clamp(0.0, 1.0) * bars.width())).abs());
        let grab = if !lets_all_in(histogram) && start.min(end) <= HANDLE_REACH {
            if start <= end { Grab::Start } else { Grab::End }
        } else {
            Grab::New(pos.x)
        };
        ui.data_mut(|d| d.insert_temp(key, grab));
    }
    let grab: Option<Grab> = ui.data(|d| d.get_temp(key));
    let (Some(mut grab), Some(pos)) = (grab, response.interact_pointer_pos()) else {
        return false;
    };
    if !(response.dragged() || response.drag_stopped()) {
        return false;
    }
    let range = &mut histogram.range;
    match grab {
        Grab::New(from) => *range = [place(from.min(pos.x)), place(from.max(pos.x))],
        Grab::Start => range[0] = place(pos.x),
        Grab::End => range[1] = place(pos.x),
    }
    if !histogram.wraps && range[0] > range[1] {
        range.swap(0, 1);
        grab = match grab {
            Grab::Start => Grab::End,
            _ => Grab::Start,
        };
    }
    if response.dragged() {
        ui.data_mut(|d| d.insert_temp(key, grab));
    } else {
        ui.data_mut(|d| d.remove::<Grab>(key));
    }
    true
}

/// Whether the range goes round, from its start past the right edge to its
/// end.
fn wrapped(histogram: &Histogram) -> bool {
    histogram.wraps && histogram.range[0] > histogram.range[1]
}

fn lets_all_in(histogram: &Histogram) -> bool {
    let [start, end] = histogram.range;
    !histogram.inverted && !wrapped(histogram) && start <= 0.0 && end >= 1.0
}

/// Whether the range holds the place `t`.
fn holds(histogram: &Histogram, t: f32) -> bool {
    let [start, end] = histogram.range;
    let inside = match wrapped(histogram) {
        true => t >= start || t <= end,
        false => t >= start && t <= end,
    };
    inside != histogram.inverted
}

/// The background, shaded where the range is.
fn paint_range(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    histogram: &Histogram,
    bars: Rect,
) {
    painter.rect_filled(bars, 2.0, visuals.extreme_bg_color);
    let [start, end] = histogram.range.map(|t| t.clamp(0.0, 1.0));
    let shade = color32(histogram.color).gamma_multiply(0.12);
    // Its ends cut the width in up to three parts, each in it or not.
    let cuts = [0.0, start.min(end), start.max(end), 1.0];
    for part in cuts.windows(2) {
        let (a, b) = (part[0], part[1]);
        if a < b && holds(histogram, (a + b) * 0.5) {
            let x = |t: f32| bars.left() + t * bars.width();
            let part = Rect::from_x_y_ranges(x(a)..=x(b), bars.y_range());
            painter.rect_filled(part, 0.0, shade);
        }
    }
}

/// The bars, dimmed outside the range, with the texts at the top.
fn paint_bars(painter: &egui::Painter, visuals: &egui::Visuals, histogram: &Histogram, bars: Rect) {
    let weak = visuals.weak_text_color();
    if histogram.bars.is_empty() {
        let font = egui::FontId::proportional(11.0);
        let center = Align2::CENTER_CENTER;
        painter.text(bars.center(), center, &histogram.empty, font, weak);
    }
    let width = bars.width() / histogram.bars.len() as f32;
    let (inside, outside) = (
        visuals.text_color().gamma_multiply(0.75),
        weak.gamma_multiply(0.5),
    );
    let part_color = color32(histogram.color).gamma_multiply(0.8);
    for (k, &(all, part)) in histogram.bars.iter().enumerate() {
        let left = bars.left() + k as f32 * width;
        let height = all * (bars.height() - 2.0);
        let bar = |height: f32| {
            Rect::from_min_max(
                Pos2::new(left, bars.bottom() - height),
                Pos2::new(left + width.max(1.0), bars.bottom()),
            )
        };
        let center = (k as f32 + 0.5) / histogram.bars.len() as f32;
        let color = if holds(histogram, center) {
            inside
        } else {
            outside
        };
        if all > 0.0 {
            painter.rect_filled(bar(height), 0.0, color);
        }
        if part > 0.0 {
            painter.rect_filled(bar(height * part), 0.0, part_color);
        }
    }
    let font = egui::FontId::proportional(10.0);
    let [left, right] = &histogram.beyond;
    let at = bars.left_top() + egui::vec2(2.0, 1.0);
    painter.text(at, Align2::LEFT_TOP, left, font.clone(), weak);
    let at = bars.right_top() + egui::vec2(-2.0, 1.0);
    painter.text(at, Align2::RIGHT_TOP, right, font, weak);
}

/// Lines at the range's ends, but for one without a limit.
fn paint_ends(painter: &egui::Painter, histogram: &Histogram, bars: Rect) {
    if lets_all_in(histogram) {
        return;
    }
    let stroke = Stroke::new(1.5, color32(histogram.color));
    for end in histogram.range.into_iter().filter(|end| end.is_finite()) {
        let x = bars.left() + end.clamp(0.0, 1.0) * bars.width();
        painter.vline(x, bars.y_range(), stroke);
    }
}

fn color32((r, g, b): Rgb) -> egui::Color32 {
    to_color32(Vec3::new(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_holds_what_is_between_its_ends_or_around_them() {
        let held = |range, wraps, inverted| {
            let histogram = Histogram {
                range,
                wraps,
                inverted,
                ..Histogram::default()
            };
            [0.1, 0.5, 0.9].map(|t| holds(&histogram, t))
        };
        let open = f32::INFINITY;
        assert_eq!(held([0.2, open], false, false), [false, true, true]);
        assert_eq!(held([0.2, 0.7], false, true), [true, false, true]);
        assert_eq!(held([0.8, 0.2], true, false), [true, false, true]);
    }
}
