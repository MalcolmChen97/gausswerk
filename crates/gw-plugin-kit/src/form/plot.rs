//! Drawing a plot: a sandboxed plugin's series as lines over axes that fit
//! them.

use glam::Vec3;
use gw_plugin_api::egui::{self, Align2, Pos2, Rect, Vec2};

use super::draw::send_pointer;
use super::{Plot, Rgb, Value};

/// How far a plot's texts are from its frame, in points.
const INSET: f32 = 4.0;

/// Draws a plot with egui's painter: a frame around axes that fit the
/// points, the lowest and highest value on each axis, the series as lines
/// with a legend, and, under the pointer, each series' point nearest to it
/// along x. (A plotting crate, `egui_plot`, would add zooming and ticks,
/// but also a dependency to keep in step with egui, for what a plugin's
/// panel needs: a curve to look at, or to drag on.)
pub(super) fn draw_plot(
    ui: &mut egui::Ui,
    title: &str,
    plot: &Plot,
    send: &mut impl FnMut(Value, bool),
) -> egui::Response {
    let size = Vec2::new(ui.available_width(), plot.height);
    let sense = match plot.hears_pointer {
        true => egui::Sense::click_and_drag(),
        false => egui::Sense::hover(),
    };
    let (response, painter) = ui.allocate_painter(size, sense);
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
        painter.text(center, Align2::CENTER_CENTER, message, font, text_color);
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
    let axes = Axes {
        area,
        x: (x0, x1),
        y: (y0, y1),
    };
    if plot.hears_pointer {
        send_pointer(ui, &response, |pos| axes.value(pos), send);
    }
    let (top_y, bottom_y) = (axes.place((x0, hi.1)).y, axes.place((x0, lo.1)).y);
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
    let (left_x, right_x) = (axes.place((lo.0, y0)).x, axes.place((hi.0, y0)).x);
    text(Pos2::new(left_x, under), Align2::CENTER_TOP, &number(lo.0));
    text(Pos2::new(right_x, under), Align2::CENTER_TOP, &number(hi.0));
    text(
        Pos2::new(area.center().x, under),
        Align2::CENTER_TOP,
        &plot.x_label,
    );
    let inside = area.shrink(INSET);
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
    let mut legend = inside.right_top();
    for series in &plot.series {
        let color = rgb(series.color);
        let points = series.points.iter().map(|&p| axes.place(p)).collect();
        clipped.line(points, egui::Stroke::new(1.5, color));
        if !series.name.is_empty() {
            let shown = painter.text(legend, Align2::RIGHT_TOP, &series.name, font.clone(), color);
            legend.y = shown.bottom();
        }
    }

    if let Some(pointer) = response.hover_pos().filter(|p| area.contains(*p)) {
        clipped.vline(
            pointer.x,
            area.y_range(),
            visuals.widgets.noninteractive.bg_stroke,
        );
        draw_nearest(&painter, plot, axes, pointer, &font);
    }
    response
}

/// Where a plot's values are on the screen: `area` spans `x` and `y`, each
/// from its lowest to its highest.
#[derive(Clone, Copy)]
struct Axes {
    area: Rect,
    x: (f64, f64),
    y: (f64, f64),
}

impl Axes {
    fn place(self, (x, y): (f64, f64)) -> Pos2 {
        let part = |v: f64, (lo, hi): (f64, f64)| ((v - lo) / (hi - lo)) as f32;
        let part = Vec2::new(part(x, self.x), -part(y, self.y));
        self.area.left_bottom() + part * self.area.size()
    }

    fn value(self, pos: Pos2) -> (f64, f64) {
        let part = (pos - self.area.left_bottom()) / self.area.size();
        let value = |part: f32, (lo, hi): (f64, f64)| lo + f64::from(part) * (hi - lo);
        (value(part.x, self.x), value(-part.y, self.y))
    }
}

/// Marks each series' point nearest to `pointer` along x, and says its values
/// at the bottom left.
fn draw_nearest(
    painter: &egui::Painter,
    plot: &Plot,
    axes: Axes,
    pointer: Pos2,
    font: &egui::FontId,
) {
    let clipped = painter.with_clip_rect(axes.area);
    let (x, _) = axes.value(pointer);
    let mut line = axes.area.shrink(INSET).left_bottom();
    for series in plot.series.iter().rev() {
        let nearest = series
            .points
            .iter()
            .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()));
        let Some(&point) = nearest else {
            continue;
        };
        let color = rgb(series.color);
        clipped.circle_filled(axes.place(point), 3.0, color);
        let (px, py) = point;
        let label = format!("{}: {}, {}", series.name, number(px), number(py));
        let shown = painter.text(line, Align2::LEFT_BOTTOM, label, font.clone(), color);
        line.y = shown.top();
    }
}

pub(super) fn rgb((r, g, b): Rgb) -> egui::Color32 {
    crate::widgets::to_color32(Vec3::new(r, g, b))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_on_a_plot_is_a_value_on_its_axes() {
        let axes = Axes {
            area: Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0)),
            x: (-3.0, 0.0),
            y: (0.0, 200.0),
        };
        assert_eq!(axes.place((-3.0, 0.0)), Pos2::new(10.0, 70.0));
        assert_eq!(axes.place((0.0, 200.0)), Pos2::new(110.0, 20.0));
        assert_eq!(axes.value(Pos2::new(60.0, 45.0)), (-1.5, 100.0));
        // Past its edges, too.
        assert_eq!(axes.value(Pos2::new(210.0, 120.0)), (3.0, -200.0));
    }
}
