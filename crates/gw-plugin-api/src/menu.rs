//! Menu items: entries in the app's menus, their shortcuts and clipboard
//! commands, and how they show in the selection bar.

use crate::{AppEvent, EditorContext, Role, icons};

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

    /// Settings to keep between sessions, if any, encoded as the plugin
    /// likes (JSON with the re-exported [`serde_json`] is easiest). The app
    /// saves them when it quits and hands them back to
    /// [`Self::load_settings`] on the next start.
    fn save_settings(&self) -> Option<String> {
        None
    }

    /// Settings saved by [`Self::save_settings`] in an earlier session.
    /// They may be from an older version: ignore what doesn't parse.
    fn load_settings(&mut self, _saved: &str) {}

    /// Called at the start of every frame, before anything asks for its
    /// name or state: for an item whose [`MenuAbout::name`] and
    /// [`MenuAbout::description`]
    /// follow what can't be read through `&self`, such as a sandboxed
    /// plugin's, whose changes come from another thread. Nothing by
    /// default.
    fn refresh(&mut self) {}

    /// Called at the start of a frame with what happened since the last
    /// call (see [`AppEvent`]), whether or not the item is in a menu that is open. There's no
    /// document to edit here (after [`AppEvent::Closed`] there's none at
    /// all): note what's needed and act on it in the next call that has one.
    fn on_events(&mut self, _events: &[AppEvent]) {}
}

/// What a menu item is ([`MenuItem::about`]): how the app names and shows
/// it, where, and the keys that run it. Build it from [`MenuAbout::new`]
/// with `..`, so a field added later keeps its default:
/// `MenuAbout { shortcut: Some(KeyboardShortcut::new(Modifiers::NONE, Key::H)), ..MenuAbout::new("Hide Selected", Menu::Edit) }`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuAbout<'a> {
    /// The menu label.
    pub name: &'a str,
    /// The menu it's in.
    pub menu: Menu,
    /// Items with the same group are listed together, groups apart with a
    /// separator, in the order their first item was registered. Empty by
    /// default.
    pub group: &'a str,
    /// The submenu of its menu to list it in, if any (e.g. "Standard
    /// Views"). Items of a submenu are listed in it in registration order,
    /// and the submenu goes where its first item would be.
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
    /// Other words to find it by in the command palette (Ctrl+K). Its name
    /// and description are always searched.
    pub keywords: &'a [&'a str],
    /// Tooltip while it's greyed out ([`MenuItem::enabled`]): what it
    /// waits for, as a sentence ("Select some splats first."). Empty (the
    /// default): none.
    pub why_disabled: &'a str,
}

impl<'a> MenuAbout<'a> {
    /// An item named `name` in `menu`, the rest at its defaults.
    pub const fn new(name: &'a str, menu: Menu) -> Self {
        Self {
            name,
            menu,
            group: "",
            submenu: None,
            shortcut: None,
            alt_shortcuts: &[],
            clipboard: None,
            selection_bar: None,
            role: None,
            icon: icons::PUZZLE_PIECE,
            description: "",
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
