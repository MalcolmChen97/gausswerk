//! Menu items: entries in the app's menus, their shortcuts and clipboard
//! commands, and how they show in the selection bar.

use crate::{EditorContext, Role, icons};

/// The app menus that plugins add items to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    /// Opening and attaching things (after Open, Import and Environment map).
    File,
    /// Selecting, hiding, locking, deleting.
    Edit,
    /// How the scene is shown.
    View,
}

impl Menu {
    /// In the menu bar's order.
    pub const ALL: [Menu; 3] = [Self::File, Self::Edit, Self::View];
}

/// An entry in one of the app's menus, and optionally a keyboard shortcut,
/// such as Edit → Hide Selected (H). The app greys it out (and ignores its
/// shortcut) while it isn't [`MenuItem::enabled`].
pub trait MenuItem {
    /// What the item is, for the app to show it: its name, menu, keys and
    /// the rest, read whenever they're shown.
    fn about(&self) -> MenuAbout<'_>;

    /// For an on/off setting: whether it's on now. The item is then drawn as
    /// a checkbox, and [`MenuItem::run`] should flip it.
    fn checked(&self, _ctx: &EditorContext<'_>) -> Option<bool> {
        None
    }

    /// Whether it can run now. By default while the document can be edited.
    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit()
    }

    /// Runs it: clicked, or its shortcut pressed.
    fn run(&mut self, ctx: &mut EditorContext<'_>);
    /// Called at the start of every frame, before anything asks for its
    /// name or state: for an item whose [`MenuAbout::name`] and
    /// [`MenuAbout::description`]
    /// follow what can't be read through `&self`, such as a sandboxed
    /// plugin's, whose changes come from another thread. Nothing by
    /// default.
    fn refresh(&mut self) {}
}

/// What a menu item is ([`MenuItem::about`]): how the app names and shows
/// it, where, and the keys that run it. Build it from [`MenuAbout::new`]
/// with `..`, so a field added later keeps its default:
/// `MenuAbout { shortcut: Some(KeyboardShortcut::new(Modifiers::NONE, Key::H)), ..MenuAbout::new("Hide Selected", Menu::Edit) }`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuAbout<'a> {
    /// What it's known by among its plugin's menu items: lowercase letters,
    /// digits, `-` and `_`, as "box-select". With the plugin's id before it
    /// ([`crate::Plugin::id`], "gausswerk.select/box-select") it names the
    /// item to what the app keeps about it, so it's the same in every version, whatever
    /// [`Self::name`] becomes.
    pub id: &'a str,
    /// The menu label.
    pub name: &'a str,
    /// The menu it's in.
    pub menu: Menu,
    /// Items with the same group are listed together, groups apart with a
    /// separator, each group where its first item is by [`Self::order`].
    /// Empty by default.
    pub group: &'a str,
    /// Its place in its menu, lower first (see [`Self::group`]), and among
    /// its role's actions on the rail ([`Self::role`]); items of the same
    /// order go by name. After the items that give one by default
    /// (`i32::MAX`): the built-in items number theirs 0, 10, 20…, a hundred
    /// a group, so one can go between them. The Edit menu's groups start at
    /// 0 (clipboard), 100 (selecting), 200 (deleting), 300 (hiding), 400
    /// (locking) and 500 (cropping); the View menu's at 0 (framing), 100
    /// (toggles), 200 (standard views) and 300 (saved views and paths).
    pub order: i32,
    /// The submenu of its menu to list it in, if any (e.g. "Standard
    /// Views"). Items of a submenu are listed in it by [`Self::order`], and
    /// the submenu goes where its first item would be.
    pub submenu: Option<&'a str>,
    /// The key (with modifiers) that runs it from anywhere but a text
    /// field. Letters and digits don't fire while flying (right drag),
    /// where letters move. Copy, cut and paste aren't key presses: see
    /// [`Self::clipboard`].
    pub shortcut: Option<egui::KeyboardShortcut>,
    /// More keys that run it, as [`Self::shortcut`] does, for the
    /// conventions of other platforms or programs (e.g. Backspace for
    /// Delete, which is what a Mac's delete key sends). Menus show only the
    /// main one.
    pub alt_shortcuts: &'a [egui::KeyboardShortcut],
    /// The platform's copy, cut or paste command (Ctrl+C, Ctrl+X, Ctrl+V,
    /// or the browser's) that runs it. They arrive as events rather than
    /// key presses, so they can't be a [`Self::shortcut`]. A paste hands
    /// over the text pasted in [`EditorContext::pasted`].
    pub clipboard: Option<ClipboardCommand>,
    /// Also a button in the selection bar, which floats at the bottom of
    /// the viewport while anything is selected: for what's most often done
    /// with a selection next. `None` (the default): only in its menu.
    pub selection_bar: Option<BarButton<'a>>,
    /// Also on the tools rail, in this role's group after its tools, for an
    /// action that is a step of the role's task done in one click, such as
    /// Crop in Clean up, which adds a crop volume: a click runs it, as its
    /// menu entry does. Named by [`Self::name`], with [`Self::icon`].
    /// `None` (the default): only in its menu.
    pub role: Option<Role>,
    /// Its icon on the rail ([`Self::role`]): one of [`icons`]. A puzzle
    /// piece by default.
    pub icon: &'a str,
    /// Tooltip: what it does, as a sentence with its full stop. Empty (the
    /// default): none.
    pub description: &'a str,
    /// What it's for and how to get the most out of it, in a few plain
    /// sentences with full stops that stand on their own, for lists of
    /// features and help (`docs/features.md`, for the built-in plugins).
    /// Empty (the default): [`Self::description`] stands in.
    pub help: &'a str,
    /// Other words to find it by in the command palette (Ctrl+K). Its name
    /// and description are always searched.
    pub keywords: &'a [&'a str],
    /// Tooltip while it's greyed out ([`MenuItem::enabled`]): what it
    /// waits for, as a sentence ("Select some splats first."). Empty (the
    /// default): none.
    pub why_disabled: &'a str,
}

impl<'a> MenuAbout<'a> {
    /// An item known by `id` and named `name` in `menu`, the rest at its
    /// defaults.
    pub const fn new(id: &'a str, name: &'a str, menu: Menu) -> Self {
        Self {
            id,
            name,
            menu,
            group: "",
            order: i32::MAX,
            submenu: None,
            shortcut: None,
            alt_shortcuts: &[],
            clipboard: None,
            selection_bar: None,
            role: None,
            icon: icons::PUZZLE_PIECE,
            description: "",
            help: "",
            keywords: &[],
            why_disabled: "",
        }
    }
}

/// The platform's clipboard commands; see [`MenuAbout::clipboard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardCommand {
    Copy,
    Cut,
    Paste,
}

impl ClipboardCommand {
    /// The usual keys for it, to show in menus (the platform may take
    /// others too, such as Shift+Insert).
    pub fn shortcut(self) -> egui::KeyboardShortcut {
        let key = match self {
            Self::Copy => egui::Key::C,
            Self::Cut => egui::Key::X,
            Self::Paste => egui::Key::V,
        };
        egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key)
    }
}

/// How a [`MenuItem`] shows in the selection bar
/// ([`MenuAbout::selection_bar`]). Build it from [`BarButton::new`] with the
/// struct update syntax, `BarButton { label: "Hide", ..BarButton::new(icon) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarButton<'a> {
    /// One of the [`icons`].
    pub icon: &'a str,
    /// Text after the icon. Empty: the icon alone, with the item's name as
    /// its tooltip (as always).
    pub label: &'a str,
    /// Buttons go lowest first, those with the same order as their items
    /// were registered.
    pub order: i32,
}

impl<'a> BarButton<'a> {
    /// `icon` alone, at order 0.
    pub fn new(icon: &'a str) -> Self {
        Self {
            icon,
            label: "",
            order: 0,
        }
    }
}
