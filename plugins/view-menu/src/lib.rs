//! The View menu's camera moves and toggles, built into the app as a
//! sandboxed plugin, with their keys (as in Blender): F frames the selection
//! (or the scene when nothing is selected), Home and Shift+F the scene, 5
//! switches the projection, 1 / 3 / 7 look from the front, right and top (with
//! Ctrl the opposite side), M and O toggle the Mip-Splatting filter and splat
//! rings. They only change how the scene is shown, so they work while a job
//! runs too.
//!
//! `cargo xtask sync` builds it into `crates/gausswerk/plugins/`, where the
//! app embeds it from (the pre-commit hook runs it when its files change).

use gausswerk_plugin::app_control::{move_camera, set_view_setting, view_setting};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::names::{camera_move, menu, view_setting as setting};
use gausswerk_plugin::prelude::*;

gausswerk_plugin::manifest!("gausswerk.json");

struct ViewMenu;

/// What an item does.
#[derive(Clone, Copy)]
enum Does {
    /// A move of the camera, by name.
    Move(&'static str),
    /// Turns a setting of the view on or off, which its check mark shows.
    Toggle(&'static str),
}

struct Item {
    id: &'static str,
    name: &'static str,
    menu: &'static str,
    group: &'static str,
    order: i32,
    keys: &'static [&'static str],
    description: &'static str,
    /// More words the command palette finds it by.
    keywords: &'static [&'static str],
    does: Does,
}

const ITEMS: [Item; 11] = [
    Item {
        id: FRAME_SELECTION,
        name: "Frame Selection",
        menu: menu::VIEW,
        group: "frame",
        order: 0,
        keys: &["f"],
        description: "Fits the selection in view, or the whole scene when nothing is selected.",
        keywords: &["zoom", "focus", "fit", "view selected"],
        does: Does::Move(camera_move::FRAME_SELECTION),
    },
    Item {
        id: "frame-scene",
        name: "Frame Scene",
        menu: menu::VIEW,
        group: "frame",
        order: 10,
        keys: &["home", "shift+f"],
        description: "Fits the whole scene in view.",
        keywords: &["zoom", "fit", "view all", "home"],
        does: Does::Move(camera_move::FRAME_SCENE),
    },
    toggle(
        ("orthographic", "Orthographic"),
        (100, &["5"]),
        "Shows the scene without perspective: things farther away aren't smaller.",
        setting::VIEW_ORTHOGRAPHIC,
    ),
    // Their descriptions are the view bar's tooltips, which a test of the
    // app's compares.
    toggle(
        ("mip-splatting-filter", "Mip-Splatting Filter"),
        (110, &["m"]),
        "For scenes trained with Mip-Splatting or gsplat's antialiased mode. Standard 3DGS \
         scenes look thin and faint with it on.",
        setting::VIEW_MIP_FILTER,
    ),
    toggle(
        ("splat-rings", "Splat Rings"),
        (120, &["o"]),
        "Draws a ring at the edge of every splat, faint ones too: shows where splats reach, \
         e.g. those poking through a roof.",
        setting::VIEW_RINGS,
    ),
    // Each side, then its opposite, on the same key with Ctrl.
    side(
        ("front", "Front"),
        (200, &["1"]),
        "Looks at the scene from the front.",
        camera_move::LOOK_FRONT,
    ),
    side(
        ("back", "Back"),
        (210, &["ctrl+1"]),
        "Looks at the scene from the back.",
        camera_move::LOOK_BACK,
    ),
    side(
        ("right", "Right"),
        (220, &["3"]),
        "Looks at the scene from the right.",
        camera_move::LOOK_RIGHT,
    ),
    side(
        ("left", "Left"),
        (230, &["ctrl+3"]),
        "Looks at the scene from the left.",
        camera_move::LOOK_LEFT,
    ),
    side(
        ("top", "Top"),
        (240, &["7"]),
        "Looks at the scene from above.",
        camera_move::LOOK_TOP,
    ),
    side(
        ("bottom", "Bottom"),
        (250, &["ctrl+7"]),
        "Looks at the scene from below.",
        camera_move::LOOK_BOTTOM,
    ),
];

const FRAME_SELECTION: &str = "frame-selection";

/// The item (its id and name, its order and keys) that turns `setting` on and
/// off.
const fn toggle(
    (id, name): (&'static str, &'static str),
    (order, keys): (i32, &'static [&'static str]),
    description: &'static str,
    setting: &'static str,
) -> Item {
    Item {
        id,
        name,
        menu: menu::VIEW,
        group: "toggles",
        order,
        keys,
        description,
        keywords: &[],
        does: Does::Toggle(setting),
    }
}

/// As [`toggle`], for the item that looks from a side by `camera_move`.
const fn side(
    (id, name): (&'static str, &'static str),
    (order, keys): (i32, &'static [&'static str]),
    description: &'static str,
    camera_move: &'static str,
) -> Item {
    Item {
        id,
        name,
        menu: menu::VIEW_STANDARD_VIEWS,
        group: "views",
        order,
        keys,
        description,
        keywords: &[],
        does: Does::Move(camera_move),
    }
}

impl Plugin for ViewMenu {
    fn register(app: &Registrar) -> Result<(), String> {
        for item in &ITEMS {
            let handle = app.add_menu_item(item.id, item.name, item.menu)?;
            handle.set_description(item.description);
            handle.set_group(item.group)?;
            handle.set_order(item.order)?;
            handle.set_view_only()?;
            for keys in item.keys {
                handle.add_shortcut(keys)?;
            }
            let keywords: Vec<String> = item.keywords.iter().map(|&k| k.into()).collect();
            handle.set_keywords(&keywords)?;
            if let Does::Toggle(setting) = item.does {
                handle.set_checked_by(setting)?;
            }
            if item.id == FRAME_SELECTION {
                handle.set_icon(names::icon::FRAME_CORNERS)?;
                // First, before the Edit Menu's buttons.
                handle.set_selection_bar("", -10)?;
            }
        }
        Ok(())
    }

    fn run_menu_item(id: String, _doc: &Document) -> Result<(), String> {
        let item = ITEMS.iter().find(|item| item.id == id);
        match item.ok_or_else(|| format!("no menu item {id}"))?.does {
            Does::Move(camera_move) => move_camera(camera_move),
            Does::Toggle(setting) => {
                let on = matches!(view_setting(setting), Some(SettingValue::Flag(true)));
                set_view_setting(setting, &SettingValue::Flag(!on))
            }
        }
    }
}

gausswerk_plugin::export!(ViewMenu);
