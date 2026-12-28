//! Checking the widgets a plugin built before they're drawn.

use std::collections::HashSet;

use super::draw::group_len;
use super::{
    Decimals, Histogram, Image, MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_PLOT_POINTS, Number, Plot,
    Widget, WidgetKind,
};

/// The menus of a view, as its widgets are gone through.
#[derive(Default)]
struct Menus {
    /// The widgets that have one, by index.
    of: HashSet<usize>,
    /// How many groups are open in the one being read, itself included; 0
    /// outside any.
    depth: isize,
}

impl Menus {
    /// Takes in `widgets[i]`: whether a menu can start there, or it can be in
    /// the menu being read.
    fn read(&mut self, widgets: &[Widget], i: usize) -> Result<(), String> {
        let kind = &widgets[i].kind;
        if self.depth > 0 {
            self.depth += kind.opens();
            return match kind {
                WidgetKind::Button(_)
                | WidgetKind::Item(_)
                | WidgetKind::Checkbox(_)
                | WidgetKind::Heading
                | WidgetKind::Text
                | WidgetKind::Note
                | WidgetKind::Dim
                | WidgetKind::Warning
                | WidgetKind::Separator
                | WidgetKind::Collapsing(_)
                | WidgetKind::End => Ok(()),
                _ => Err(format!(
                    "widget {:?} can't be in a menu: buttons, items, checkboxes, texts, separators \
                     and collapsing groups can",
                    widgets[i].id
                )),
            };
        }
        let WidgetKind::Menu(of) = *kind else {
            return Ok(());
        };
        self.depth = 1;
        let owner = widgets[..i].get(of).map(|w| &w.kind);
        if !matches!(owner, Some(WidgetKind::Item(_) | WidgetKind::Button(_))) {
            return Err("a menu of something else than an item or a button".into());
        }
        match self.of.insert(of) {
            true => Ok(()),
            false => Err(format!("two menus of widget {:?}", widgets[of].id)),
        }
    }
}

/// Whether `image`, of the widget `id`, has the pixels it says, and a size it can
/// be shown at.
fn check_image(id: &str, image: &Image) -> Result<(), String> {
    let (w, h) = (image.width, image.height);
    let sides = 1..=MAX_IMAGE_SIDE;
    if !sides.contains(&w) || !sides.contains(&h) {
        return Err(format!(
            "image {id}: {w}×{h} pixels (1 to {MAX_IMAGE_SIDE} a side)"
        ));
    }
    if image.pixels.len() != w as usize * h as usize * 4 {
        return Err(format!("image {id}: not as many pixels as it says"));
    }
    let side = |s: f32| s > 0.0 && s <= 2048.0;
    if !(side(image.size.0) && side(image.size.1)) {
        return Err(format!("image {id}: shown at a bad size"));
    }
    Ok(())
}

/// Whether `histogram`, of the widget `id`, has bars and a range to draw.
fn check_histogram(id: &str, histogram: &Histogram) -> Result<(), String> {
    let bars = histogram.bars.iter().flat_map(|&(all, part)| [all, part]);
    let height = histogram.height > 0.0 && histogram.height <= 1000.0;
    if !height || histogram.range.iter().any(|end| end.is_nan()) {
        return Err(format!("histogram {id}: bad height or range"));
    }
    if !bars.into_iter().all(|v| (0.0..=1.0).contains(&v)) {
        return Err(format!("histogram {id}: a bar not from 0 to 1"));
    }
    let mut colors = histogram.strip.iter().chain([&histogram.color]);
    if !colors.all(|&(r, g, b)| [r, g, b].iter().all(|v| v.is_finite())) {
        return Err(format!("histogram {id}: a color that isn't one"));
    }
    Ok(())
}

/// Whether `plot`, of the widget `id`, has a height and numbers to draw.
fn check_plot(id: &str, plot: &Plot) -> Result<(), String> {
    if !(plot.height > 0.0 && plot.height <= 1000.0) {
        return Err(format!("plot {id}: bad height"));
    }
    let finite = plot.series.iter().all(|series| {
        let (r, g, b) = series.color;
        let points = || series.points.iter().flat_map(|&(x, y)| [x, y]);
        [r, g, b].iter().all(|v| v.is_finite()) && points().all(f64::is_finite)
    });
    match finite {
        true => Ok(()),
        false => Err(format!("plot {id}: a number that isn't one")),
    }
}

/// Whether `number`, of the widget `id`, is within limits that make sense.
fn check_number(id: &str, number: &Number) -> Result<(), String> {
    // A missing limit is no limit: infinity, which is fine.
    let min = number.min.unwrap_or(f64::NEG_INFINITY);
    let max = number.max.unwrap_or(f64::INFINITY);
    let limits = [number.min, number.max];
    let limits = limits.iter().flatten().all(|v| v.is_finite());
    if !number.value.is_finite() || !limits || min > max {
        return Err(format!("number {id}: bad range"));
    }
    if !(number.speed.is_finite() && number.speed > 0.0) {
        return Err(format!("number {id}: speed not above 0"));
    }
    Ok(())
}

/// Whether the steps and decimals of what `name` names are ones it can have.
fn check_steps(name: &str, step: Option<f64>, decimals: Option<Decimals>) -> Result<(), String> {
    if step.is_some_and(|s| !(s.is_finite() && s > 0.0)) {
        return Err(format!("{name}: step not above 0"));
    }
    let digits = match decimals {
        Some(Decimals::Fixed(n) | Decimals::AtMost(n) | Decimals::Significant(n)) => n,
        Some(Decimals::Grouped) | None => 0,
    };
    if digits > 15 {
        return Err(format!("{name}: more than 15 decimals"));
    }
    Ok(())
}

/// Whether `widgets` can be drawn: groups closed, numbers
/// finite and in range, ids of widgets with state unique, images not too
/// large in all, plots not too long, menus of what can have one.
pub fn check(widgets: &[Widget]) -> Result<(), String> {
    let finite = |values: &[f64]| values.iter().all(|v| v.is_finite());
    let mut depth = 0usize;
    let mut ids = HashSet::new();
    let (mut image_bytes, mut points, mut bars) = (0usize, 0usize, 0usize);
    let mut pictures = HashSet::new();
    let mut menus = Menus::default();
    for (i, widget) in widgets.iter().enumerate() {
        menus.read(widgets, i)?;
        let id = &widget.id;
        let keeps_state = match &widget.kind {
            WidgetKind::Heading
            | WidgetKind::Reading
            | WidgetKind::Text
            | WidgetKind::Note
            | WidgetKind::Dim
            | WidgetKind::Warning
            | WidgetKind::Separator => false,
            WidgetKind::Footer => {
                if depth > 0 || i + group_len(&widgets[i..]) < widgets.len() {
                    return Err("a footer in a group, or not last".into());
                }
                depth += 1;
                false
            }
            WidgetKind::Row
            | WidgetKind::WrappedRow
            | WidgetKind::LabeledRow
            | WidgetKind::AtEnd
            | WidgetKind::Group
            | WidgetKind::Indented
            | WidgetKind::Menu(_) => {
                depth += 1;
                false
            }
            WidgetKind::Collapsing(_) | WidgetKind::MoreOptions => {
                depth += 1;
                true
            }
            WidgetKind::Branch(_) => {
                depth += 1;
                if matches!(widgets.get(i + 1).map(|w| &w.kind), Some(WidgetKind::End)) {
                    return Err(format!("branch {id} without a line"));
                }
                true
            }
            WidgetKind::End => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("an `end` without a `begin-` before it")?;
                false
            }
            WidgetKind::Slider(s) => {
                if !finite(&[s.value, s.min, s.max]) || s.min > s.max {
                    return Err(format!("slider {id}: bad range"));
                }
                check_steps(&format!("slider {id}"), s.step, s.decimals)?;
                true
            }
            WidgetKind::Choice(c) => {
                if c.selected as usize >= c.options.len() {
                    return Err(format!("choice {id}: no option {}", c.selected));
                }
                true
            }
            WidgetKind::Color(rgb) | WidgetKind::Swatch(rgb) => {
                if !finite(&[rgb.0, rgb.1, rgb.2].map(f64::from)) {
                    return Err(format!("color {id}: not a number"));
                }
                matches!(widget.kind, WidgetKind::Color(_))
            }
            WidgetKind::Number(n) => {
                check_number(id, n)?;
                check_steps(&format!("number {id}"), n.step, n.decimals)?;
                true
            }
            WidgetKind::Xyz(xyz) => {
                for field in &xyz.fields {
                    check_number(id, field)?;
                    check_steps(&format!("xyz {id}"), field.step, field.decimals)?;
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
                check_image(id, image)?;
                // A picture shown twice is uploaded once.
                if pictures.insert(image.picture) {
                    image_bytes += image.pixels.len();
                }
                if image_bytes > MAX_IMAGE_BYTES {
                    return Err(format!("more than {} MB of images", MAX_IMAGE_BYTES >> 20));
                }
                // Its texture is kept by id.
                true
            }
            WidgetKind::Plot(plot) => {
                check_plot(id, plot)?;
                points += plot.series.iter().map(|s| s.points.len()).sum::<usize>();
                if points > MAX_PLOT_POINTS {
                    return Err(format!("more than {MAX_PLOT_POINTS} points in plots"));
                }
                // Its events go by its id, and a drag on it.
                plot.hears_pointer
            }
            WidgetKind::Histogram(histogram) => {
                check_histogram(id, histogram)?;
                bars += histogram.bars.len() + histogram.strip.len();
                if bars > MAX_PLOT_POINTS {
                    return Err(format!("more than {MAX_PLOT_POINTS} bars in histograms"));
                }
                true
            }
            WidgetKind::Progress(p) => {
                if !p.is_finite() {
                    return Err(format!("progress {id}: not a number"));
                }
                false
            }
            WidgetKind::Title
            | WidgetKind::Button(_)
            | WidgetKind::Link
            | WidgetKind::Item(_)
            | WidgetKind::Checkbox(_)
            | WidgetKind::XyzButtons(_)
            | WidgetKind::TextInput(_) => true,
        };
        if keeps_state && !ids.insert(id.as_str()) {
            return Err(format!("two widgets named {id}"));
        }
    }
    if depth > 0 {
        return Err("a row, collapsing group, branch or menu without an `end`".into());
    }
    Ok(())
}
