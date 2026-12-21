//! The View menu's camera moves and render toggles, with their keys (as in
//! Blender): F frames the selection (or the scene when nothing is
//! selected), Home and Shift+F the scene, 5 switches the projection, 1 / 3 / 7 look
//! from the front, right and top (with Ctrl the opposite side), M and O
//! toggle the Mip-Splatting filter and splat rings.

use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{
    BarButton, CameraMove, EditorContext, Menu, MenuAbout, MenuItem, Registry, StandardView,
    ViewSettings, icons,
};

/// The View Menu plugin.
pub struct ViewMenuPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    ViewMenuPlugin
}

impl gw_plugin_api::Plugin for ViewMenuPlugin {
    fn id(&self) -> &str {
        "gausswerk.view-menu"
    }

    fn name(&self) -> &str {
        "View Menu"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register_menu_item(CameraItem {
        id: "frame-selection",
        name: "Frame Selection",
        group: "frame",
        order: 0,
        submenu: None,
        shortcut: KeyboardShortcut::new(Modifiers::NONE, Key::F),
        alt_shortcuts: &[],
        description: "Fits the selection in view, or the whole scene when nothing is selected.",
        keywords: &["zoom", "focus", "fit", "view selected"],
        camera_move: CameraMove::FrameSelection,
        // First in the selection bar, before the Edit Menu's buttons.
        bar: Some(BarButton {
            order: -10,
            ..BarButton::new(icons::FRAME_CORNERS)
        }),
    });
    registry.register_menu_item(CameraItem {
        id: "frame-scene",
        name: "Frame Scene",
        group: "frame",
        order: 10,
        submenu: None,
        shortcut: KeyboardShortcut::new(Modifiers::NONE, Key::Home),
        alt_shortcuts: &[KeyboardShortcut {
            modifiers: Modifiers::SHIFT,
            logical_key: Key::F,
        }],
        description: "Fits the whole scene in view.",
        keywords: &["zoom", "fit", "view all", "home"],
        camera_move: CameraMove::FrameScene,
        bar: None,
    });
    registry.register_menu_item(Orthographic);
    registry.register_menu_item(Toggle {
        id: "mip-splatting-filter",
        name: "Mip-Splatting Filter",
        order: 110,
        key: Key::M,
        hint: ViewSettings::MIP_FILTER_HELP,
        setting: |view| &mut view.mip_filter,
    });
    registry.register_menu_item(Toggle {
        id: "splat-rings",
        name: "Splat Rings",
        order: 120,
        key: Key::O,
        hint: ViewSettings::RINGS_HELP,
        setting: |view| &mut view.rings,
    });
    for (k, side) in (0..).zip(StandardView::ALL) {
        registry.register_menu_item(CameraItem {
            id: view_id(side),
            name: side.label(),
            group: "views",
            order: 200 + 10 * k,
            submenu: Some("Standard Views"),
            shortcut: side.shortcut(),
            alt_shortcuts: &[],
            description: looks_from(side),
            keywords: &[],
            camera_move: CameraMove::Look(side),
            bar: None,
        });
    }
}

/// The id of the item for `side`.
fn view_id(side: StandardView) -> &'static str {
    match side {
        StandardView::Front => "front",
        StandardView::Back => "back",
        StandardView::Left => "left",
        StandardView::Right => "right",
        StandardView::Top => "top",
        StandardView::Bottom => "bottom",
    }
}

/// What the item for `side` does.
fn looks_from(side: StandardView) -> &'static str {
    match side {
        StandardView::Front => "Looks at the scene from the front.",
        StandardView::Back => "Looks at the scene from the back.",
        StandardView::Left => "Looks at the scene from the left.",
        StandardView::Right => "Looks at the scene from the right.",
        StandardView::Top => "Looks at the scene from above.",
        StandardView::Bottom => "Looks at the scene from below.",
    }
}

/// Moves the camera.
struct CameraItem {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    /// Its place in the menu ([`MenuAbout::order`]).
    order: i32,
    submenu: Option<&'static str>,
    shortcut: KeyboardShortcut,
    /// More keys that do the same.
    alt_shortcuts: &'static [KeyboardShortcut],
    description: &'static str,
    /// More words the command palette finds it by.
    keywords: &'static [&'static str],
    camera_move: CameraMove,
    /// Its button in the selection bar, if it has one.
    bar: Option<BarButton<'static>>,
}

impl MenuItem for CameraItem {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: self.group,
            order: self.order,
            shortcut: Some(self.shortcut),
            alt_shortcuts: self.alt_shortcuts,
            submenu: self.submenu,
            selection_bar: self.bar,
            description: self.description,
            keywords: self.keywords,
            ..MenuAbout::new(self.id, self.name, Menu::View)
        }
    }

    /// Looking around changes nothing in the document.
    fn enabled(&self, _ctx: &EditorContext<'_>) -> bool {
        true
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        ctx.move_camera(self.camera_move);
    }
}

/// Perspective or orthographic, as a checkbox.
struct Orthographic;

impl MenuItem for Orthographic {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: "toggles",
            order: 100,
            shortcut: Some(KeyboardShortcut::new(Modifiers::NONE, Key::Num5)),
            description: "Shows the scene without perspective: things farther away aren't smaller.",
            ..MenuAbout::new("orthographic", "Orthographic", Menu::View)
        }
    }

    fn checked(&self, ctx: &EditorContext<'_>) -> Option<bool> {
        Some(ctx.camera().orthographic)
    }

    fn enabled(&self, _ctx: &EditorContext<'_>) -> bool {
        true
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        ctx.move_camera(CameraMove::ToggleProjection);
    }
}

/// Turns one of the [`ViewSettings`] on and off.
struct Toggle {
    id: &'static str,
    name: &'static str,
    /// Its place in the menu ([`MenuAbout::order`]).
    order: i32,
    key: Key,
    hint: &'static str,
    /// The setting it flips. A plain function pointer (`fn`) rather than a
    /// closure type: closures that capture nothing coerce to one, so every
    /// `Toggle` has the same type.
    setting: fn(&mut ViewSettings) -> &mut bool,
}

impl MenuItem for Toggle {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: "toggles",
            order: self.order,
            shortcut: Some(KeyboardShortcut::new(Modifiers::NONE, self.key)),
            description: self.hint,
            ..MenuAbout::new(self.id, self.name, Menu::View)
        }
    }

    fn checked(&self, ctx: &EditorContext<'_>) -> Option<bool> {
        // `checked` gets a shared context, but `setting` wants a mutable
        // one: read a copy.
        let mut view = ctx.view_settings().clone();
        Some(*(self.setting)(&mut view))
    }

    fn enabled(&self, _ctx: &EditorContext<'_>) -> bool {
        true
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let on = (self.setting)(ctx.view_settings_mut());
        *on ^= true;
    }
}
