//! Writing a panel as data, in the way of egui: each call of a [`Form`] adds a
//! widget, and answers with what the user did to it.

use std::ops::RangeInclusive;

use gw_core::SelectionMode;
use gw_core::color::{linear_to_srgb, srgb_to_linear};
use gw_plugin_api::egui;
use gw_plugin_api::egui::emath::Numeric;
use gw_plugin_api::glam::Vec3;

use super::draft::{still_held, to_hold};
use super::footer::draw_over_footer;
use super::menu::show_open;
use super::seen::{Opened, Seen, View};
use super::{
    Branch, Checkbox, CheckboxLook, Choice, Decimals, Event, Fold, Histogram, Images, Item, Number,
    Place, Scales, Slider, TextInput, Value, Widget, WidgetKind, WidgetMenu, Xyz, attach, check,
};
use crate::widgets::{format_count, mode_look, on_off, xyz_text};

/// Shows the panel `contents` writes. In a frame in which the user did
/// something, `contents` runs a second time, with what they did, after the
/// widgets are drawn: a click is answered in its own frame. What that run
/// writes isn't shown, but in the next frame, which is asked for. So what
/// `contents` does whether or not it's answered, it may do twice in a frame.
/// While they hold a value (a slider dragged, a number being typed), every frame
/// is one in which they did something.
pub fn show(ui: &mut egui::Ui, mut contents: impl FnMut(&mut Form)) {
    let (ctx, id) = (ui.ctx().clone(), ui.id().with("form"));
    let mut seen = Seen::take(&ctx, id);
    let held = std::mem::take(&mut seen.held);
    let hovered = seen.hovered.clone();
    let mut form = Form {
        seen,
        events: held.clone(),
        unanswered: true,
        ..Form::default()
    };
    contents(&mut form);
    let Form {
        widgets, mut seen, ..
    } = form;
    if let Err(why) = check(&widgets) {
        ui.colored_label(ui.visuals().error_fg_color, why);
        seen.keep(&ctx, id);
        return;
    }
    let mut widgets = attach(widgets);
    let images = Images::default();
    let view = View::new(ui, id, &images, &widgets, &mut seen);
    let mut events = Vec::new();
    draw_over_footer(ui, &mut widgets, &view, &mut seen, &mut events);
    let opened = view.now.borrow_mut().opened.take();
    let happened = !events.is_empty() || opened.is_some();
    events.extend(still_held(&ctx, held, &widgets, &events));
    if !events.is_empty() || opened.is_some() {
        seen.held = to_hold(&events);
        // Of the branches and menus as they were drawn: a click that closes a
        // menu is on one of its buttons.
        if let Some(opened) = &opened {
            seen.menu = Some(opened.id.clone());
        }
        let mut answered = Form {
            events,
            seen,
            ..Form::default()
        };
        contents(&mut answered);
        seen = answered.seen;
        if let Some(opened) = opened {
            open_menu(opened, answered.widgets, &view);
        }
        if happened {
            ctx.request_repaint();
        }
    }
    view.end(&ctx, &mut seen);
    // For what `contents` makes of it ([`Entry::hovered`]).
    if seen.hovered != hovered {
        ctx.request_repaint();
    }
    seen.keep(&ctx, id);
}

/// Shows the menu that was asked for, out of the `widgets` written since.
fn open_menu(opened: Opened, widgets: Vec<Widget>, view: &View<'_>) {
    let widget = attach(widgets).into_iter().find(|w| w.id == opened.id);
    if let Some(WidgetMenu::Widgets(mut menu)) = widget.map(|w| w.menu) {
        // Nothing can be done to it yet.
        show_open(
            &opened.response,
            &mut menu,
            opened.at_click,
            &mut Vec::new(),
        );
        view.now.borrow_mut().menu = Some(opened.id);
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
    /// Written to be drawn, before what the user does in this frame is known:
    /// values they hold are as they have them, but nothing is said of it.
    pub(super) unanswered: bool,
    /// Whether the user is still at one of the widgets written so far.
    pub(super) at_it: bool,
    /// What the ids in the scope begin with.
    scope: String,
    /// What shows, which is all that needs writing.
    seen: Seen,
}

/// A value a widget changes; made from `&mut value`, or from
/// `(&mut value, default)` for one with a ↺ while it isn't at its default.
pub struct Field<'v, T> {
    pub(super) value: &'v mut T,
    pub(super) default: Option<T>,
}

impl<'v, T> Field<'v, T> {
    /// With a ↺ if there's a `default`.
    pub fn new(value: &'v mut T, default: Option<T>) -> Self {
        Self { value, default }
    }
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
    form: &'f mut Form,
    /// Where it is among the form's widgets.
    at: usize,
    did: Vec<Event>,
    changed: bool,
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
        self.at_it |= mine.iter().any(|event| !event.done);
        self.widgets.push(Widget {
            id,
            label: label.to_owned(),
            hint: None,
            enabled: true,
            reset: None,
            menu: WidgetMenu::None,
            kind,
        });
        Entry {
            at: self.widgets.len() - 1,
            did: if self.unanswered { Vec::new() } else { mine },
            form: self,
            changed: false,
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
        let changed = *value != before && !self.unanswered;
        let mut entry = self.add(id, label, kind);
        entry.widget().reset = reset.as_ref().map(text);
        entry.changed = changed;
        entry
    }

    /// Writes `contents` with ids of their own, by `name`: a line of a list, by
    /// its place.
    pub fn scope<R>(
        &mut self,
        name: impl std::fmt::Display,
        contents: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.scope.clone();
        self.scope = format!("{outer}{name}/");
        let result = contents(self);
        self.scope = outer;
        result
    }

    pub fn text(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Text)
    }

    /// A dim text: a reading, or what there is to do here.
    pub fn dim(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Dim)
    }

    /// A small dim text: a remark on what's above it.
    pub fn note(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Note)
    }

    /// Something that may go wrong as things are, and what to do about it.
    pub fn warning(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Warning)
    }

    /// A square of `color` (sRGB-encoded, 0 to 1), then `label`: what the color
    /// stands for in the viewport, or one picked up there.
    pub fn swatch(&mut self, label: &str, color: impl Into<[f32; 3]>) -> Entry<'_> {
        let [r, g, b] = color.into();
        self.add(String::new(), label, WidgetKind::Swatch((r, g, b)))
    }

    /// The name of what the panel is about now.
    pub fn title(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        let id = self.id("", "title");
        self.add(id, text.as_ref(), WidgetKind::Title)
    }

    /// Counts and measures, on one line.
    pub fn reading(&mut self, text: impl AsRef<str>) -> Entry<'_> {
        self.add(String::new(), text.as_ref(), WidgetKind::Reading)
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

    /// A text that leads elsewhere when it's clicked, such as to the object that
    /// has a setting this one goes by.
    pub fn link(&mut self, label: impl AsRef<str>) -> Entry<'_> {
        let label = label.as_ref();
        self.add(self.id(label, "link"), label, WidgetKind::Link)
    }

    /// A button that opens the [menu](Entry::menu) `contents` writes.
    pub fn menu_button(
        &mut self,
        label: impl AsRef<str>,
        contents: impl FnOnce(&mut Self),
    ) -> Entry<'_> {
        self.button(label).menu(contents)
    }

    /// In a menu: a line that opens the menu `contents` writes.
    pub fn submenu(&mut self, label: &str, contents: impl FnOnce(&mut Self)) -> Entry<'_> {
        self.collapsing(label, false, contents)
    }

    /// A line of a list, in the picked color if `picked`.
    pub fn item(&mut self, label: impl AsRef<str>, picked: bool) -> Entry<'_> {
        let label = label.as_ref();
        let item = Item {
            picked,
            ..Item::default()
        };
        self.add(self.id(label, "item"), label, WidgetKind::Item(item))
    }

    /// Text typed in, on one line.
    pub fn text_input<'v>(&mut self, label: &str, text: impl Into<Field<'v, String>>) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Text(text) => Some(text.clone()),
            _ => None,
        };
        let kind = |text: &String| {
            WidgetKind::TextInput(TextInput {
                text: text.clone(),
                ..TextInput::default()
            })
        };
        self.valued((label, "text"), text.into(), read, String::clone, kind)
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

    /// A number over `range`, dragged sideways or typed in: a
    /// [`slider`](Self::slider) in less room, for an options bar.
    pub fn number_within<'v, N: Numeric>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, N>>,
        range: RangeInclusive<N>,
    ) -> Entry<'_> {
        let range = range.start().to_f64()..=range.end().to_f64();
        let span = range.end() - range.start();
        // About 300 points of dragging from one end to the other.
        let number = self.number(label, value).speed(span / 300.0);
        // Whole numbers for big ranges (radii in points), else hundredths.
        let decimals = if N::INTEGRAL || span >= 20.0 { 0 } else { 2 };
        number.limits(range).decimals(Decimals::AtMost(decimals))
    }

    /// X, Y and Z on one line: a place in the scene, sizes along the axes, angles
    /// about them.
    pub fn xyz<'v>(&mut self, label: &str, value: impl Into<Field<'v, Vec3>>) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Xyz(values) => Some(Vec3::from(*values)),
            _ => None,
        };
        let text = |value: &Vec3| xyz_text(value.to_array(), "");
        let field = value.into();
        let resets = field.default.is_some();
        self.valued((label, "xyz"), field, read, text, |value| {
            WidgetKind::Xyz(Box::new(Xyz {
                resets,
                ..Xyz::new(value.to_array())
            }))
        })
    }

    /// A button for each axis, lined up with the [`xyz`](Self::xyz)s of a panel,
    /// each with its tooltip. Returns the axis clicked (0 for X).
    pub fn xyz_buttons(&mut self, label: &str, hints: [String; 3]) -> Option<usize> {
        let id = self.id(label, "xyz buttons");
        let entry = self.add(id, label, WidgetKind::XyzButtons(Box::new(hints)));
        entry.did.iter().find_map(|event| match event.value {
            Value::Picked(axis) => Some(axis as usize),
            _ => None,
        })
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
                side_by_side: false,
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

    /// The color of a light, in linear light, each part 0 to 1: picked as it's
    /// shown.
    pub fn light_color<'v>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, [f32; 3]>>,
    ) -> Entry<'_> {
        let read = |value: &Value| match value {
            Value::Color((r, g, b)) => Some([*r, *g, *b].map(srgb_to_linear)),
            _ => None,
        };
        let text = |_: &[f32; 3]| "the default".to_owned();
        self.valued((label, "color"), value.into(), read, text, |value| {
            let [r, g, b] = value.map(linear_to_srgb);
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

    fn group(
        &mut self,
        label: &str,
        kind: WidgetKind,
        contents: impl FnOnce(&mut Self),
    ) -> Entry<'_> {
        // Of the groups, only one with a label keeps something by its id.
        let id = match label {
            "" => String::new(),
            label => self.id(label, "group"),
        };
        let Entry { at, did, .. } = self.add(id, label, kind);
        contents(self);
        self.add(String::new(), "", WidgetKind::End);
        Entry {
            form: self,
            at,
            did,
            changed: false,
        }
    }

    /// Lines that depend on something together: greyed out, their labels are
    /// too, which a line's own [`enabled`](Entry::enabled) leaves as they are.
    pub fn together(&mut self, contents: impl FnOnce(&mut Self)) -> Entry<'_> {
        self.group("", WidgetKind::Group, contents)
    }

    /// Side by side.
    pub fn row(&mut self, contents: impl FnOnce(&mut Self)) {
        self.group("", WidgetKind::Row, contents);
    }

    /// Side by side after `label`, lined up with the panel's other lines.
    pub fn labeled_row(&mut self, label: &str, contents: impl FnOnce(&mut Self)) -> Entry<'_> {
        self.group(label, WidgetKind::LabeledRow, contents)
    }

    /// Under the line before it, whose options they are.
    pub fn indented(&mut self, contents: impl FnOnce(&mut Self)) -> Entry<'_> {
        self.group("", WidgetKind::Indented, contents)
    }

    /// In a popup that a button at the end of an options bar opens, laid out as a
    /// panel is: what needn't be in view all the time. It stays open while its
    /// widgets are used.
    pub fn more_options(&mut self, contents: impl FnOnce(&mut Self)) {
        let id = self.id("", "more options");
        self.add(id, "", WidgetKind::MoreOptions);
        contents(self);
        self.add(String::new(), "", WidgetKind::End);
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
    pub fn collapsing(
        &mut self,
        label: &str,
        open: bool,
        contents: impl FnOnce(&mut Self),
    ) -> Entry<'_> {
        self.group(label, WidgetKind::Collapsing(open), contents)
    }

    /// A line of a tree, side by side what `line` writes, with what `under`
    /// writes under it. Folded, `under` isn't asked: a large tree costs what
    /// shows of it. One in each [scope](Self::scope).
    pub fn branch(
        &mut self,
        fold: Fold,
        line: impl FnOnce(&mut Self),
        under: impl FnOnce(&mut Self),
    ) {
        let id = self.id("", "branch");
        let shows = match (fold, self.seen.branches.get(&id)) {
            (Fold::Unfold, _) => true,
            (_, Some(shows)) => *shows,
            (_, None) => fold == Fold::Open,
        };
        let branch = Branch {
            fold,
            unwritten: !shows,
        };
        self.add(id, "", WidgetKind::Branch(branch));
        self.row(line);
        if shows {
            under(self);
        }
        self.add(String::new(), "", WidgetKind::End);
    }

    /// A line of a tree with nothing under it, lined up with the
    /// [branches](Self::branch).
    pub fn leaf(&mut self, line: impl FnOnce(&mut Self)) {
        let branch = Branch {
            fold: Fold::Closed,
            unwritten: false,
        };
        let id = self.id("", "branch");
        self.add(id, "", WidgetKind::Branch(branch));
        self.row(line);
        self.add(String::new(), "", WidgetKind::End);
    }

    /// At the panel's bottom, while what's above it scrolls. Written last.
    pub fn footer(&mut self, contents: impl FnOnce(&mut Self)) {
        self.group("", WidgetKind::Footer, contents);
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
    fn widget(&mut self) -> &mut Widget {
        &mut self.form.widgets[self.at]
    }

    fn kind(&mut self) -> &mut WidgetKind {
        &mut self.widget().kind
    }

    /// Whether it was clicked. A drag of an item begins with a click.
    pub fn clicked(&self) -> bool {
        self.did.iter().any(|event| event.value == Value::Clicked)
    }

    /// Whether an item or a title was double-clicked, whose first click an
    /// item heard as one.
    pub fn double_clicked(&self) -> bool {
        (self.did.iter()).any(|event| event.value == Value::DoubleClicked)
    }

    /// Whether the pointer was on it as it was last drawn: to mark in the
    /// viewport what it's about.
    pub fn hovered(&self) -> bool {
        let id = &self.form.widgets[self.at].id;
        self.form.seen.hovered.as_ref() == Some(id)
    }

    /// The modifier keys held as something was done to it.
    pub fn held(&self) -> egui::Modifiers {
        self.did.last().map(|event| event.held).unwrap_or_default()
    }

    /// Whether the user left a text field to keep what's in it.
    pub fn entered(&self) -> bool {
        (self.did.iter()).any(|event| event.done && matches!(event.value, Value::Text(_)))
    }

    /// Whether the user left a text field with Escape.
    pub fn cancelled(&self) -> bool {
        (self.did.iter()).any(|event| matches!(event.value, Value::Cancelled(_)))
    }

    /// The [key](Self::key) of the item this one was dropped on, and where.
    pub fn dropped(&self) -> Option<(usize, Place)> {
        self.did.iter().find_map(|event| match &event.value {
            Value::Dropped(dropped) => Some((dropped.key, dropped.place)),
            _ => None,
        })
    }

    /// Whether the user changed its value, which has the new one already.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Whether the user is still at it, dragging or typing.
    pub fn dragging(&self) -> bool {
        self.did.last().is_some_and(|event| !event.done)
    }

    /// Its tooltip; greyed out, it says why it is.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.widget().hint = Some(hint.into()).filter(|hint| !hint.is_empty());
        self
    }

    /// Greys it out unless `on`.
    pub fn enabled(mut self, on: bool) -> Self {
        self.widget().enabled = on;
        self
    }

    /// Greyed out, its tooltip saying `why_not`, if there's a reason: after its
    /// [`hint`](Self::hint), which that takes the place of.
    pub fn unless(self, why_not: Option<impl Into<String>>) -> Self {
        match why_not {
            Some(why_not) => self.enabled(false).hint(why_not),
            None => self,
        }
    }

    /// The menu a right click on an item opens, or a click on a button:
    /// buttons, items, checkboxes, texts and [submenus](Form::submenu). `contents` is
    /// asked only while it's open.
    pub fn menu(mut self, contents: impl FnOnce(&mut Form)) -> Self {
        let id = self.widget().id.clone();
        if self.form.seen.menu.as_ref() != Some(&id) {
            self.widget().menu = WidgetMenu::Unwritten;
            return self;
        }
        let outer = std::mem::replace(&mut self.form.scope, format!("{id}/"));
        self.form.group("", WidgetKind::Menu(self.at), contents);
        self.form.scope = outer;
        self
    }

    fn item(mut self, change: impl FnOnce(&mut Item)) -> Self {
        if let WidgetKind::Item(item) = self.kind() {
            change(item);
        }
        self
    }

    /// Written at an item's right end.
    pub fn detail(self, detail: impl Into<String>) -> Self {
        self.item(|item| item.detail = detail.into())
    }

    /// An item's icon (a glyph).
    pub fn icon(self, glyph: &'static str) -> Self {
        self.item(|item| item.icon = Some(glyph))
    }

    /// An item in a dim color, if `on`: one that's hidden or off.
    pub fn dimmed(self, on: bool) -> Self {
        self.item(|item| item.dim = on)
    }

    /// What an item is known by where one is [dropped](Self::dropped) on it.
    pub fn key(self, key: usize) -> Self {
        self.item(|item| item.key = key)
    }

    /// An item that can be dragged, as a `kind`, to one that takes the kind.
    pub fn drag(self, kind: impl Into<String>) -> Self {
        self.item(|item| item.drag = Some(kind.into()))
    }

    /// An item that takes a `kind` above and below it.
    pub fn takes_beside(self, kind: impl Into<String>) -> Self {
        self.item(|item| item.beside.push(kind.into()))
    }

    /// An item that takes a `kind` dropped on it; `does` is shown meanwhile.
    pub fn takes_onto(self, kind: impl Into<String>, does: impl Into<String>) -> Self {
        self.item(|item| item.onto.push((kind.into(), does.into())))
    }

    /// Scrolls to an item, as this turns true, until it's in full view.
    pub fn reveal(self, on: bool) -> Self {
        self.item(|item| item.reveal = on)
    }

    fn text(mut self, change: impl FnOnce(&mut TextInput)) -> Self {
        if let WidgetKind::TextInput(input) = self.kind() {
            change(input);
        }
        self
    }

    /// Shown in a text field while it's empty.
    pub fn placeholder(self, text: &str) -> Self {
        self.text(|input| text.clone_into(&mut input.placeholder))
    }

    /// A text field that has the keyboard as it appears.
    pub fn focused(self) -> Self {
        self.text(|input| input.focused = true)
    }

    /// A text field as wide as what's left of its row.
    pub fn full_width(self) -> Self {
        self.text(|input| input.full_width = true)
    }

    /// Written after a number, and after its default in the ↺'s tooltip.
    pub fn unit(mut self, unit: &str) -> Self {
        if let WidgetKind::Slider(slider) = self.kind() {
            unit.clone_into(&mut slider.suffix);
        }
        for number in self.kind().numbers() {
            unit.clone_into(&mut number.suffix);
        }
        let three = matches!(self.kind(), WidgetKind::Xyz(_));
        if let Some(reset) = &mut self.widget().reset {
            if three {
                *reset = reset.replace(", ", &format!("{unit}, "));
            }
            reset.push_str(unit);
        }
        self
    }

    /// How many decimals a number has.
    pub fn decimals(mut self, shown: Decimals) -> Self {
        if let WidgetKind::Slider(slider) = self.kind() {
            slider.decimals = Some(shown);
        }
        for number in self.kind().numbers() {
            number.decimals = Some(shown);
        }
        self
    }

    /// A slider whose track is logarithmic, if `on`.
    pub fn logarithmic(mut self, on: bool) -> Self {
        if let WidgetKind::Slider(slider) = self.kind() {
            slider.logarithmic = on;
        }
        self
    }

    /// A number's limits.
    pub fn limits(mut self, range: RangeInclusive<f64>) -> Self {
        for number in self.kind().numbers() {
            (number.min, number.max) = (Some(*range.start()), Some(*range.end()));
        }
        self
    }

    /// How much a number changes per point dragged.
    pub fn speed(mut self, speed: f64) -> Self {
        for number in self.kind().numbers() {
            number.speed = speed;
        }
        self
    }

    /// An X, Y and Z with those over its fields: the first of several under each
    /// other.
    pub fn headed(mut self) -> Self {
        if let WidgetKind::Xyz(xyz) = self.kind() {
            xyz.headed = true;
        }
        self
    }

    /// An X, Y and Z of scales, which stay off zero. If `together`, changing one
    /// changes all three by its ratio.
    pub fn scales(mut self, together: bool) -> Self {
        if let WidgetKind::Xyz(xyz) = self.kind() {
            xyz.scales = Some(match together {
                true => Scales::Together,
                false => Scales::Apart,
            });
        }
        self
    }

    /// How a checkbox is drawn.
    pub fn look(mut self, look: CheckboxLook) -> Self {
        if let WidgetKind::Checkbox(checkbox) = self.kind() {
            checkbox.look = look;
        }
        self
    }

    /// Shows a choice's options as icons (glyphs), one each.
    pub fn icons(mut self, glyphs: impl IntoIterator<Item = &'static str>) -> Self {
        if let WidgetKind::Choice(choice) = self.kind() {
            choice.icons = glyphs.into_iter().collect();
        }
        self
    }

    /// Shows a choice's options side by side in a row too, where it's a list that
    /// opens otherwise: for a few short ones.
    pub fn side_by_side(mut self) -> Self {
        if let WidgetKind::Choice(choice) = self.kind() {
            choice.side_by_side = true;
        }
        self
    }

    /// Writes `headings` in a choice's list, each above the option at its place.
    pub fn headings<'h>(mut self, headings: impl IntoIterator<Item = (usize, &'h str)>) -> Self {
        if let WidgetKind::Choice(choice) = self.kind() {
            let headings = headings.into_iter();
            choice.headings = headings.map(|(k, text)| (k as u32, text.into())).collect();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::form::Draft;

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
                let reset = entry.form.widgets[entry.at].reset.as_deref();
                assert_eq!(reset, (k == 1).then_some("50 %"));
            });
        }
        assert_eq!(keep, [50.0, 20.0]);
        assert!(form.button("Apply").clicked());
        assert!(!form.button("Cancel").clicked());
        assert!(check(&form.widgets).is_ok());
    }

    #[test]
    fn an_options_bar_has_numbers_in_a_range_and_more_options() {
        let mut form = answered(vec![event("Radius", Value::Number(40.0), false)]);
        let (mut radius, mut tolerance, mut count) = (20.0f32, 0.1f32, 3u32);
        assert!(
            form.number_within("Radius", &mut radius, 2.0..=302.0)
                .dragging()
        );
        assert_eq!(radius, 40.0);
        form.number_within("Tolerance", &mut tolerance, 0.0..=0.6);
        form.number_within("Count", &mut count, 1..=7);
        let numbers: Vec<_> = (form.widgets.iter_mut())
            .flat_map(|widget| widget.kind.numbers())
            .map(|n| (n.speed, n.max, n.decimals))
            .collect();
        let digits = |n| Some(Decimals::AtMost(n));
        let expected = [
            (1.0, Some(302.0), digits(0)),
            (0.002, Some(0.6f32.into()), digits(2)),
            (0.02, Some(7.0), digits(0)),
        ];
        for ((speed, max, decimals), expected) in numbers.into_iter().zip(expected) {
            assert!((speed - expected.0).abs() < 1e-6, "{speed}");
            assert_eq!((max, decimals), (expected.1, expected.2));
        }
        form.swatch("Reference", Vec3::X);
        form.more_options(|form| {
            form.text("Edges by");
        });
        assert_eq!(check(&form.widgets), Ok(()));
        form.more_options(|_| {});
        assert!(check(&form.widgets).is_err(), "one bar has one");
    }

    #[test]
    fn a_reset_puts_the_default_back() {
        let mut form = answered(vec![event("Refine", Value::Reset, true)]);
        let mut refine = false;
        assert!(form.checkbox("Refine", (&mut refine, true)).changed());
        assert!(refine);
    }

    #[test]
    fn a_draft_is_held_until_the_user_is_done() {
        let write = |form: &mut Form| {
            let draft = form.draft(&[1.0f32, 2.0], |form, [a, b]| {
                form.slider("a", a, 0.0..=10.0);
                form.slider("b", b, 0.0..=10.0);
            });
            let WidgetKind::Slider(b) = &form.widgets[1].kind else {
                panic!("a slider");
            };
            (draft, b.value)
        };
        let moved = |to, done| vec![event("b", Value::Number(to), done)];
        assert_eq!(write(&mut Form::default()), (Draft::Same, 2.0));
        let held = write(&mut answered(moved(5.0, false)));
        assert_eq!(held, (Draft::Held([1.0, 5.0]), 5.0));
        let made = write(&mut answered(moved(5.0, true)));
        assert_eq!(made, (Draft::Made([1.0, 5.0]), 5.0));
        // Back where it was, there's nothing to make of it.
        let back = write(&mut answered(moved(2.0, true)));
        assert_eq!(back, (Draft::Same, 2.0));
        // As it's written to be drawn, it's where the user has it, and nobody is
        // told.
        let mut drawn = answered(moved(5.0, false));
        drawn.unanswered = true;
        assert_eq!(write(&mut drawn), (Draft::Same, 5.0));
    }

    #[test]
    fn an_xyz_is_three_numbers() {
        let mut form = answered(vec![event("Turn", Value::Xyz([0.0, 45.0, 0.0]), false)]);
        let mut turn = Vec3::ZERO;
        let entry = form.xyz("Turn", (&mut turn, Vec3::new(0.0, 90.0, 0.0)));
        let entry = entry.unit("°").speed(0.5).limits(-180.0..=180.0);
        assert!(entry.changed() && entry.dragging());
        assert_eq!(turn, Vec3::new(0.0, 45.0, 0.0));
        assert_eq!(form.widgets[0].reset.as_deref(), Some("0°, 90°, 0°"));
        for number in form.widgets[0].kind.numbers() {
            assert_eq!((number.speed, number.min), (0.5, Some(-180.0)));
        }
        assert_eq!(check(&form.widgets), Ok(()));
        let mut nowhere = Vec3::NAN;
        form.xyz("Nowhere", &mut nowhere);
        assert!(check(&form.widgets).is_err());
    }

    #[test]
    fn two_widgets_with_one_name_are_a_mistake() {
        let mut form = Form::default();
        form.button("Apply");
        form.button("Apply");
        assert!(check(&form.widgets).is_err());
    }

    /// A tree of one branch with a line under it, whose item has a menu.
    fn tree(form: &mut Form, fold: Fold, asked: &mut Vec<&str>) {
        let line = |form: &mut Form| {
            form.dim("Layers");
        };
        form.branch(fold, line, |form| {
            asked.push("under");
            let item = form.item("a", false).key(3);
            let item = item.menu(|_| asked.push("menu"));
            let _ = item;
        });
    }

    #[test]
    fn only_what_shows_is_asked_for() {
        let written = |fold, seen: Seen| {
            let mut form = Form {
                seen,
                ..Form::default()
            };
            let mut asked = Vec::new();
            tree(&mut form, fold, &mut asked);
            assert_eq!(check(&form.widgets), Ok(()));
            asked
        };
        let shows = |shows| Seen {
            branches: [("branch".to_owned(), shows)].into(),
            ..Seen::default()
        };
        assert!(written(Fold::Closed, Seen::default()).is_empty());
        assert_eq!(written(Fold::Open, Seen::default()), ["under"]);
        // What the user made of it goes before how it was at first.
        assert!(written(Fold::Open, shows(false)).is_empty());
        assert_eq!(written(Fold::Closed, shows(true)), ["under"]);
        assert_eq!(written(Fold::Unfold, shows(false)), ["under"]);
        let open = Seen {
            menu: Some("a".to_owned()),
            ..shows(true)
        };
        assert_eq!(written(Fold::Closed, open), ["under", "menu"]);
    }

    #[test]
    fn a_footer_is_last_and_in_no_group() {
        let footer = |form: &mut Form| {
            form.footer(|form| {
                form.title("a");
            });
        };
        let mut form = Form::default();
        form.dim("list");
        footer(&mut form);
        assert_eq!(check(&form.widgets), Ok(()));
        form.dim("after");
        assert!(check(&form.widgets).is_err());
        let mut form = Form::default();
        form.row(footer);
        assert!(check(&form.widgets).is_err());
    }
}
