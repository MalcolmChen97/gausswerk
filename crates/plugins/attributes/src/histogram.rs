//! A rule's histogram: kept up to date with what it shows, drawn with the
//! rule's range over it, and the range dragged on it.

use gw_core::attributes::{
    Attribute, BINS, Histogram, HistogramRequest, Histograms, OPEN, References, Rule,
};
use gw_core::mesh::Id;
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, Stroke};
use gw_plugin_api::{EditorContext, gw_core};
use gw_plugin_kit::overlay::HANDLE_REACH;
use gw_plugin_kit::widgets::format_count;

use super::{HISTOGRAM_HEIGHT, axis_color};

/// Which part of a range a drag on the histogram moves.
#[derive(Clone, Copy)]
pub(super) enum Grab {
    Min,
    Max,
    /// A new range, from where the drag started (axis units).
    New(f32),
}

/// Keeps the histograms up to date: asks for them when what they show
/// changed, and narrows each domain to where its values are.
#[derive(Default)]
pub(super) struct HistogramView {
    /// Per attribute: the domain shown (`None` = the values' range), and
    /// how often it was narrowed since it was last reset.
    domains: [Option<[f32; 2]>; Attribute::COUNT],
    narrowed: [u8; Attribute::COUNT],
    /// What the current tag asks for.
    asked: Option<Asked>,
    tag: u64,
    shown: Option<Histograms>,
}

#[derive(Clone, PartialEq)]
struct Asked {
    doc: Id,
    revision: u64,
    /// The histograms are of the active layer's splats, where the
    /// selection lies.
    layer: usize,
    references: References,
    domains: [Option<[f32; 2]>; Attribute::COUNT],
}

impl HistogramView {
    pub(super) fn get(&self, attribute: Attribute) -> Option<&Histogram> {
        self.shown.as_ref()?.get(attribute)
    }

    /// Asks for histograms if the shown ones are stale, and takes new ones.
    pub(super) fn update(&mut self, ctx: &mut EditorContext<'_>, references: References) {
        let doc = ctx.document();
        if self.asked.as_ref().is_some_and(|a| a.doc != doc.id()) {
            // Another scene: start over.
            *self = Self::default();
        }
        let want = Asked {
            doc: doc.id(),
            revision: doc.revision(),
            layer: doc.active_layer(),
            references,
            domains: self.domains,
        };
        if self.asked.as_ref() != Some(&want) {
            self.tag += 1;
            self.asked = Some(want.clone());
        }
        if let Some(h) = ctx.histograms().filter(|h| h.tag == self.tag)
            && self.shown.as_ref().is_none_or(|s| s.tag != self.tag)
        {
            self.shown = Some(h.clone());
            self.adjust_domains();
        }
        if self.shown.as_ref().is_none_or(|s| s.tag != self.tag) {
            ctx.request_histograms(HistogramRequest {
                references,
                domains: want.domains,
                tag: self.tag,
            });
        }
    }

    /// Narrows domains to where the values are (outliers make the bulk of
    /// a plain min..max histogram a single bar), and widens them again when
    /// the values moved out (e.g. after deleting).
    fn adjust_domains(&mut self) {
        let Some(shown) = &self.shown else {
            return;
        };
        for attribute in Attribute::ALL {
            if attribute.fixed_domain().is_some() {
                continue;
            }
            let a = attribute.index();
            let Some(h) = shown.get(attribute) else {
                continue;
            };
            let total = h.total();
            let outside = u64::from(h.outside[0] + h.outside[1]);
            if self.domains[a].is_some() && outside * 20 > total {
                self.domains[a] = None;
                self.narrowed[a] = 0;
            } else if self.narrowed[a] < 3
                && let Some(bulk) = h.bulk_domain()
            {
                self.domains[a] = Some(bulk);
                self.narrowed[a] += 1;
            }
        }
    }
}

/// Draws a rule's histogram with its range, and lets the range be dragged:
/// from empty space a new range, near an end that end. Dragging past an
/// edge leaves that end open. Double-click resets the range. The range and
/// the selected splats are in `selection_color`. Returns the drag in
/// progress and whether the range is being dragged.
pub(super) fn histogram_ui(
    ui: &mut egui::Ui,
    rule: &mut Rule,
    histogram: Option<&Histogram>,
    grab: Option<Grab>,
    selection_color: Color32,
) -> (Option<Grab>, bool) {
    let attribute = rule.attribute;
    let strip = if axis_color(attribute, 0.0).is_some() {
        6.0
    } else {
        0.0
    };
    let width = ui.available_width().max(60.0);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, HISTOGRAM_HEIGHT + strip),
        egui::Sense::click_and_drag(),
    );
    let label = format!("{} histogram", attribute.label());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &label));
    let bars = Rect::from_min_size(rect.min, egui::vec2(width, HISTOGRAM_HEIGHT));
    let domain = histogram
        .map(|h| h.domain)
        .or(attribute.fixed_domain())
        .unwrap_or([0.0, 1.0]);
    let axis = HistogramAxis {
        attribute,
        domain,
        bars,
    };

    // Interaction first, so this frame's drawing shows its result.
    let press = ui.input(|i| i.pointer.press_origin());
    let (grab, dragging) = drag_range(&response, press, rule, axis, grab);
    if response.double_clicked() {
        *rule = Rule {
            invert: rule.invert,
            ..Rule::open(attribute)
        };
    }

    let painter = ui.painter_at(rect);
    paint_histogram(
        &painter,
        ui.visuals(),
        rule,
        histogram,
        axis,
        selection_color,
    );
    if strip > 0.0 {
        let strip = Rect::from_x_y_ranges(bars.x_range(), bars.bottom()..=rect.bottom());
        paint_axis_colors(&painter, attribute, domain, strip);
    }
    let _ = response.on_hover_ui_at_pointer(|ui| hover_ui(ui, axis, histogram));
    (grab, dragging)
}

/// Where values lie across a histogram: its `domain` (in the attribute's
/// axis units) spread over `bars`.
#[derive(Clone, Copy)]
struct HistogramAxis {
    attribute: Attribute,
    domain: [f32; 2],
    bars: Rect,
}

impl HistogramAxis {
    /// Where `value` lies, from 0 at the left to 1 at the right (open ends
    /// at the edges).
    fn t_of(self, value: f32) -> f32 {
        let domain = self.domain;
        if value >= OPEN {
            return 1.0;
        }
        if value <= -OPEN {
            return 0.0;
        }
        ((self.attribute.to_axis(value) - domain[0]) / (domain[1] - domain[0])).clamp(0.0, 1.0)
    }

    fn x_of(self, t: f32) -> f32 {
        self.bars.left() + t * self.bars.width()
    }

    /// The value under `x`; past an edge, that end's limit.
    fn value_at(self, x: f32) -> f32 {
        let domain = self.domain;
        let t = (x - self.bars.left()) / self.bars.width();
        let [lo, hi] = self.attribute.limits();
        if t <= 0.0 {
            lo
        } else if t >= 1.0 {
            hi
        } else {
            self.attribute
                .from_axis(domain[0] + t * (domain[1] - domain[0]))
        }
    }
}

/// Moves `rule`'s range as `response` is dragged (`press` where the button
/// went down): from empty space a new range, near an end that end. Returns
/// the drag in progress and whether the range is being dragged.
fn drag_range(
    response: &egui::Response,
    press: Option<Pos2>,
    rule: &mut Rule,
    axis: HistogramAxis,
    mut grab: Option<Grab>,
) -> (Option<Grab>, bool) {
    let attribute = rule.attribute;
    let mut dragging = false;
    // From where the button went down: a drag only starts once the pointer
    // has moved a little.
    if response.drag_started()
        && let Some(pos) = press.or(response.interact_pointer_pos())
    {
        let (x_min, x_max) = (
            axis.x_of(axis.t_of(rule.min)),
            axis.x_of(axis.t_of(rule.max)),
        );
        let (d_min, d_max) = ((pos.x - x_min).abs(), (pos.x - x_max).abs());
        grab = Some(if !rule.passes_all() && d_min.min(d_max) <= HANDLE_REACH {
            if d_min <= d_max { Grab::Min } else { Grab::Max }
        } else {
            Grab::New(pos.x)
        });
    }
    if let Some(g) = grab
        && let Some(pos) = response.interact_pointer_pos()
        && (response.dragged() || response.drag_stopped())
    {
        let v = axis.value_at(pos.x);
        match g {
            Grab::New(anchor) => {
                let (a, b) = (anchor.min(pos.x), anchor.max(pos.x));
                rule.min = axis.value_at(a);
                rule.max = axis.value_at(b);
            }
            Grab::Min => {
                rule.min = v;
                // Only hue ranges may wrap around: elsewhere the ends swap.
                if !attribute.wraps() && rule.min > rule.max {
                    std::mem::swap(&mut rule.min, &mut rule.max);
                    grab = Some(Grab::Max);
                }
            }
            Grab::Max => {
                rule.max = v;
                if !attribute.wraps() && rule.min > rule.max {
                    std::mem::swap(&mut rule.min, &mut rule.max);
                    grab = Some(Grab::Min);
                }
            }
        }
        dragging = response.dragged() && !response.drag_stopped();
    }
    if !response.dragged() {
        grab = None;
    }
    (grab, dragging)
}

/// The histogram's bars under `rule`'s range, shaded where splats pass, and
/// the range's ends; "Counting…" until there is a `histogram`.
fn paint_histogram(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    rule: &Rule,
    histogram: Option<&Histogram>,
    axis: HistogramAxis,
    selection_color: Color32,
) {
    let bars = axis.bars;
    painter.rect_filled(bars, 2.0, visuals.extreme_bg_color);

    // The range: shaded where splats pass.
    let (t0, t1) = (axis.t_of(rule.min), axis.t_of(rule.max));
    let mut spans = if rule.wrapped() {
        vec![(t0, 1.0), (0.0, t1)]
    } else {
        vec![(t0, t1)]
    };
    if rule.invert {
        spans = complement(&spans);
    }
    let shade = selection_color.gamma_multiply(0.12);
    for &(a, b) in &spans {
        let span = Rect::from_x_y_ranges(axis.x_of(a)..=axis.x_of(b), bars.y_range());
        painter.rect_filled(span, 0.0, shade);
    }

    match histogram {
        Some(h) => paint_bars(painter, visuals, rule, h, bars, selection_color),
        None => {
            painter.text(
                bars.center(),
                egui::Align2::CENTER_CENTER,
                "Counting…",
                egui::FontId::proportional(11.0),
                visuals.weak_text_color(),
            );
        }
    }

    // The range's ends.
    if !rule.passes_all() {
        let stroke = Stroke::new(1.5, selection_color);
        for (value, t) in [(rule.min, t0), (rule.max, t1)] {
            if value.abs() < OPEN {
                let x = axis.x_of(t);
                painter.line_segment(
                    [Pos2::new(x, bars.top()), Pos2::new(x, bars.bottom())],
                    stroke,
                );
            }
        }
    }
}

/// `h`'s bins as bars over `bars`, dimmed where `rule` fails, the selected
/// splats' share of each on its bottom, and the counts beyond the domain.
fn paint_bars(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    rule: &Rule,
    h: &Histogram,
    bars: Rect,
    selection_color: Color32,
) {
    let attribute = rule.attribute;
    let peak = h.all.iter().copied().max().unwrap_or(0).max(1) as f32;
    // Log heights: one tall bin would flatten the rest.
    let height = |c: u32| (1.0 + c as f32).ln() / (1.0 + peak).ln() * (bars.height() - 2.0);
    let bin_width = bars.width() / BINS as f32;
    let passing = visuals.text_color().gamma_multiply(0.75);
    let failing = visuals.weak_text_color().gamma_multiply(0.5);
    for (b, (&all, &selected)) in h.all.iter().zip(&h.selected).enumerate() {
        if all == 0 {
            continue;
        }
        let x0 = bars.left() + b as f32 * bin_width;
        let center = attribute
            .from_axis(h.domain[0] + (b as f32 + 0.5) / BINS as f32 * (h.domain[1] - h.domain[0]));
        let color = if rule.matches(center) {
            passing
        } else {
            failing
        };
        let bar = Rect::from_min_max(
            Pos2::new(x0, bars.bottom() - height(all)),
            Pos2::new(x0 + bin_width.max(1.0), bars.bottom()),
        );
        painter.rect_filled(bar, 0.0, color);
        if selected > 0 {
            // The selected splats' share of the bar, on its bottom.
            let share = height(all) * selected as f32 / all as f32;
            let part = Rect::from_min_max(
                Pos2::new(x0, bars.bottom() - share),
                Pos2::new(x0 + bin_width.max(1.0), bars.bottom()),
            );
            painter.rect_filled(part, 0.0, selection_color.gamma_multiply(0.8));
        }
    }
    // Splats beyond the domain, at its ends.
    let font = egui::FontId::proportional(10.0);
    let weak = visuals.weak_text_color();
    if h.outside[0] > 0 {
        painter.text(
            bars.left_top() + egui::vec2(2.0, 1.0),
            egui::Align2::LEFT_TOP,
            format!("‹ {}", format_count(h.outside[0] as usize)),
            font.clone(),
            weak,
        );
    }
    if h.outside[1] > 0 {
        painter.text(
            bars.right_top() + egui::vec2(-2.0, 1.0),
            egui::Align2::RIGHT_TOP,
            format!("{} ›", format_count(h.outside[1] as usize)),
            font,
            weak,
        );
    }
}

/// The colors along a color attribute's axis, in `strip`.
fn paint_axis_colors(
    painter: &egui::Painter,
    attribute: Attribute,
    domain: [f32; 2],
    strip_rect: Rect,
) {
    let steps = 48;
    for k in 0..steps {
        let (a, b) = (k as f32 / steps as f32, (k + 1) as f32 / steps as f32);
        // The axis is linear for color attributes, so t is the value.
        let value = domain[0] + (a + b) * 0.5 * (domain[1] - domain[0]);
        let full = attribute.fixed_domain().map_or(1.0, |[_, hi]| hi);
        if let Some(color) = axis_color(attribute, value / full) {
            let cell = Rect::from_x_y_ranges(
                strip_rect.left() + a * strip_rect.width()
                    ..=strip_rect.left() + b * strip_rect.width(),
                strip_rect.y_range(),
            );
            painter.rect_filled(cell, 0.0, color);
        }
    }
}

/// The value under the pointer, and how many splats its bin holds.
fn hover_ui(ui: &mut egui::Ui, axis: HistogramAxis, histogram: Option<&Histogram>) {
    let HistogramAxis {
        attribute,
        domain,
        bars,
    } = axis;
    if let Some(pos) = ui.ctx().pointer_latest_pos() {
        let t = ((pos.x - bars.left()) / bars.width()).clamp(0.0, 1.0);
        let at = domain[0] + t * (domain[1] - domain[0]);
        let mut text = attribute.format(attribute.from_axis(at));
        if let Some(h) = histogram
            && let Some(b) = h.bin_of(at)
        {
            text += &format!(
                "\n{} splats ({} selected)",
                format_count(h.all[b] as usize),
                format_count(h.selected[b] as usize)
            );
        }
        ui.label(text);
        ui.label(
            egui::RichText::new(
                "Drag to pick a range · past an edge: no limit · double-click: reset",
            )
            .weak(),
        );
    }
}

/// The parts of 0..1 not covered by `spans` (which don't overlap).
fn complement(spans: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut sorted = spans.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut at = 0.0;
    for (a, b) in sorted {
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < 1.0 {
        out.push((at, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complement_of_spans() {
        assert_eq!(complement(&[(0.2, 0.5)]), [(0.0, 0.2), (0.5, 1.0)]);
        assert_eq!(complement(&[(0.8, 1.0), (0.0, 0.1)]), [(0.1, 0.8)]);
        assert!(complement(&[(0.0, 1.0)]).is_empty());
    }
}
