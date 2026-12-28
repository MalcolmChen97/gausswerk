//! A panel's widgets as data: a list of them ([`Widget`]), [`check`]ed and
//! drawn ([`draw()`]), with what the user did coming back as [`Event`]s. The
//! sandboxed plugins' panels and tools' options are made of them, and so are
//! panels written with a [`Form`].

use std::sync::Arc;

use gw_plugin_api::egui;

mod axes;
mod checks;
mod draft;
mod draw;
mod footer;
mod group;
mod histogram;
mod item;
mod menu;
mod plot;
mod record;
mod seen;
mod style;
mod xyz;

pub use self::checks::check;
pub use self::draft::Draft;
pub use self::draw::{Images, draw, draw_panel};
pub use self::item::{Dropped, Item, Place};
pub use self::menu::attach;
pub use self::record::{Entry, Field, Form, show};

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
    /// Its default as text, while it isn't at it: offers to reset it.
    pub reset: Option<String>,
    /// What a right click on it opens.
    pub menu: WidgetMenu,
    pub kind: WidgetKind,
}

/// A widget's menu.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum WidgetMenu {
    #[default]
    None,
    /// It has one, which isn't among the widgets as it isn't open: a
    /// [`Form`] writes it when it opens.
    Unwritten,
    Widgets(Vec<Widget>),
}

/// How a branch folds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    /// At first, until the user opens it.
    Closed,
    /// At first, until the user closes it.
    Open,
    /// Opens as this comes on, if it was closed.
    Unfold,
}

/// A line of a tree with what's under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Branch {
    pub fold: Fold,
    /// There's more under it, which isn't among the widgets as it's closed: a
    /// [`Form`] writes it when it opens.
    pub unwritten: bool,
}

/// What a widget is, with what it shows.
#[derive(Clone, Debug, PartialEq)]
pub enum WidgetKind {
    Heading,
    /// The name of what the panel is about now, on one line.
    Title,
    /// Counts and measures, small and on one line.
    Reading,
    Text,
    Note,
    /// Dim, in the size of a `Text`.
    Dim,
    /// Small, in the color of warnings, after a warning sign.
    Warning,
    /// A square of a color, then its label: what the color stands for.
    Swatch(Rgb),
    Separator,
    /// With its icon's glyph, if it has one.
    Button(Option<&'static str>),
    /// Leads elsewhere: to another object's settings, say. In a panel it's set
    /// off from what's above it.
    Link,
    Item(Item),
    Checkbox(Checkbox),
    Slider(Slider),
    Number(Number),
    /// Boxed: much larger than the others.
    Xyz(Box<Xyz>),
    /// A button for each axis, with these tooltips.
    XyzButtons(Box<[String; 3]>),
    TextInput(TextInput),
    TextArea(TextArea),
    Choice(Choice),
    Color(Rgb),
    Image(Image),
    Plot(Plot),
    /// Boxed: much larger than the others.
    Histogram(Box<Histogram>),
    Progress(f32),
    Row,
    /// A row that goes on below where it's full, between its widgets.
    WrappedRow,
    /// A row after its label, lined up with a panel's other lines.
    LabeledRow,
    /// In a row: from its right end leftwards, the first widget last.
    AtEnd,
    /// Its widgets as they'd be without it, to be greyed out together.
    Group,
    /// Under the line before it, whose options it holds.
    Indented,
    /// In a popup, which a button opens: what needn't be in view all the time.
    MoreOptions,
    /// Open at first.
    Collapsing(bool),
    Branch(Branch),
    /// Stays at the panel's bottom while what's above it scrolls. Outside any
    /// other group, and last.
    Footer,
    /// The menu of the widget at this index of the view. Only while the view
    /// is built: it becomes that widget's [`Widget::menu`].
    Menu(usize),
    End,
}

impl WidgetKind {
    /// How many groups more are open after it: one closed for an `End`.
    fn opens(&self) -> isize {
        match self {
            Self::Row
            | Self::WrappedRow
            | Self::LabeledRow
            | Self::AtEnd
            | Self::Group
            | Self::Indented
            | Self::MoreOptions
            | Self::Collapsing(_)
            | Self::Branch(_)
            | Self::Footer
            | Self::Menu(_) => 1,
            Self::End => -1,
            _ => 0,
        }
    }

    /// Whether it takes a line in a panel: its label, then a value the user
    /// changes, or what else lines up with those.
    pub fn has_line(&self) -> bool {
        matches!(
            self,
            Self::Checkbox(_)
                | Self::Slider(_)
                | Self::Number(_)
                | Self::Xyz(_)
                | Self::XyzButtons(_)
                | Self::TextInput(_)
                | Self::Choice(_)
                | Self::Color(_)
        )
    }

    /// The numbers it's made of, to drag or type in: a number's one, an X, Y
    /// and Z's three, and no other's.
    pub fn numbers(&mut self) -> &mut [Number] {
        match self {
            Self::Number(number) => std::slice::from_mut(number),
            Self::Xyz(xyz) => &mut xyz.fields,
            _ => &mut [],
        }
    }

    /// Whether it has a value, which can be reset.
    pub fn has_value(&self) -> bool {
        match self {
            Self::XyzButtons(_) => false,
            Self::TextArea(_) => true,
            other => other.has_line(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Checkbox {
    pub on: bool,
    pub look: CheckboxLook,
}

/// How a checkbox is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CheckboxLook {
    /// Its label after the box.
    #[default]
    Box,
    /// Its label in the column the lines share, as other values'.
    Line,
    /// A button that stays pressed while it's on.
    Pressed,
    /// One of these glyphs: while it's on, and off.
    Icons(&'static str, &'static str),
    /// This glyph on a button that stays pressed while it's on, with a dot
    /// while it isn't at its default: a section's switch, on its row. Its
    /// tooltip begins with its label.
    Toggle(&'static str),
}

/// How many decimals a number is shown with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decimals {
    Fixed(u32),
    /// As many as it needs, up to this.
    AtMost(u32),
    /// As many as this many significant digits take: for a value of any
    /// magnitude.
    Significant(u32),
    /// None, and its digits in groups of three: for a count that gets large.
    Grouped,
}

/// Text typed in, on one line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextInput {
    pub text: String,
    /// Shown while it's empty.
    pub placeholder: String,
    /// Has the keyboard as it appears.
    pub focused: bool,
    /// As wide as what's left of its row.
    pub full_width: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slider {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub logarithmic: bool,
    pub step: Option<f64>,
    pub decimals: Option<Decimals>,
    pub suffix: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Number {
    pub value: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub speed: f64,
    pub step: Option<f64>,
    pub decimals: Option<Decimals>,
    pub suffix: String,
}

/// Three numbers on one line, X, Y and Z: a point, sizes along the axes, angles
/// about them.
#[derive(Clone, Debug, PartialEq)]
pub struct Xyz {
    pub fields: [Number; 3],
    /// With X, Y and Z over the fields: the first of several under each other.
    pub headed: bool,
    /// Leaves room for a ↺ in a panel, whether it has one now or not. Lines under
    /// each other line up if they all do, or none.
    pub resets: bool,
    /// They're scales, if this is set.
    pub scales: Option<Scales>,
}

/// How scales along the axes change. None gets closer to zero than a small
/// limit, on either side: what they scale would be flat, which can't be undone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scales {
    /// Each alone.
    Apart,
    /// Changing one changes all three, by its ratio.
    Together,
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
    /// The options' tooltips, one each (empty for none), or none at all.
    pub hints: Vec<String>,
    /// What the options are drawn as, one each, or none at all for their texts.
    pub icons: Vec<&'static str>,
    /// In a list that opens: what's written above the option at an index.
    pub headings: Vec<(u32, String)>,
    /// Side by side in a row too, where there would be a list that opens.
    pub side_by_side: bool,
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
    /// As wide as the panel, whatever `size` says.
    pub full_width: bool,
    /// Sends what the pointer does on it ([`Value::Pointed`]).
    pub hears_pointer: bool,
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
    /// As an [`Image`]'s.
    pub hears_pointer: bool,
}

/// A histogram with a range picked on it: dragged from empty space a new one,
/// near an end that end. Places on it are fractions of its width, and an end
/// past an edge is infinite: no limit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Histogram {
    pub height: f32,
    /// Each bar's height and the part of that in the range's color, both 0 to
    /// 1.
    pub bars: Vec<(f32, f32)>,
    /// A bar's tooltip, one each.
    pub hints: Vec<String>,
    /// Shown while there are no bars.
    pub empty: String,
    pub range: [f32; 2],
    /// Whether a range may start after its end, and go round.
    pub wraps: bool,
    /// The range is what's outside its ends.
    pub inverted: bool,
    pub color: Rgb,
    /// The colors along the axis, in a strip under the bars; empty for none.
    pub strip: Vec<Rgb>,
    /// Texts at the top left and right: what's beyond the edges.
    pub beyond: [String; 2],
}

/// What the user did to a widget, sent to the plugin as an `event`.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: String,
    pub value: Value,
    /// The user let go or left the field.
    pub done: bool,
    /// The keys held meanwhile.
    pub held: egui::Modifiers,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Clicked,
    /// Its ↺ was clicked.
    Reset,
    Toggled(bool),
    Number(f64),
    /// All three of an [`Xyz`]'s, of which the user changed one.
    Xyz([f32; 3]),
    Text(String),
    /// The field was left with Escape, with this in it.
    Cancelled(String),
    Picked(u32),
    Color(Rgb),
    /// A [`Histogram`]'s range. Not `done` in every frame it's dragged.
    Range([f32; 2]),
    Pointed(Pointed),
    /// An item or a title was clicked for the second time of a double click.
    DoubleClicked,
    /// An item was dragged onto another.
    Dropped(Dropped),
}

/// What the pointer did on an image or a plot that hears it. Places are
/// fractions of an image's size from its top left, or values on a plot's axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointed {
    pub at: (f64, f64),
    pub pressed_at: (f64, f64),
    /// How many clicks its let-go made: 0 for a drag, or while it's held, 2
    /// for a double click.
    pub clicks: u32,
}

/// The most pixels a picture may have a side.
pub const MAX_IMAGE_SIDE: u32 = 1024;

/// The most bytes of pixels a view's images may have together: what it
/// can put on the GPU.
pub const MAX_IMAGE_BYTES: usize = 16 << 20;

/// The most points a view's plots, and the most bars its histograms, may have
/// together, since they're drawn every frame.
pub const MAX_PLOT_POINTS: usize = 100_000;

/// A plot's height until set, in points.
pub const PLOT_HEIGHT: f32 = 160.0;

/// A histogram's height unless there's a reason for another, in points.
pub const HISTOGRAM_HEIGHT: f32 = 56.0;
