//! Writing a panel as data, in the way of egui: each call of a [`Form`] adds a
//! widget, and answers with what the user did to it.

use std::ops::RangeInclusive;

use gw_core::SelectionMode;
use gw_plugin_api::egui::emath::Numeric;
use gw_plugin_api::egui::{self};

use super::{
    Checkbox, CheckboxLook, Choice, Decimals, Event, Histogram, Images, Number, Slider, Value,
    Widget, WidgetKind, attach, check, draw,
};
use crate::widgets::{format_count, mode_look, on_off};

/// Shows the panel `contents` writes. In a frame in which the user did
/// something, `contents` runs a second time, with what they did, after the
/// widgets are drawn: a click is answered in its own frame. What that run
/// writes isn't shown, but in the next frame, which is asked for. So what
/// `contents` does whether or not it's answered, it may do twice in a frame.
pub fn show(ui: &mut egui::Ui, mut contents: impl FnMut(&mut Form)) {
    let mut form = Form::default();
    contents(&mut form);
    if let Err(why) = check(&form.widgets) {
        ui.colored_label(ui.visuals().error_fg_color, why);
        return;
    }
    let mut widgets = attach(form.widgets);
    let mut events = Vec::new();
    // Widgets take the width they're given, which a scroll area otherwise
    // widens to its widest content.
    let width = ui.available_width();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.set_max_width(width);
        draw(ui, &mut widgets, &Images::default(), &mut events);
    });
    if !events.is_empty() {
        contents(&mut Form {
            events,
            ..Form::default()
        });
        ui.ctx().request_repaint();
    }
}

/// The widgets of a panel, as its code writes them.
///
/// A widget is known by its label (one without, by its kind) within the
/// [scopes](Self::scope) around it: two with the same in one scope are a
/// mistake, which the panel shows.
///
/// ```ignore
/// form::show(ui, |form| {
///     form.slider("Keep", (&mut self.keep, 50.0), 0.0..=100.0).unit(" %");
///     if form.button("Apply").hint("Removes the others.").clicked() {
///         self.apply();
///     }
/// });
/// ```
#[derive(Default)]
pub struct Form {
    widgets: Vec<Widget>,
    /// What the user did, until the widgets it was done to are written.
    events: Vec<Event>,
    /// What the ids in the scope begin with.
    scope: String,
}

/// A value a widget changes; made from `&mut value`, or from
/// `(&mut value, default)` for one with a ↺ while it isn't at its default.
pub struct Field<'v, T> {
    value: &'v mut T,
    default: Option<T>,
}

impl<'v, T> From<&'v mut T> for Field<'v, T> {
    fn from(value: &'v mut T) -> Self {
        Self {
            value,
            default: None,
        }
    }
}

impl<'v, T> From<(&'v mut T, T)> for Field<'v, T> {
    fn from((value, default): (&'v mut T, T)) -> Self {
        Self {
            value,
            default: Some(default),
        }
    }
}

/// The widget written last: what more there is to say of it, and what the user
/// did to it.
pub struct Entry<'f> {
    widget: &'f mut Widget,
    clicked: bool,
    changed: bool,
    dragging: bool,
}

impl Form {
    fn id(&self, label: &str, kind: &str) -> String {
        let name = if label.is_empty() { kind } else { label };
        format!("{}{name}", self.scope)
    }

    fn add(&mut self, id: String, label: &str, kind: WidgetKind) -> Entry<'_> {
        let (mine, others) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|event: &Event| !id.is_empty() && event.id == id);
        self.events = others;
        let mine: Vec<Event> = mine;
        self.widgets.push(Widget {
            id,
            label: label.to_owned(),
            hint: None,
            enabled: true,
            reset: None,
            menu: Vec::new(),
            kind,
        });
        Entry {
            clicked: mine.iter().any(|event| event.value == Value::Clicked),
            dragging: mine.last().is_some_and(|event| !event.done),
            changed: false,
            widget: self.widgets.last_mut().expect("just added"),
        }
    }

    /// Adds a widget with a value, which takes what the user made it: `read`
    /// reads that from an event, and `text` writes the default in the ↺'s
    /// tooltip.
    fn valued<T: Clone + PartialEq>(
        &mut self,
        (label, name): (&str, &str),
        field: Field<'_, T>,
        read: impl Fn(&Value) -> Option<T>,
        text: impl Fn(&T) -> String,
        kind: impl FnOnce(&T) -> WidgetKind,
    ) -> Entry<'_> {
        let Field { value, default } = field;
        let id = self.id(label, name);
        let before = value.clone();
        for event in self.events.iter().filter(|event| event.id == id) {
            let new = match &event.value {
                Value::Reset => default.clone(),
                other => read(other),
            };
            if let Some(new) = new {
                *value = new;
            }
        }
        let reset = default.filter(|default| default != value);
        let kind = kind(value);
        let changed = *value != before;
        let entry = self.add(id, label, kind);
        entry.widget.reset = reset.as_ref().map(text);
        Entry { changed, ..entry }
    }

    /// Writes `contents` with ids of their own, by `name`: a line of a list, by
    /// its place.
    pub fn scope(&mut self, name: impl std::fmt::Display, contents: impl FnOnce(&mut Self)) {
        let outer = self.scope.clone();
        self.scope = format!("{outer}{name}/");
        contents(self);
        self.scope = outer;
    }

    pub fn text(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Text)
    }

    /// A dim text: a reading, or what there is to do here.
    pub fn dim(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Dim)
    }

    pub fn separator(&mut self) {
        self.add(String::new(), "", WidgetKind::Separator);
    }

    pub fn button(&mut self, label: impl AsRef<str>) -> Entry<'_> {
        let label = label.as_ref();
        self.add(self.id(label, "button"), label, WidgetKind::Button(None))
    }

    /// The button that is the icon `icon` (a glyph) alone; `hint` names it, and
    /// is its tooltip.
    pub fn icon_button(&mut self, icon: &'static str, hint: &str) -> Entry<'_> {
        let id = self.id(hint, "button");
        self.add(id, "", WidgetKind::Button(Some(icon))).hint(hint)
    }

    /// A button that opens the menu `contents` writes: buttons, checkboxes and
    /// texts.
    pub fn menu_button(&mut self, label: impl AsRef<str>, contents: impl FnOnce(&mut Self)) {
        self.button(label);
        let menu = WidgetKind::Menu(self.widgets.len() - 1);
        self.group("", menu, contents);
    }

    pub fn checkbox<'v>(&mut self, label: &str, on: impl Into<Field<'v, bool>>) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Toggled(on) => Some(*on),
            _ => None,
        };
        let text = |on: &bool| on_off(*on).to_owned();
        self.valued((label, "checkbox"), on.into(), read, text, |on| {
            WidgetKind::Checkbox(Checkbox {
                on: *on,
                look: CheckboxLook::Box,
            })
        })
    }

    /// A number on a track over `range`.
    pub fn slider<'v, N: Numeric>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, N>>,
        range: RangeInclusive<N>,
    ) -> Entry<'_> {
        self.valued(
            (label, "slider"),
            value.into(),
            read_number,
            number_text,
            |value| {
                WidgetKind::Slider(Slider {
                    value: value.to_f64(),
                    min: range.start().to_f64(),
                    max: range.end().to_f64(),
                    logarithmic: false,
                    step: None,
                    decimals: N::INTEGRAL.then_some(Decimals::Fixed(0)),
                    suffix: String::new(),
                })
            },
        )
    }

    /// A number dragged sideways or typed in.
    pub fn number<'v, N: Numeric>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, N>>,
    ) -> Entry<'_> {
        self.valued(
            (label, "number"),
            value.into(),
            read_number,
            number_text,
            |value| {
                WidgetKind::Number(Number {
                    value: value.to_f64(),
                    min: None,
                    max: None,
                    speed: 1.0,
                    step: None,
                    decimals: N::INTEGRAL.then_some(Decimals::Fixed(0)),
                    suffix: String::new(),
                })
            },
        )
    }

    /// One of `options`, each with its text and tooltip (empty for none).
    pub fn choice<'v, 'o, T: Clone + PartialEq + 'v>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, T>>,
        options: impl IntoIterator<Item = (T, &'o str, &'o str)>,
    ) -> Entry<'_> {
        let options: Vec<_> = options.into_iter().collect();
        let read = |value: &Value| match value {
            Value::Picked(k) => options.get(*k as usize).map(|(option, ..)| option.clone()),
            _ => None,
        };
        let place = |value: &T| options.iter().position(|(option, ..)| option == value);
        let text = |value: &T| place(value).map_or("", |k| options[k].1).to_owned();
        self.valued((label, "choice"), value.into(), read, text, |value| {
            WidgetKind::Choice(Choice {
                selected: place(value).unwrap_or(0) as u32,
                hints: options.iter().map(|(.., hint)| (*hint).into()).collect(),
                options: options.iter().map(|(_, text, _)| (*text).into()).collect(),
                icons: Vec::new(),
                headings: Vec::new(),
            })
        })
    }

    /// Set, Add, Subtract or Intersect, as icons.
    pub fn selection_mode(&mut self, mode: &mut SelectionMode) -> Entry<'_> {
        let options = SelectionMode::ALL.map(|mode| (mode, mode.label(), mode_look(mode).1));
        self.choice("", mode, options)
            .icons(SelectionMode::ALL.map(|mode| mode_look(mode).0))
    }

    /// A color as it's shown (sRGB), each part 0 to 1.
    pub fn color<'v>(&mut self, label: &str, value: impl Into<Field<'v, [f32; 3]>>) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Color((r, g, b)) => Some([*r, *g, *b]),
            _ => None,
        };
        let text = |_: &[f32; 3]| "the default".to_owned();
        self.valued((label, "color"), value.into(), read, text, |&[r, g, b]| {
            WidgetKind::Color((r, g, b))
        })
    }

    /// `histogram` with the range picked on it, `range` in place of its own.
    /// `label` isn't shown, but names it for screen readers.
    pub fn histogram(
        &mut self,
        label: &str,
        range: &mut [f32; 2],
        histogram: Histogram,
    ) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Range(range) => Some(*range),
            _ => None,
        };
        let none = |_: &[f32; 2]| String::new();
        self.valued((label, "histogram"), range.into(), read, none, |range| {
            WidgetKind::Histogram(Box::new(Histogram {
                range: *range,
                ..histogram
            }))
        })
    }

    fn group(&mut self, label: &str, kind: WidgetKind, contents: impl FnOnce(&mut Self)) {
        // Of the groups, only one with a label keeps something by its id.
        let id = match label {
            "" => String::new(),
            label => self.id(label, "group"),
        };
        self.add(id, label, kind);
        contents(self);
        self.add(String::new(), "", WidgetKind::End);
    }

    /// Side by side.
    pub fn row(&mut self, contents: impl FnOnce(&mut Self)) {
        self.group("", WidgetKind::Row, contents);
    }

    /// Side by side, and on the next line what doesn't fit.
    pub fn wrapped_row(&mut self, contents: impl FnOnce(&mut Self)) {
        self.group("", WidgetKind::WrappedRow, contents);
    }

    /// At the end of the row this is in, from its right edge leftwards.
    pub fn at_end(&mut self, contents: impl FnOnce(&mut Self)) {
        self.group("", WidgetKind::AtEnd, contents);
    }

    /// Under a header that opens and closes; open at first if `open`.
    pub fn collapsing(&mut self, label: &str, open: bool, contents: impl FnOnce(&mut Self)) {
        self.group(label, WidgetKind::Collapsing(open), contents);
    }
}

fn read_number<N: Numeric>(value: &Value) -> Option<N> {
    match value {
        Value::Number(n) => Some(N::from_f64(*n)),
        _ => None,
    }
}

fn number_text<N: Numeric>(value: &N) -> String {
    match N::INTEGRAL {
        true => format_count(value.to_f64().max(0.0) as usize),
        false => value.to_f64().to_string(),
    }
}

impl Entry<'_> {
    /// Whether it was clicked.
    pub fn clicked(&self) -> bool {
        self.clicked
    }

    /// Whether the user changed its value, which has the new one already.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Whether the user is still at it, dragging or typing.
    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// Its tooltip; greyed out, it says why it is.
    pub fn hint(self, hint: impl Into<String>) -> Self {
        self.widget.hint = Some(hint.into()).filter(|hint| !hint.is_empty());
        self
    }

    /// Greys it out unless `on`.
    pub fn enabled(self, on: bool) -> Self {
        self.widget.enabled = on;
        self
    }

    /// Written after a number, and after its default in the ↺'s tooltip.
    pub fn unit(self, unit: &str) -> Self {
        if let WidgetKind::Slider(Slider { suffix, .. })
        | WidgetKind::Number(Number { suffix, .. }) = &mut self.widget.kind
        {
            unit.clone_into(suffix);
        }
        if let Some(reset) = &mut self.widget.reset {
            reset.push_str(unit);
        }
        self
    }

    /// How many decimals a number has.
    pub fn decimals(self, shown: Decimals) -> Self {
        if let WidgetKind::Slider(Slider { decimals, .. })
        | WidgetKind::Number(Number { decimals, .. }) = &mut self.widget.kind
        {
            *decimals = Some(shown);
        }
        self
    }

    /// A slider whose track is logarithmic, if `on`.
    pub fn logarithmic(self, on: bool) -> Self {
        if let WidgetKind::Slider(slider) = &mut self.widget.kind {
            slider.logarithmic = on;
        }
        self
    }

    /// A number's limits.
    pub fn limits(self, range: RangeInclusive<f64>) -> Self {
        if let WidgetKind::Number(number) = &mut self.widget.kind {
            (number.min, number.max) = (Some(*range.start()), Some(*range.end()));
        }
        self
    }

    /// How much a number changes per point dragged.
    pub fn speed(self, speed: f64) -> Self {
        if let WidgetKind::Number(number) = &mut self.widget.kind {
            number.speed = speed;
        }
        self
    }

    /// How a checkbox is drawn.
    pub fn look(self, look: CheckboxLook) -> Self {
        if let WidgetKind::Checkbox(checkbox) = &mut self.widget.kind {
            checkbox.look = look;
        }
        self
    }

    /// Shows a choice's options as icons (glyphs), one each.
    pub fn icons(self, glyphs: impl IntoIterator<Item = &'static str>) -> Self {
        if let WidgetKind::Choice(choice) = &mut self.widget.kind {
            choice.icons = glyphs.into_iter().collect();
        }
        self
    }

    /// Writes `headings` in a choice's list, each above the option at its place.
    pub fn headings<'h>(self, headings: impl IntoIterator<Item = (usize, &'h str)>) -> Self {
        if let WidgetKind::Choice(choice) = &mut self.widget.kind {
            let headings = headings.into_iter();
            choice.headings = headings.map(|(k, text)| (k as u32, text.into())).collect();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, value: Value, done: bool) -> Event {
        Event {
            id: id.into(),
            value,
            done,
            held: egui::Modifiers::NONE,
        }
    }

    fn answered(events: Vec<Event>) -> Form {
        Form {
            events,
            ..Form::default()
        }
    }

    #[test]
    fn a_widget_answers_with_what_was_done_to_it() {
        let mut form = answered(vec![
            event("1/Keep", Value::Number(20.0), false),
            event("Apply", Value::Clicked, true),
        ]);
        let mut keep = [50.0f32; 2];
        for (k, keep) in keep.iter_mut().enumerate() {
            form.scope(k, |form| {
                let entry = form.slider("Keep", (keep, 50.0), 0.0..=100.0).unit(" %");
                assert_eq!((entry.changed(), entry.dragging()), (k == 1, k == 1));
                let reset = entry.widget.reset.as_deref();
                assert_eq!(reset, (k == 1).then_some("50 %"));
            });
        }
        assert_eq!(keep, [50.0, 20.0]);
        assert!(form.button("Apply").clicked());
        assert!(!form.button("Cancel").clicked());
        assert!(check(&form.widgets).is_ok());
    }

    #[test]
    fn a_reset_puts_the_default_back() {
        let mut form = answered(vec![event("Refine", Value::Reset, true)]);
        let mut refine = false;
        assert!(form.checkbox("Refine", (&mut refine, true)).changed());
        assert!(refine);
    }

    #[test]
    fn two_widgets_with_one_name_are_a_mistake() {
        let mut form = Form::default();
        form.button("Apply");
        form.button("Apply");
        assert!(check(&form.widgets).is_err());
    }
}
