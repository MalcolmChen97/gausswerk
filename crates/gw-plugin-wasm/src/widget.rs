//! A sandboxed plugin's widgets, as data: built through the `ui` a view
//! is lent ([`Building`]), checked ([`check`]) and drawn ([`draw()`]) for
//! panels and tools' options alike.

use std::collections::HashSet;
use std::sync::Arc;

use gw_plugin_api::CommandAction;

use crate::bindings::gausswerk::plugin::widgets::{
    Host, HostCommandAction, HostEvent, HostPicture, HostSectionRow, HostUi, HostWidget,
};
use crate::engine::{self, Resource, format_err};
use crate::host::State;

mod draw;

pub(crate) use self::draw::{Images, draw};

/// sRGB-encoded red, green and blue, 0 to 1.
pub type Rgb = (f32, f32, f32);

/// One widget a view drew, as the host keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    /// Names it in events; empty for widgets that send none.
    pub id: String,
    pub label: String,
    pub hint: Option<String>,
    pub enabled: bool,
    pub kind: WidgetKind,
}

/// What a widget is, with what it shows.
#[derive(Clone, Debug, PartialEq)]
pub enum WidgetKind {
    Heading,
    Text,
    Separator,
    Button,
    Checkbox(bool),
    Slider(Slider),
    Number(Number),
    TextInput(String),
    TextArea(TextArea),
    Choice(Choice),
    Color(Rgb),
    Image(Image),
    Plot(Plot),
    Progress(f32),
    Row,
    /// Open at first.
    Collapsing(bool),
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slider {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub logarithmic: bool,
    pub step: Option<f64>,
    pub decimals: Option<u32>,
    pub suffix: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Number {
    pub value: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub speed: f64,
    pub step: Option<f64>,
    pub decimals: Option<u32>,
    pub suffix: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextArea {
    pub text: String,
    pub rows: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub options: Vec<String>,
    pub selected: u32,
}

/// A picture the plugin made (`make-picture`), shown at `size` points.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
    /// Which of the plugin's pictures it is: the same one has the same
    /// pixels, so its texture is kept.
    pub picture: u64,
    pub size: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: Rgb,
    pub points: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plot {
    pub series: Vec<Series>,
    pub x_label: String,
    pub y_label: String,
    pub height: f32,
}

/// What the user did to a widget, sent to the plugin as an `event`.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: String,
    pub value: Value,
    /// The user let go or left the field.
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Clicked,
    Toggled(bool),
    Number(f64),
    Text(String),
    Picked(u32),
    Color(Rgb),
}

/// More widgets than this is a mistake (or a plugin trying to slow the app
/// down): the panel shows an error instead.
pub const MAX_WIDGETS: usize = 1000;

/// The most pixels a picture may have a side.
pub const MAX_IMAGE_SIDE: u32 = 1024;

/// The most bytes of pixels a view's images may have together: what it
/// can put on the GPU.
pub(crate) const MAX_IMAGE_BYTES: usize = 16 << 20;

/// The most bytes of pixels the pictures a plugin keeps may have together.
const MAX_PICTURE_BYTES: usize = 64 << 20;

/// The most points a view's plots may have together, since they're drawn
/// every frame.
pub const MAX_PLOT_POINTS: usize = 100_000;

/// A plot's height until set, in points.
const PLOT_HEIGHT: f32 = 160.0;

/// The colors a plot's series take when the plugin names none, in turn.
const SERIES_COLORS: [Rgb; 6] = [
    (0.35, 0.65, 1.0),
    (1.0, 0.6, 0.2),
    (0.45, 0.85, 0.45),
    (0.95, 0.4, 0.45),
    (0.75, 0.55, 1.0),
    (0.9, 0.85, 0.35),
];

/// The host's side of a `ui` handle: plugins only get borrowed ones, lent
/// to `view` and `options`, which name the widgets being built
/// ([`Building`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentUi;

/// The host's side of a `widget` handle: the index of the widget it
/// changes in the view being built.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct WidgetHandle;

/// The host's side of a `picture` handle: its pixels, kept in the store's
/// table until the plugin drops it.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
    id: u64,
}

/// The host's side of an `event` handle: plugins only get borrowed ones,
/// lent to `update` and `set-option`, which name [`Building::event`].
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentEvent;

/// A store's part in widgets: the view being built, the event lent, and
/// the pictures kept.
#[derive(Default)]
pub(crate) struct Building {
    /// A call that is lent a `ui` is running.
    open: bool,
    widgets: Vec<Widget>,
    /// Widgets past [`MAX_WIDGETS`] were drawn: the view shows this.
    too_many: bool,
    /// The event lent to the call that is running.
    event: Option<Event>,
    /// Pictures made so far, which numbers the next.
    pictures: u64,
    /// Bytes the pictures kept hold.
    picture_bytes: usize,
    /// Series added to plots in this view, which picks the next color.
    series: usize,
    /// The row lent to `sections.row`, as the call has set it so far.
    row: Option<Row>,
    /// The action lent to `commands.action`, as the call has set it so far.
    action: Option<CommandAction>,
}

/// What a section's row says while it's closed (`sections.row`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Row {
    pub summary: Option<String>,
    pub edited: bool,
    pub resettable: bool,
}

/// The longest summary a row shows, in characters.
const MAX_SUMMARY: usize = 200;

/// The host's side of a `section-row` handle ([`Building::lend_row`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentRow;

/// The longest text of a command's action, in characters.
const MAX_ACTION_TEXT: usize = 300;

/// The host's side of a `command-action` handle ([`Building::lend_action`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentAction;

impl Building {
    /// Lends a row to `sections.row`, empty.
    pub(crate) fn lend_row(&mut self) {
        self.row = Some(Row::default());
    }

    /// Takes the row lent, as the call left it.
    pub(crate) fn take_row(&mut self) -> Row {
        self.row.take().unwrap_or_default()
    }

    fn lent_row(&mut self) -> engine::Result<&mut Row> {
        self.row
            .as_mut()
            .ok_or_else(|| format_err!("a `section-row` is only lent during `sections.row`"))
    }

    /// Lends an action to `commands.action`, without a label.
    pub(crate) fn lend_action(&mut self) {
        self.action = Some(CommandAction::default());
    }

    /// Takes the action lent, as the call left it: none without a label.
    pub(crate) fn take_action(&mut self) -> Option<CommandAction> {
        self.action.take().filter(|a| !a.label.is_empty())
    }

    fn lent_action(&mut self) -> engine::Result<&mut CommandAction> {
        self.action
            .as_mut()
            .ok_or_else(|| format_err!("a `command-action` is only lent during `commands.action`"))
    }

    /// Starts a view: the widgets drawn from here on are its.
    pub(crate) fn begin(&mut self) {
        self.open = true;
        self.widgets.clear();
        self.too_many = false;
        self.series = 0;
    }

    /// Ends the view and takes its widgets, or why they can't be shown.
    pub(crate) fn end(&mut self) -> Result<Vec<Widget>, String> {
        self.open = false;
        let widgets = std::mem::take(&mut self.widgets);
        if std::mem::take(&mut self.too_many) {
            return Err(format!("more than {MAX_WIDGETS} widgets"));
        }
        check(&widgets)?;
        Ok(widgets)
    }

    /// Lends `event` to the call about to run (none: takes it back).
    pub(crate) fn lend(&mut self, event: Option<Event>) {
        self.event = event;
    }

    fn add(
        &mut self,
        id: String,
        label: String,
        kind: WidgetKind,
    ) -> engine::Result<Resource<WidgetHandle>> {
        if !self.open {
            return Err(format_err!("a `ui` is only lent during its call"));
        }
        if self.widgets.len() >= MAX_WIDGETS {
            self.too_many = true;
        } else {
            self.widgets.push(Widget {
                id,
                label,
                hint: None,
                enabled: true,
                kind,
            });
        }
        // Past the limit the handle names nothing, and its setters do
        // nothing: the view shows why instead.
        Ok(Resource::new_own(
            self.widgets.len().saturating_sub(1) as u32
        ))
    }

    /// The widget `handle` names, if it's still being built.
    fn widget(&mut self, handle: &Resource<WidgetHandle>) -> engine::Result<Option<&mut Widget>> {
        if !self.open {
            return Err(format_err!(
                "a `widget` is only valid during the call that made it"
            ));
        }
        if self.too_many {
            return Ok(None);
        }
        Ok(self.widgets.get_mut(handle.rep() as usize))
    }

    fn lent_event(&self) -> engine::Result<&Event> {
        self.event
            .as_ref()
            .ok_or_else(|| format_err!("an `event` is only lent during its call"))
    }
}

/// `set` on the widget `handle` names, or why it doesn't fit its kind.
fn setting(
    state: &mut State,
    handle: &Resource<WidgetHandle>,
    setter: &str,
    set: impl FnOnce(&mut WidgetKind) -> Option<Result<(), String>>,
) -> engine::Result<Result<(), String>> {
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

impl HostUi for State {
    fn heading(&mut self, _: Resource<LentUi>, text: String) -> engine::Result<()> {
        self.ui.add(String::new(), text, WidgetKind::Heading)?;
        Ok(())
    }

    fn text(
        &mut self,
        _: Resource<LentUi>,
        text: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(String::new(), text, WidgetKind::Text)
    }

    fn separator(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui
            .add(String::new(), String::new(), WidgetKind::Separator)?;
        Ok(())
    }

    fn button(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, label, WidgetKind::Button)
    }

    fn checkbox(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        on: bool,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, label, WidgetKind::Checkbox(on))
    }

    fn slider(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: f64,
        min: f64,
        max: f64,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let slider = Slider {
            value,
            min,
            max,
            logarithmic: false,
            step: None,
            decimals: None,
            suffix: String::new(),
        };
        self.ui.add(id, label, WidgetKind::Slider(slider))
    }

    fn number(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: f64,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let number = Number {
            value,
            min: None,
            max: None,
            speed: 1.0,
            step: None,
            decimals: None,
            suffix: String::new(),
        };
        self.ui.add(id, label, WidgetKind::Number(number))
    }

    fn text_input(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, label, WidgetKind::TextInput(value))
    }

    fn choice(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        options: Vec<String>,
        picked: u32,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let choice = Choice {
            options,
            selected: picked,
        };
        self.ui.add(id, label, WidgetKind::Choice(choice))
    }

    fn color(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: Rgb,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, label, WidgetKind::Color(value))
    }

    fn image(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        picture: Resource<Picture>,
        width: f32,
        height: f32,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let picture = self.table.get(&picture)?;
        let image = Image {
            width: picture.width,
            height: picture.height,
            pixels: Arc::clone(&picture.pixels),
            picture: picture.id,
            size: (width, height),
        };
        self.ui.add(id, label, WidgetKind::Image(image))
    }

    fn plot(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let plot = Plot {
            series: Vec::new(),
            x_label: String::new(),
            y_label: String::new(),
            height: PLOT_HEIGHT,
        };
        self.ui.add(id, label, WidgetKind::Plot(plot))
    }

    fn progress(
        &mut self,
        _: Resource<LentUi>,
        fraction: f32,
        text: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui
            .add(String::new(), text, WidgetKind::Progress(fraction))
    }

    fn begin_row(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui.add(String::new(), String::new(), WidgetKind::Row)?;
        Ok(())
    }

    fn begin_collapsing(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        open: bool,
    ) -> engine::Result<()> {
        self.ui.add(id, label, WidgetKind::Collapsing(open))?;
        Ok(())
    }

    fn end(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui.add(String::new(), String::new(), WidgetKind::End)?;
        Ok(())
    }

    // Lent handles are borrowed: the plugin never drops one.
    fn drop(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        Ok(())
    }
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

    fn set_range(
        &mut self,
        widget: Resource<WidgetHandle>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-range", |kind| match kind {
            WidgetKind::Number(n) => {
                (n.min, n.max) = (min, max);
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_speed(
        &mut self,
        widget: Resource<WidgetHandle>,
        speed: f64,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-speed", |kind| match kind {
            WidgetKind::Number(n) => Some(positive("speed", speed).map(|s| n.speed = s)),
            _ => None,
        })
    }

    fn set_step(
        &mut self,
        widget: Resource<WidgetHandle>,
        step: f64,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-step", |kind| {
            let field = match kind {
                WidgetKind::Number(n) => &mut n.step,
                WidgetKind::Slider(s) => &mut s.step,
                _ => return None,
            };
            Some(positive("step", step).map(|s| *field = Some(s)))
        })
    }

    fn set_decimals(
        &mut self,
        widget: Resource<WidgetHandle>,
        decimals: u32,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-decimals", |kind| {
            let field = match kind {
                WidgetKind::Number(n) => &mut n.decimals,
                WidgetKind::Slider(s) => &mut s.decimals,
                _ => return None,
            };
            Some(match decimals <= 15 {
                true => {
                    *field = Some(decimals);
                    Ok(())
                }
                false => Err(format!("{decimals} decimals (at most 15)")),
            })
        })
    }

    fn set_suffix(
        &mut self,
        widget: Resource<WidgetHandle>,
        suffix: String,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-suffix", |kind| {
            match kind {
                WidgetKind::Number(n) => n.suffix = suffix,
                WidgetKind::Slider(s) => s.suffix = suffix,
                _ => return None,
            }
            Some(Ok(()))
        })
    }

    fn set_logarithmic(
        &mut self,
        widget: Resource<WidgetHandle>,
        on: bool,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-logarithmic", |kind| match kind {
            WidgetKind::Slider(s) => {
                s.logarithmic = on;
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_rows(
        &mut self,
        widget: Resource<WidgetHandle>,
        rows: u32,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-rows", |kind| {
            if !(1..=100).contains(&rows) {
                return matches!(kind, WidgetKind::TextInput(_) | WidgetKind::TextArea(_))
                    .then(|| Err(format!("{rows} rows (1 to 100 expected)")));
            }
            let text = match kind {
                WidgetKind::TextInput(text) | WidgetKind::TextArea(TextArea { text, .. }) => {
                    std::mem::take(text)
                }
                _ => return None,
            };
            *kind = match rows {
                1 => WidgetKind::TextInput(text),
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
    ) -> engine::Result<Result<(), String>> {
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

    fn set_axes(
        &mut self,
        widget: Resource<WidgetHandle>,
        x: String,
        y: String,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-axes", |kind| match kind {
            WidgetKind::Plot(plot) => {
                (plot.x_label, plot.y_label) = (x, y);
                Some(Ok(()))
            }
            _ => None,
        })
    }

    fn set_height(
        &mut self,
        widget: Resource<WidgetHandle>,
        height: f32,
    ) -> engine::Result<Result<(), String>> {
        setting(self, &widget, "set-height", |kind| match kind {
            WidgetKind::Plot(plot) => Some(match height > 0.0 && height <= 1000.0 {
                true => {
                    plot.height = height;
                    Ok(())
                }
                false => Err(format!(
                    "a height of {height} (above 0, up to 1000 expected)"
                )),
            }),
            _ => None,
        })
    }

    // Widget handles name a place in the view being built: nothing to free.
    fn drop(&mut self, _: Resource<WidgetHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostPicture for State {
    fn width(&mut self, picture: Resource<Picture>) -> engine::Result<u32> {
        Ok(self.table.get(&picture)?.width)
    }

    fn height(&mut self, picture: Resource<Picture>) -> engine::Result<u32> {
        Ok(self.table.get(&picture)?.height)
    }

    fn drop(&mut self, picture: Resource<Picture>) -> engine::Result<()> {
        let picture = self.table.delete(picture)?;
        self.ui.picture_bytes -= picture.pixels.len();
        Ok(())
    }
}

impl HostEvent for State {
    fn id(&mut self, _: Resource<LentEvent>) -> engine::Result<String> {
        Ok(self.ui.lent_event()?.id.clone())
    }

    fn done(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.done)
    }

    fn clicked(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.value == Value::Clicked)
    }

    fn on(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<bool>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Toggled(on) => Some(on),
            _ => None,
        })
    }

    fn number(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<f64>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Number(v) => Some(v),
            _ => None,
        })
    }

    fn text(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<String>> {
        Ok(match &self.ui.lent_event()?.value {
            Value::Text(text) => Some(text.clone()),
            _ => None,
        })
    }

    fn picked(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<u32>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Picked(i) => Some(i),
            _ => None,
        })
    }

    fn color(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<Rgb>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Color(c) => Some(c),
            _ => None,
        })
    }

    fn drop(&mut self, _: Resource<LentEvent>) -> engine::Result<()> {
        Ok(())
    }
}

impl Host for State {
    fn make_picture(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> engine::Result<Result<Resource<Picture>, String>> {
        let sides = 1..=MAX_IMAGE_SIDE;
        if !sides.contains(&width) || !sides.contains(&height) {
            return Ok(Err(format!(
                "{width}×{height} pixels (1 to {MAX_IMAGE_SIDE} a side)"
            )));
        }
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Ok(Err(format!(
                "{} bytes for {width}×{height} pixels ({expected} expected)",
                rgba.len()
            )));
        }
        if self.ui.picture_bytes + expected > MAX_PICTURE_BYTES {
            return Ok(Err(format!(
                "more than {} MB of pictures kept",
                MAX_PICTURE_BYTES >> 20
            )));
        }
        self.ui.picture_bytes += expected;
        self.ui.pictures += 1;
        let picture = Picture {
            width,
            height,
            pixels: rgba.into(),
            id: self.ui.pictures,
        };
        Ok(Ok(self.table.push(picture)?))
    }
}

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

/// `text`, cut to its first `max` characters.
fn cut(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_owned(),
        None => text,
    }
}

impl HostCommandAction for State {
    fn set_label(&mut self, _: Resource<LentAction>, label: String) -> engine::Result<()> {
        self.ui.lent_action()?.label = cut(label, MAX_ACTION_TEXT);
        Ok(())
    }

    fn set_hint(&mut self, _: Resource<LentAction>, hint: String) -> engine::Result<()> {
        self.ui.lent_action()?.hint = cut(hint, MAX_ACTION_TEXT);
        Ok(())
    }

    fn set_why_not(&mut self, _: Resource<LentAction>, why: String) -> engine::Result<()> {
        self.ui.lent_action()?.why_not = Some(cut(why, MAX_ACTION_TEXT));
        Ok(())
    }

    fn set_outcome(&mut self, _: Resource<LentAction>, outcome: String) -> engine::Result<()> {
        self.ui.lent_action()?.outcome = cut(outcome, MAX_ACTION_TEXT);
        Ok(())
    }

    fn drop(&mut self, _: Resource<LentAction>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostSectionRow for State {
    fn set_summary(&mut self, _: Resource<LentRow>, summary: String) -> engine::Result<()> {
        self.ui.lent_row()?.summary = Some(cut(summary, MAX_SUMMARY));
        Ok(())
    }

    fn set_edited(&mut self, _: Resource<LentRow>, edited: bool) -> engine::Result<()> {
        self.ui.lent_row()?.edited = edited;
        Ok(())
    }

    fn set_resettable(&mut self, _: Resource<LentRow>, resettable: bool) -> engine::Result<()> {
        self.ui.lent_row()?.resettable = resettable;
        Ok(())
    }

    fn drop(&mut self, _: Resource<LentRow>) -> engine::Result<()> {
        Ok(())
    }
}
