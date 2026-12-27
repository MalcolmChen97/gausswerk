//! A sandboxed plugin's widgets: built through the `ui` a view is lent
//! ([`Building`]), as the data the kit checks and draws ([`gw_plugin_kit::form`]).

use std::sync::Arc;

use gw_plugin_api::CommandAction;

use crate::bindings::gausswerk::plugin::widgets::{
    Fold as WitFold, Host, HostCommandAction, HostPicture, HostSectionRow, HostUi,
};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;

mod event;
mod hearing;
mod setters;
mod typing;

pub use gw_plugin_kit::form::*;

pub(crate) use self::hearing::Hearing;
pub(crate) use self::typing::Typing;

/// More widgets than this in a view is a mistake (or a plugin trying to slow
/// the app down): the panel shows an error instead. A line of a tree with a menu
/// takes a dozen.
pub const MAX_WIDGETS: usize = 5000;

/// The most bytes of pixels the pictures a plugin keeps may have together.
const MAX_PICTURE_BYTES: usize = 64 << 20;

/// The color of a histogram's range until the plugin sets one.
const RANGE_COLOR: Rgb = (0.35, 0.65, 1.0);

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

/// What a section's row says while it's closed, and its switches (`sections.row`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Row {
    pub summary: Option<String>,
    pub edited: bool,
    pub resettable: bool,
    /// The last first, as they're drawn from the row's right end leftwards.
    pub switches: Vec<Widget>,
}

/// The most switches a row takes: more would leave no room for its title.
const MAX_SWITCHES: usize = 5;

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
    /// Lends a row to `sections.row`, empty. Its switches are built as a view's
    /// widgets are.
    pub(crate) fn lend_row(&mut self) {
        self.row = Some(Row::default());
        self.begin();
    }

    /// Takes the row lent, as the call left it, or why it can't be shown.
    pub(crate) fn take_row(&mut self) -> Result<Row, String> {
        let mut row = self.row.take().unwrap_or_default();
        row.switches = self.end()?;
        row.switches.reverse();
        Ok(row)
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
        Ok(attach(widgets))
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
                reset: None,
                menu: WidgetMenu::None,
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

    fn title(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        text: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, text, WidgetKind::Title)
    }

    fn reading(
        &mut self,
        _: Resource<LentUi>,
        text: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(String::new(), text, WidgetKind::Reading)
    }

    fn note(&mut self, _: Resource<LentUi>, text: String) -> engine::Result<()> {
        self.ui.add(String::new(), text, WidgetKind::Note)?;
        Ok(())
    }

    fn warning(&mut self, _: Resource<LentUi>, text: String) -> engine::Result<()> {
        self.ui.add(String::new(), text, WidgetKind::Warning)?;
        Ok(())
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
        self.ui.add(id, label, WidgetKind::Button(None))
    }

    fn link(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        self.ui.add(id, label, WidgetKind::Link)
    }

    fn checkbox(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        on: bool,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let checkbox = Checkbox {
            on,
            look: CheckboxLook::Box,
        };
        self.ui.add(id, label, WidgetKind::Checkbox(checkbox))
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

    fn xyz(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: (f32, f32, f32),
    ) -> engine::Result<Resource<WidgetHandle>> {
        let xyz = Xyz::new(value.into());
        self.ui.add(id, label, WidgetKind::Xyz(Box::new(xyz)))
    }

    fn text_input(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        value: String,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let input = TextInput {
            text: value,
            ..TextInput::default()
        };
        self.ui.add(id, label, WidgetKind::TextInput(input))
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
            hints: Vec::new(),
            icons: Vec::new(),
            headings: Vec::new(),
            side_by_side: false,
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
            full_width: false,
            hears_pointer: false,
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
            hears_pointer: false,
        };
        self.ui.add(id, label, WidgetKind::Plot(plot))
    }

    fn histogram(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        bars: Vec<(f32, f32)>,
        start: f32,
        end: f32,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let histogram = Histogram {
            height: HISTOGRAM_HEIGHT,
            bars,
            range: [start, end],
            color: RANGE_COLOR,
            ..Histogram::default()
        };
        self.ui
            .add(id, label, WidgetKind::Histogram(Box::new(histogram)))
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

    fn begin_wrapped_row(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui
            .add(String::new(), String::new(), WidgetKind::WrappedRow)?;
        Ok(())
    }

    fn begin_labeled_row(&mut self, _: Resource<LentUi>, label: String) -> engine::Result<()> {
        self.ui.add(String::new(), label, WidgetKind::LabeledRow)?;
        Ok(())
    }

    fn begin_at_end(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui
            .add(String::new(), String::new(), WidgetKind::AtEnd)?;
        Ok(())
    }

    fn begin_footer(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui
            .add(String::new(), String::new(), WidgetKind::Footer)?;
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

    fn begin_indented(&mut self, _: Resource<LentUi>) -> engine::Result<()> {
        self.ui
            .add(String::new(), String::new(), WidgetKind::Indented)?;
        Ok(())
    }

    fn begin_together(
        &mut self,
        _: Resource<LentUi>,
        enabled: bool,
        why_not: String,
    ) -> engine::Result<()> {
        let group = self
            .ui
            .add(String::new(), String::new(), WidgetKind::Group)?;
        if let Some(group) = self.ui.widget(&group)?
            && !enabled
        {
            group.enabled = false;
            group.hint = Some(why_not).filter(|why| !why.is_empty());
        }
        Ok(())
    }

    fn item(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        label: String,
        picked: bool,
    ) -> engine::Result<Resource<WidgetHandle>> {
        let item = Item {
            picked,
            ..Item::default()
        };
        self.ui.add(id, label, WidgetKind::Item(item))
    }

    fn begin_branch(
        &mut self,
        _: Resource<LentUi>,
        id: String,
        fold: WitFold,
    ) -> engine::Result<()> {
        let branch = Branch {
            fold: match fold {
                WitFold::Closed => Fold::Closed,
                WitFold::Open => Fold::Open,
                WitFold::Unfold => Fold::Unfold,
            },
            unwritten: false,
        };
        self.ui.add(id, String::new(), WidgetKind::Branch(branch))?;
        Ok(())
    }

    fn begin_menu(
        &mut self,
        _: Resource<LentUi>,
        of: Resource<WidgetHandle>,
    ) -> engine::Result<()> {
        let of = of.rep() as usize;
        self.ui
            .add(String::new(), String::new(), WidgetKind::Menu(of))?;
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

impl Host for State {
    fn make_picture(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> HostResult<Resource<Picture>> {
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

    fn add_switch(
        &mut self,
        _: Resource<LentRow>,
        id: String,
        icon: String,
        label: String,
        on: bool,
    ) -> HostResult<Resource<WidgetHandle>> {
        self.ui.lent_row()?;
        if self.ui.widgets.len() >= MAX_SWITCHES {
            return Ok(Err(format!("more than {MAX_SWITCHES} switches on a row")));
        }
        let glyph = match setters::glyph(&icon) {
            Ok(glyph) => glyph,
            Err(e) => return Ok(Err(e)),
        };
        let switch = Checkbox {
            on,
            look: CheckboxLook::Toggle(glyph),
        };
        Ok(Ok(self.ui.add(id, label, WidgetKind::Checkbox(switch))?))
    }

    fn drop(&mut self, _: Resource<LentRow>) -> engine::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::new_state;

    #[test]
    fn a_row_takes_a_few_switches_with_icons_there_are() {
        let mut state = new_state("trees.wasm", "you.trees", Default::default(), false);
        let add = |state: &mut State, id: &str, icon: &str| {
            let row = Resource::new_borrow(0);
            state.add_switch(row, id.into(), icon.into(), id.to_uppercase(), true)
        };
        assert!(add(&mut state, "a", "eye").is_err(), "no row is lent");

        state.ui.lend_row();
        assert!(add(&mut state, "a", "no-such-icon").unwrap().is_err());
        for id in ["a", "b", "c", "d", "e"] {
            assert!(add(&mut state, id, "eye").unwrap().is_ok(), "{id}");
        }
        assert!(add(&mut state, "f", "eye").unwrap().is_err());
        // Drawn from the right end.
        let row = state.ui.take_row().unwrap();
        let ids: Vec<_> = row.switches.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["e", "d", "c", "b", "a"]);

        // Each call starts anew, and two of a name can't be told apart.
        state.ui.lend_row();
        for _ in 0..2 {
            assert!(add(&mut state, "a", "eye").unwrap().is_ok());
        }
        assert!(state.ui.take_row().is_err());
    }
}
