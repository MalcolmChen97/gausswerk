//! The setters of a `widget` handle: what a view sets a widget up with
//! after adding it.

use gw_plugin_api::names::icon_named;

use super::{
    CheckboxLook, Decimals, Histogram, Item, Number, Rgb, Series, Slider, TextArea, TextInput,
    WidgetHandle, WidgetKind,
};
use crate::bindings::gausswerk::plugin::widgets::HostWidget;
use crate::engine::{self, HostResult, Resource};
use crate::host::State;

/// The colors a plot's series take when the plugin names none, in turn.
const SERIES_COLORS: [Rgb; 6] = [
    (0.35, 0.65, 1.0),
    (1.0, 0.6, 0.2),
    (0.45, 0.85, 0.45),
    (0.95, 0.4, 0.45),
    (0.75, 0.55, 1.0),
    (0.9, 0.85, 0.35),
];

/// `set` on the widget `handle` names, or why it doesn't fit its kind.
fn setting(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    set: impl FnOnce(&mut WidgetKind) -> Option<Result<(), String>>,
) -> HostResult {
    let Some(widget) = state.ui.widget(handle)? else {
        return Ok(Ok(()));
    };
    Ok(set(&mut widget.kind)
        .unwrap_or_else(|| Err(format!("`{setter}` doesn't fit widget {:?}", widget.id))))
}

/// `value` if it's finite and above 0, named `what` in why not.
fn positive(what: &str, value: f64) -> Result<f64, String> {
    match value.is_finite() && value > 0.0 {
        true => Ok(value),
        false => Err(format!("a {what} of {value} (above 0 expected)")),
    }
}

/// `set` on the item `handle` names, or why it isn't one.
fn setting_item(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    set: impl FnOnce(&mut Item),
) -> HostResult {
    setting(state, handle, setter, |kind| match kind {
        WidgetKind::Item(item) => {
            set(item);
            Some(Ok(()))
        }
        _ => None,
    })
}

/// `set` on the histogram `handle` names, or why it isn't one.
fn setting_histogram(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    set: impl FnOnce(&mut Histogram) -> Result<(), String>,
) -> HostResult {
    setting(state, handle, setter, |kind| match kind {
        WidgetKind::Histogram(histogram) => Some(set(histogram)),
        _ => None,
    })
}

/// Has the checkbox `handle` names drawn as `look`, or says why it isn't one.
fn setting_look(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    look: CheckboxLook,
) -> HostResult {
    setting(state, handle, setter, |kind| match kind {
        WidgetKind::Checkbox(checkbox) => {
            checkbox.look = look;
            Some(Ok(()))
        }
        _ => None,
    })
}

/// What a setter of `T` sets of a slider, and of a number.
type OfNumbers<T> = (fn(&mut Slider) -> &mut T, fn(&mut Number) -> &mut T);

/// Sets what `of` says of the slider, the number or the three of an `xyz` that
/// `handle` names to `value`, or says why not.
fn setting_numbers<T: Clone>(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    (of_slider, of_number): OfNumbers<T>,
    value: Result<T, String>,
) -> HostResult {
    setting(state, handle, setter, |kind| {
        let fields: Vec<&mut T> = match kind {
            WidgetKind::Slider(slider) => vec![of_slider(slider)],
            kind => kind.numbers().iter_mut().map(of_number).collect(),
        };
        // `then` runs its closure for true, and is `None` for false.
        (!fields.is_empty()).then(|| {
            let value = value?;
            for field in fields {
                *field = value.clone();
            }
            Ok(())
        })
    })
}

/// Has the numbers `handle` names shown with `decimals`, or says why not.
fn setting_decimals(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    decimals: Decimals,
) -> HostResult {
    let decimals = match decimals {
        Decimals::Fixed(n) | Decimals::AtMost(n) if n > 15 => {
            Err(format!("{n} decimals (at most 15)"))
        }
        Decimals::Significant(n) if !(1..=15).contains(&n) => {
            Err(format!("{n} digits (1 to 15 expected)"))
        }
        decimals => Ok(Some(decimals)),
    };
    let of: OfNumbers<_> = (|s| &mut s.decimals, |n| &mut n.decimals);
    setting_numbers(state, handle, setter, of, decimals)
}

/// The glyph of the icon `name`, or why there's none.
pub(super) fn glyph(name: &str) -> Result<&'static str, String> {
    icon_named(name).ok_or_else(|| format!("no icon {name:?}"))
}

impl HostWidget for State {
    fn set_hint(&mut self, widget: Resource<WidgetHandle>, hint: String) -> engine::Result<()> {
        if let Some(widget) = self.ui.widget(&widget)? {
            widget.hint = Some(hint);
        }
        Ok(())
    }

    fn set_enabled(&mut self, widget: Resource<WidgetHandle>, on: bool) -> engine::Result<()> {
        if let Some(widget) = self.ui.widget(&widget)? {
            widget.enabled = on;
        }
        Ok(())
    }

    fn set_reset(&mut self, widget: Resource<WidgetHandle>, to: String) -> HostResult {
        let Some(widget) = self.ui.widget(&widget)? else {
            return Ok(Ok(()));
        };
        if !widget.kind.has_value() {
            return Ok(Err(format!(
                "`set-reset` doesn't fit widget {:?}",
                widget.id
            )));
        }
        widget.reset = Some(to);
        Ok(Ok(()))
    }

    fn set_option_icons(
        &mut self,
        widget: Resource<WidgetHandle>,
        icons: Vec<String>,
    ) -> HostResult {
        setting(self, &widget, "set-option-icons", |kind| match kind {
            WidgetKind::Choice(c) if c.options.len() == icons.len() => {
                // Collecting `Result`s into a `Result` of a list stops at
                // the first that fails.
                let glyphs: Result<Vec<_>, String> = icons.iter().map(|icon| glyph(icon)).collect();
                Some(glyphs.map(|glyphs| c.icons = glyphs))
            }
            WidgetKind::Choice(c) => {
                let (n, options) = (icons.len(), c.options.len());
                Some(Err(format!("{n} icons for {options} options")))
            }
            _ => None,
        })
    }

    fn set_option_hints(
        &mut self,
        widget: Resource<WidgetHandle>,
        hints: Vec<String>,
    ) -> HostResult {
        setting(self, &widget, "set-option-hints", |kind| match kind {
            WidgetKind::Choice(c) if c.options.len() == hints.len() => {
                c.hints = hints;
                Some(Ok(()))
            }
            WidgetKind::Choice(c) => {
                let (n, options) = (hints.len(), c.options.len());
                Some(Err(format!("{n} hints for {options} options")))
            }
            _ => None,
        })
    }

    fn set_option_headings(
        &mut self,
        widget: Resource<WidgetHandle>,
        headings: Vec<(u32, String)>,
    ) -> HostResult {
        setting(self, &widget, "set-option-headings", |kind| match kind {
            WidgetKind::Choice(c) => {
                let options = c.options.len();
                let stray = headings.iter().find(|(k, _)| *k as usize >= options);
                Some(match stray {
                    Some((k, _)) => Err(format!("a heading above option {k} of {options}")),
                    None => {
                        c.headings = headings;
                        Ok(())
                    }
                })
            }
            _ => None,
        })
    }

    fn set_range(
        &mut self,
        widget: Resource<WidgetHandle>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> HostResult {
        setting(self, &widget, "set-range", |kind| {
            let numbers = kind.numbers();
            for number in &mut *numbers {
                (number.min, number.max) = (min, max);
            }
            (!numbers.is_empty()).then_some(Ok(()))
        })
    }

    fn set_speed(&mut self, widget: Resource<WidgetHandle>, speed: f64) -> HostResult {
        setting(self, &widget, "set-speed", |kind| {
            let numbers = kind.numbers();
            (!numbers.is_empty()).then(|| {
                let speed = positive("speed", speed)?;
                for number in numbers {
                    number.speed = speed;
                }
                Ok(())
            })
        })
    }

    fn set_step(&mut self, widget: Resource<WidgetHandle>, step: f64) -> HostResult {
        let of: OfNumbers<_> = (|s| &mut s.step, |n| &mut n.step);
        let step = positive("step", step).map(Some);
        setting_numbers(self, &widget, "set-step", of, step)
    }

    fn set_decimals(&mut self, widget: Resource<WidgetHandle>, decimals: u32) -> HostResult {
        setting_decimals(self, &widget, "set-decimals", Decimals::Fixed(decimals))
    }

    fn set_max_decimals(&mut self, widget: Resource<WidgetHandle>, decimals: u32) -> HostResult {
        let decimals = Decimals::AtMost(decimals);
        setting_decimals(self, &widget, "set-max-decimals", decimals)
    }

    fn set_digits(&mut self, widget: Resource<WidgetHandle>, digits: u32) -> HostResult {
        setting_decimals(self, &widget, "set-digits", Decimals::Significant(digits))
    }

    fn set_suffix(&mut self, widget: Resource<WidgetHandle>, suffix: String) -> HostResult {
        let of: OfNumbers<_> = (|s| &mut s.suffix, |n| &mut n.suffix);
        setting_numbers(self, &widget, "set-suffix", of, Ok(suffix))
    }

    fn set_headed(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting(self, &widget, "set-headed", |kind| match kind {
            WidgetKind::Xyz(xyz) => {
                xyz.headed = true;
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_logarithmic(&mut self, widget: Resource<WidgetHandle>, on: bool) -> HostResult {
        setting(self, &widget, "set-logarithmic", |kind| match kind {
            WidgetKind::Slider(s) => {
                s.logarithmic = on;
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_rows(&mut self, widget: Resource<WidgetHandle>, rows: u32) -> HostResult {
        setting(self, &widget, "set-rows", |kind| {
            if !(1..=100).contains(&rows) {
                return matches!(kind, WidgetKind::TextInput(_) | WidgetKind::TextArea(_))
                    .then(|| Err(format!("{rows} rows (1 to 100 expected)")));
            }
            let text = match kind {
                WidgetKind::TextInput(TextInput { text, .. })
                | WidgetKind::TextArea(TextArea { text, .. }) => std::mem::take(text),
                _ => return None,
            };
            *kind = match rows {
                1 => WidgetKind::TextInput(TextInput {
                    text,
                    ..TextInput::default()
                }),
                rows => WidgetKind::TextArea(TextArea { text, rows }),
            };
            Some(Ok(()))
        })
    }

    fn add_series(
        &mut self,
        widget: Resource<WidgetHandle>,
        name: String,
        points: Vec<(f64, f64)>,
        color: Option<Rgb>,
    ) -> HostResult {
        let picked = SERIES_COLORS[self.ui.series % SERIES_COLORS.len()];
        let result = setting(self, &widget, "add-series", |kind| match kind {
            WidgetKind::Plot(plot) => {
                plot.series.push(Series {
                    name,
                    color: color.unwrap_or(picked),
                    points,
                });
                Some(Ok(()))
            }
            _ => None,
        })?;
        if result.is_ok() && color.is_none() {
            self.ui.series += 1;
        }
        Ok(result)
    }

    fn set_hears_pointer(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting(self, &widget, "set-hears-pointer", |kind| {
            match kind {
                WidgetKind::Image(image) => image.hears_pointer = true,
                WidgetKind::Plot(plot) => plot.hears_pointer = true,
                _ => return None,
            }
            Some(Ok(()))
        })
    }

    fn set_full_width(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting(self, &widget, "set-full-width", |kind| {
            match kind {
                WidgetKind::Image(image) => image.full_width = true,
                WidgetKind::TextInput(input) => input.full_width = true,
                _ => return None,
            }
            Some(Ok(()))
        })
    }

    fn set_axes(&mut self, widget: Resource<WidgetHandle>, x: String, y: String) -> HostResult {
        setting(self, &widget, "set-axes", |kind| match kind {
            WidgetKind::Plot(plot) => {
                (plot.x_label, plot.y_label) = (x, y);
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_height(&mut self, widget: Resource<WidgetHandle>, height: f32) -> HostResult {
        setting(self, &widget, "set-height", |kind| {
            let field = match kind {
                WidgetKind::Plot(plot) => &mut plot.height,
                WidgetKind::Histogram(histogram) => &mut histogram.height,
                _ => return None,
            };
            Some(match height > 0.0 && height <= 1000.0 {
                true => {
                    *field = height;
                    Ok(())
                }
                false => Err(format!(
                    "a height of {height} (above 0, up to 1000 expected)"
                )),
            })
        })
    }

    fn set_icon(&mut self, widget: Resource<WidgetHandle>, icon: String) -> HostResult {
        setting(self, &widget, "set-icon", |kind| {
            let field = match kind {
                WidgetKind::Item(item) => &mut item.icon,
                WidgetKind::Button(icon) => icon,
                _ => return None,
            };
            Some(glyph(&icon).map(|glyph| *field = Some(glyph)))
        })
    }

    fn set_icons(&mut self, widget: Resource<WidgetHandle>, on: String, off: String) -> HostResult {
        setting(self, &widget, "set-icons", |kind| match kind {
            WidgetKind::Checkbox(checkbox) => Some(glyph(&on).and_then(|on| {
                checkbox.look = CheckboxLook::Icons(on, glyph(&off)?);
                Ok(())
            })),
            _ => None,
        })
    }

    fn set_pressed(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting_look(self, &widget, "set-pressed", CheckboxLook::Pressed)
    }

    fn set_label_first(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting_look(self, &widget, "set-label-first", CheckboxLook::Line)
    }

    fn set_detail(&mut self, widget: Resource<WidgetHandle>, detail: String) -> HostResult {
        setting_item(self, &widget, "set-detail", |item| item.detail = detail)
    }

    fn set_dim(&mut self, widget: Resource<WidgetHandle>, on: bool) -> HostResult {
        setting(self, &widget, "set-dim", |kind| {
            match kind {
                WidgetKind::Item(item) => item.dim = on,
                WidgetKind::Text | WidgetKind::Dim if on => *kind = WidgetKind::Dim,
                WidgetKind::Text | WidgetKind::Dim => *kind = WidgetKind::Text,
                _ => return None,
            }
            Some(Ok(()))
        })
    }

    fn set_placeholder(&mut self, widget: Resource<WidgetHandle>, text: String) -> HostResult {
        setting(self, &widget, "set-placeholder", |kind| {
            match kind {
                WidgetKind::TextInput(input) => input.placeholder = text,
                WidgetKind::Histogram(histogram) => histogram.empty = text,
                _ => return None,
            }
            Some(Ok(()))
        })
    }

    fn set_reveal(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting_item(self, &widget, "set-reveal", |item| item.reveal = true)
    }

    fn set_focused(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting(self, &widget, "set-focused", |kind| match kind {
            WidgetKind::TextInput(input) => {
                input.focused = true;
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_drag(&mut self, widget: Resource<WidgetHandle>, kind: String) -> HostResult {
        setting_item(self, &widget, "set-drag", |item| item.drag = Some(kind))
    }

    fn take_beside(&mut self, widget: Resource<WidgetHandle>, kind: String) -> HostResult {
        setting_item(self, &widget, "take-beside", |item| item.beside.push(kind))
    }

    fn take_onto(
        &mut self,
        widget: Resource<WidgetHandle>,
        kind: String,
        hint: String,
    ) -> HostResult {
        setting_item(self, &widget, "take-onto", |item| {
            item.onto.push((kind, hint));
        })
    }

    fn set_bar_hints(&mut self, widget: Resource<WidgetHandle>, hints: Vec<String>) -> HostResult {
        setting_histogram(self, &widget, "set-bar-hints", |histogram| {
            let (n, bars) = (hints.len(), histogram.bars.len());
            if n != bars {
                return Err(format!("{n} hints for {bars} bars"));
            }
            histogram.hints = hints;
            Ok(())
        })
    }

    fn set_range_color(&mut self, widget: Resource<WidgetHandle>, color: Rgb) -> HostResult {
        setting_histogram(self, &widget, "set-range-color", |histogram| {
            histogram.color = color;
            Ok(())
        })
    }

    fn set_wraps(&mut self, widget: Resource<WidgetHandle>) -> HostResult {
        setting_histogram(self, &widget, "set-wraps", |histogram| {
            histogram.wraps = true;
            Ok(())
        })
    }

    fn set_inverted(&mut self, widget: Resource<WidgetHandle>, on: bool) -> HostResult {
        setting_histogram(self, &widget, "set-inverted", |histogram| {
            histogram.inverted = on;
            Ok(())
        })
    }

    fn set_strip(&mut self, widget: Resource<WidgetHandle>, colors: Vec<Rgb>) -> HostResult {
        setting_histogram(self, &widget, "set-strip", |histogram| {
            histogram.strip = colors;
            Ok(())
        })
    }

    fn set_beyond(
        &mut self,
        widget: Resource<WidgetHandle>,
        left: String,
        right: String,
    ) -> HostResult {
        setting_histogram(self, &widget, "set-beyond", |histogram| {
            histogram.beyond = [left, right];
            Ok(())
        })
    }

    // Widget handles name a place in the view being built: nothing to free.
    fn drop(&mut self, _: Resource<WidgetHandle>) -> engine::Result<()> {
        Ok(())
    }
}
