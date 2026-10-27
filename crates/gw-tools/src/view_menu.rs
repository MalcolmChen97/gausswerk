//! The View menu's camera moves and render toggles, with their keys (as in
//! Blender): F frames the scene, 5 switches the projection, 1 / 3 / 7 look
//! from the front, right and top (with Ctrl the opposite side), M and O
//! toggle the Mip-Splatting filter and splat rings.

use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{
    CameraMove, EditorContext, Menu, MenuItem, Registry, StandardView, ViewSettings,
};

pub const MIP_FILTER_HELP: &str = "For scenes trained with Mip-Splatting or gsplat's antialiased \
                                   mode. Standard 3DGS scenes look thin and faint with it on.";

pub const RINGS_HELP: &str = "Draw a ring at the edge of every splat, faint ones too: shows \
                              where splats reach, e.g. those poking through a roof.";

/// The standard views and their keys (top row or numpad).
pub const STANDARD_VIEWS: [(StandardView, KeyboardShortcut); 6] = [
    (
        StandardView::Front,
        KeyboardShortcut::new(Modifiers::NONE, Key::Num1),
    ),
    (
        StandardView::Back,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num1),
    ),
    (
        StandardView::Right,
        KeyboardShortcut::new(Modifiers::NONE, Key::Num3),
    ),
    (
        StandardView::Left,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num3),
    ),
    (
        StandardView::Top,
        KeyboardShortcut::new(Modifiers::NONE, Key::Num7),
    ),
    (
        StandardView::Bottom,
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num7),
    ),
];

pub fn register(registry: &mut Registry) {
    registry.register_menu_item(CameraItem {
        name: "Frame Scene",
        group: "frame",
        submenu: None,
        shortcut: KeyboardShortcut::new(Modifiers::NONE, Key::F),
        camera_move: CameraMove::FrameScene,
    });
    registry.register_menu_item(Orthographic);
    registry.register_menu_item(Toggle {
        name: "Mip-Splatting Filter",
        key: Key::M,
        hint: MIP_FILTER_HELP,
        setting: |view| &mut view.mip_filter,
    });
    registry.register_menu_item(Toggle {
        name: "Splat Rings",
        key: Key::O,
        hint: RINGS_HELP,
        setting: |view| &mut view.rings,
    });
    for (side, shortcut) in STANDARD_VIEWS {
        registry.register_menu_item(CameraItem {
            name: side.label(),
            group: "views",
            submenu: Some("Standard Views"),
            shortcut,
            camera_move: CameraMove::Look(side),
        });
    }
}

/// Moves the camera.
struct CameraItem {
    name: &'static str,
    group: &'static str,
    submenu: Option<&'static str>,
    shortcut: KeyboardShortcut,
    camera_move: CameraMove,
}

impl MenuItem for CameraItem {
    fn name(&self) -> &str {
        self.name
    }

    fn menu(&self) -> Menu {
        Menu::View
    }

    fn group(&self) -> &str {
        self.group
    }

    fn submenu(&self) -> Option<&str> {
        self.submenu
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        Some(self.shortcut)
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
    fn name(&self) -> &str {
        "Orthographic"
    }

    fn menu(&self) -> Menu {
        Menu::View
    }

    fn group(&self) -> &str {
        "toggles"
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        Some(KeyboardShortcut::new(Modifiers::NONE, Key::Num5))
    }

    fn hint(&self) -> Option<&str> {
        Some("Off: perspective.")
    }

    fn checked(&self, ctx: &EditorContext<'_>) -> Option<bool> {
        Some(ctx.camera.orthographic)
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
    name: &'static str,
    key: Key,
    hint: &'static str,
    /// The setting it flips. A plain function pointer (`fn`) rather than a
    /// closure type: closures that capture nothing coerce to one, so every
    /// `Toggle` has the same type.
    setting: fn(&mut ViewSettings) -> &mut bool,
}

impl MenuItem for Toggle {
    fn name(&self) -> &str {
        self.name
    }

    fn menu(&self) -> Menu {
        Menu::View
    }

    fn group(&self) -> &str {
        "toggles"
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        Some(KeyboardShortcut::new(Modifiers::NONE, self.key))
    }

    fn hint(&self) -> Option<&str> {
        Some(self.hint)
    }

    fn checked(&self, ctx: &EditorContext<'_>) -> Option<bool> {
        // `checked` gets a shared context, but `setting` wants a mutable
        // one: read a copy.
        let mut view = ctx.view_settings.clone();
        Some(*(self.setting)(&mut view))
    }

    fn enabled(&self, _ctx: &EditorContext<'_>) -> bool {
        true
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let on = (self.setting)(ctx.view_settings);
        *on ^= true;
    }
}
