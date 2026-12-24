//! Checking the widgets a plugin built before they're drawn.

use std::collections::HashSet;

use super::{MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_PLOT_POINTS, MAX_WIDGETS, Widget, WidgetKind};

/// Whether `widgets` can be drawn: groups closed, not too many, numbers
/// finite and in range, ids of widgets with state unique, images not too
/// large in all, plots not too long.
pub fn check(widgets: &[Widget]) -> Result<(), String> {
    if widgets.len() > MAX_WIDGETS {
        return Err(format!("more than {MAX_WIDGETS} widgets"));
    }
    let finite = |values: &[f64]| values.iter().all(|v| v.is_finite());
    let mut depth = 0usize;
    let mut ids = HashSet::new();
    let (mut image_bytes, mut points) = (0usize, 0usize);
    let mut pictures = HashSet::new();
    let steps = |id: &str, step: Option<f64>, decimals: Option<u32>| {
        if step.is_some_and(|s| !(s.is_finite() && s > 0.0)) {
            return Err(format!("{id}: step not above 0"));
        }
        if decimals.is_some_and(|d| d > 15) {
            return Err(format!("{id}: more than 15 decimals"));
        }
        Ok(())
    };
    for widget in widgets {
        let id = &widget.id;
        let keeps_state = match &widget.kind {
            WidgetKind::Heading | WidgetKind::Text | WidgetKind::Note | WidgetKind::Separator => {
                false
            }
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
                steps(&format!("slider {id}"), s.step, s.decimals)?;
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
                steps(&format!("number {id}"), n.step, n.decimals)?;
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
                if image.pixels.len() != w as usize * h as usize * 4 {
                    return Err(format!("image {id}: not as many pixels as it says"));
                }
                let (sw, sh) = image.size;
                let side = |s: f32| s > 0.0 && s <= 2048.0;
                if !(side(sw) && side(sh)) {
                    return Err(format!("image {id}: shown at a bad size"));
                }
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
                // Its events go by its id, and a drag on it.
                plot.hears_pointer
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
