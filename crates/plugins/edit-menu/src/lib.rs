//! The Edit menu's selection, deletion, hiding and locking commands, with
//! their shortcuts (as in Blender). Each acts on the selected splats and
//! mesh faces both, as one undo step; those that act on more than the
//! selection, on the active layer's (`Splats::All` and `Unselected` are
//! its).

use gw_core::faces::FaceFlag;
use gw_core::{Edit, Faces, SelectionMode, SplatState, Splats, StateChange};
use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{
    BarButton, EditorContext, Menu, MenuAbout, MenuItem, Registry, gw_core, icons,
};

/// The Edit Menu plugin.
pub struct EditMenuPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    EditMenuPlugin
}

impl gw_plugin_api::Plugin for EditMenuPlugin {
    fn id(&self) -> &str {
        "gausswerk.edit-menu"
    }

    fn name(&self) -> &str {
        "Edit Menu"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

/// A menu item that runs one document edit.
struct EditCommand {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    /// Its place in the menu ([`MenuAbout::order`]).
    order: i32,
    shortcut: Option<KeyboardShortcut>,
    /// More keys for it: see [`MenuAbout::alt_shortcuts`].
    alt_shortcuts: &'static [KeyboardShortcut],
    description: &'static str,
    disabled_hint: Option<&'static str>,
    /// Its button in the selection bar, if it has one.
    bar: Option<BarButton<'static>>,
    /// Whether there's anything to act on (besides the document being
    /// editable).
    applies: fn(&EditorContext<'_>) -> bool,
    /// The edit, and its name in the history.
    edit: fn() -> (&'static str, Edit),
}

impl MenuItem for EditCommand {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: self.group,
            order: self.order,
            shortcut: self.shortcut,
            alt_shortcuts: self.alt_shortcuts,
            selection_bar: self.bar,
            description: self.description,
            why_disabled: self.disabled_hint.unwrap_or_default(),
            ..MenuAbout::new(self.id, self.name, Menu::Edit)
        }
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && (self.applies)(ctx)
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let (name, edit) = (self.edit)();
        ctx.edit(name, edit);
    }
}

fn always(_: &EditorContext<'_>) -> bool {
    true
}

fn has_selection(ctx: &EditorContext<'_>) -> bool {
    ctx.counts().selected > 0 || ctx.face_counts().selected > 0
}

fn has_hidden(ctx: &EditorContext<'_>) -> bool {
    let (splats, faces) = (ctx.counts().hidden, ctx.face_counts().hidden);
    active_layer_has(ctx, splats, faces, SplatState::is_hidden, FaceFlag::Hidden)
}

fn has_locked(ctx: &EditorContext<'_>) -> bool {
    let (splats, faces) = (ctx.counts().locked, ctx.face_counts().locked);
    active_layer_has(ctx, splats, faces, SplatState::is_locked, FaceFlag::Locked)
}

/// Whether the active layer has splats (`splat_has`) or faces (`flag`)
/// that are hidden or locked, given how many the whole document has. Asked
/// only while a menu or the palette lists the item, or its key is pressed:
/// the document's counts rule most cases out at once, and the look through
/// the splats stops at the first one.
fn active_layer_has(
    ctx: &EditorContext<'_>,
    splats: usize,
    faces: usize,
    splat_has: fn(SplatState) -> bool,
    flag: FaceFlag,
) -> bool {
    let doc = ctx.document();
    let active = doc.active_layer();
    let splat = || {
        doc.states()
            .iter()
            .zip(doc.layer_of())
            .any(|(&s, &l)| usize::from(l) == active && splat_has(s) && !s.is_deleted())
    };
    let face = || {
        doc.flagged_faces(flag)
            .iter()
            .any(|(p, bits)| p.key.layer == active && bits.count() > 0)
    };
    (splats > 0 && splat()) || (faces > 0 && face())
}

fn shortcut(modifiers: Modifiers, key: Key) -> Option<KeyboardShortcut> {
    Some(KeyboardShortcut::new(modifiers, key))
}

/// Registers the commands, a menu group at a time.
pub(crate) fn register(registry: &mut Registry) {
    register_select(registry);
    register_delete(registry);
    register_hide(registry);
    register_lock(registry);
}

/// A menu item running `edit`, at `order` in menu group `group`,
/// enabled where `applies`.
fn edit(
    (id, name): (&'static str, &'static str),
    description: &'static str,
    order: i32,
    group: &'static str,
    shortcut: Option<KeyboardShortcut>,
    applies: fn(&EditorContext<'_>) -> bool,
    edit: fn() -> (&'static str, Edit),
) -> EditCommand {
    EditCommand {
        id,
        name,
        description,
        order,
        group,
        shortcut,
        alt_shortcuts: &[],
        disabled_hint: None,
        bar: None,
        applies,
        edit,
    }
}

/// Selects `splats` and `faces`, combined with what's selected by `mode`.
fn select_both(splats: Splats, faces: Faces, mode: SelectionMode) -> Edit {
    Edit::Batch(vec![
        Edit::Select { splats, mode },
        Edit::SelectFaces { faces, mode },
    ])
}

/// Changes the states of `splats` and `faces`.
fn states_of(splats: Splats, faces: Faces, change: StateChange) -> Edit {
    Edit::Batch(vec![
        Edit::SetStates { splats, change },
        Edit::SetFaceStates { faces, change },
    ])
}

/// A selection bar button. They come in this order, before other plugins'
/// (order 0): hide, lock and delete, then invert and select none.
fn bar(icon: &'static str, label: &'static str, order: i32) -> Option<BarButton<'static>> {
    Some(BarButton {
        label,
        order,
        ..BarButton::new(icon)
    })
}

fn register_select(registry: &mut Registry) {
    let select = "select";
    registry.register_menu_item(edit(
        ("select-all", "Select All"),
        "Selects every splat and face of the active layer.",
        100,
        select,
        shortcut(Modifiers::COMMAND, Key::A),
        always,
        || {
            (
                "Select All",
                select_both(Splats::All, Faces::All, SelectionMode::Set),
            )
        },
    ));
    registry.register_menu_item(EditCommand {
        // Blender's, next to Alt+H and Alt+L. (Ctrl+D, Photoshop's, duplicates.)
        alt_shortcuts: &[KeyboardShortcut {
            modifiers: Modifiers::ALT,
            logical_key: Key::A,
        }],
        bar: bar(icons::X, "", -1),
        ..edit(
            ("select-none", "Select None"),
            "Deselects everything.",
            110,
            select,
            shortcut(Modifiers::COMMAND | Modifiers::SHIFT, Key::A),
            always,
            || ("Select None", Edit::deselect_all()),
        )
    });
    registry.register_menu_item(EditCommand {
        bar: bar(icons::SELECTION_INVERSE, "", -2),
        ..edit(
            ("invert-selection", "Invert Selection"),
            "Selects what isn't selected in the active layer, in place of what is.",
            120,
            select,
            shortcut(Modifiers::COMMAND, Key::I),
            always,
            || {
                let inverted =
                    select_both(Splats::Unselected, Faces::Unselected, SelectionMode::Set);
                ("Invert Selection", inverted)
            },
        )
    });
}

fn register_delete(registry: &mut Registry) {
    let delete = "delete";
    registry.register_menu_item(EditCommand {
        // What a Mac's delete key sends.
        alt_shortcuts: &[KeyboardShortcut {
            modifiers: Modifiers::NONE,
            logical_key: Key::Backspace,
        }],
        bar: bar(icons::TRASH, "Delete", -3),
        ..edit(
            ("delete-selected", "Delete Selected"),
            "Deletes the selected splats and faces.",
            200,
            delete,
            shortcut(Modifiers::NONE, Key::Delete),
            has_selection,
            || {
                (
                    "Delete",
                    states_of(Splats::Selected, Faces::Selected, StateChange::Delete),
                )
            },
        )
    });
    registry.register_menu_item(EditCommand {
        disabled_hint: Some("Select some mesh faces first."),
        ..edit(
            ("split-off-selected-faces", "Split Off Selected Faces"),
            "Moves the selected mesh faces to a new layer of their own.",
            210,
            delete,
            None,
            |ctx| ctx.face_counts().selected > 0,
            || {
                let faces = Faces::Selected;
                ("Split Off Selected Faces", Edit::SplitOffFaces { faces })
            },
        )
    });
}

fn register_hide(registry: &mut Registry) {
    let hide = "hide";
    registry.register_menu_item(EditCommand {
        bar: bar(icons::EYE_SLASH, "Hide", -5),
        ..edit(
            ("hide-selected", "Hide Selected"),
            "Hides the selected splats and faces.",
            300,
            hide,
            shortcut(Modifiers::NONE, Key::H),
            has_selection,
            || {
                (
                    "Hide",
                    states_of(Splats::Selected, Faces::Selected, StateChange::Hide),
                )
            },
        )
    });
    registry.register_menu_item(EditCommand {
        ..edit(
            ("hide-unselected", "Hide Unselected"),
            "Hides the active layer's splats and faces that aren't selected.",
            310,
            hide,
            shortcut(Modifiers::SHIFT, Key::H),
            always,
            || {
                let hide = states_of(Splats::Unselected, Faces::Unselected, StateChange::Hide);
                ("Hide Unselected", hide)
            },
        )
    });
    registry.register_menu_item(EditCommand {
        disabled_hint: Some("Nothing in the active layer is hidden."),
        ..edit(
            ("unhide-all", "Unhide All"),
            "Shows the active layer's hidden splats and faces again.",
            320,
            hide,
            shortcut(Modifiers::ALT, Key::H),
            has_hidden,
            || {
                (
                    "Unhide All",
                    states_of(Splats::All, Faces::All, StateChange::Unhide),
                )
            },
        )
    });
}

fn register_lock(registry: &mut Registry) {
    let lock = "lock";
    registry.register_menu_item(EditCommand {
        bar: bar(icons::LOCK_SIMPLE, "Lock", -4),
        ..edit(
            ("lock-selected", "Lock Selected"),
            "Locks the selected splats and faces, so that they can't be selected or changed.",
            400,
            lock,
            shortcut(Modifiers::NONE, Key::L),
            has_selection,
            || {
                (
                    "Lock",
                    states_of(Splats::Selected, Faces::Selected, StateChange::Lock),
                )
            },
        )
    });
    registry.register_menu_item(EditCommand {
        disabled_hint: Some("Nothing in the active layer is locked."),
        ..edit(
            ("unlock-all", "Unlock All"),
            "Unlocks the active layer's locked splats and faces.",
            410,
            lock,
            shortcut(Modifiers::ALT, Key::L),
            has_locked,
            || {
                (
                    "Unlock All",
                    states_of(Splats::All, Faces::All, StateChange::Unlock),
                )
            },
        )
    });
}
