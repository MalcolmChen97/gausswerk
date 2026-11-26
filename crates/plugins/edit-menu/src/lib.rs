//! The Edit menu's selection, deletion, hiding and locking commands, with
//! their shortcuts (as in Blender). Each acts on the selected splats and
//! mesh faces both, as one undo step.

use gw_core::faces::{self, FaceChange};
use gw_core::{Batch, ClearFlag, Command, Document, FlagSelected, SelectionChange, boxed};
use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{BarButton, EditorContext, Menu, MenuItem, Registry, gw_core, icons};

/// The Edit Menu plugin.
pub struct EditMenuPlugin;

impl gw_plugin_api::Plugin for EditMenuPlugin {
    fn name(&self) -> &str {
        "Edit Menu"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

/// A menu item that runs one document edit.
struct EditCommand {
    name: &'static str,
    group: &'static str,
    shortcut: Option<KeyboardShortcut>,
    /// More keys for it: see [`MenuItem::alt_shortcuts`].
    alt_shortcuts: &'static [KeyboardShortcut],
    hint: Option<&'static str>,
    disabled_hint: Option<&'static str>,
    /// Its button in the selection bar, if it has one.
    bar: Option<BarButton<'static>>,
    /// Whether there's anything to act on (besides the document being
    /// editable).
    applies: fn(&EditorContext<'_>) -> bool,
    edit: fn(&Document) -> Option<Box<dyn Command>>,
}

impl MenuItem for EditCommand {
    fn name(&self) -> &str {
        self.name
    }

    fn menu(&self) -> Menu {
        Menu::Edit
    }

    fn group(&self) -> &str {
        self.group
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        self.shortcut
    }

    fn alt_shortcuts(&self) -> &[KeyboardShortcut] {
        self.alt_shortcuts
    }

    fn hint(&self) -> Option<&str> {
        self.hint
    }

    fn selection_bar(&self) -> Option<BarButton<'_>> {
        self.bar
    }

    fn disabled_hint(&self) -> Option<&str> {
        self.disabled_hint
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && (self.applies)(ctx)
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(command) = (self.edit)(ctx.document()) {
            ctx.execute(command);
        }
    }
}

fn always(_: &EditorContext<'_>) -> bool {
    true
}

fn has_selection(ctx: &EditorContext<'_>) -> bool {
    ctx.counts().selected > 0 || ctx.face_counts().selected > 0
}

fn shortcut(modifiers: Modifiers, key: Key) -> Option<KeyboardShortcut> {
    Some(KeyboardShortcut::new(modifiers, key))
}

/// Registers the commands, a menu group at a time, in the menu's order.
pub(crate) fn register(registry: &mut Registry) {
    register_select(registry);
    register_delete(registry);
    register_hide(registry);
    register_lock(registry);
}

/// A menu item running `edit` in menu group `group`, enabled where
/// `applies`.
fn edit(
    name: &'static str,
    group: &'static str,
    shortcut: Option<KeyboardShortcut>,
    applies: fn(&EditorContext<'_>) -> bool,
    edit: fn(&Document) -> Option<Box<dyn Command>>,
) -> EditCommand {
    EditCommand {
        name,
        group,
        shortcut,
        alt_shortcuts: &[],
        hint: None,
        disabled_hint: None,
        bar: None,
        applies,
        edit,
    }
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
        "Select All",
        select,
        shortcut(Modifiers::COMMAND, Key::A),
        always,
        |doc| {
            Batch::of(
                "Select All",
                [
                    boxed(SelectionChange::select_all(doc)),
                    boxed(FaceChange::select_all(doc)),
                ],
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
            "Select None",
            select,
            shortcut(Modifiers::COMMAND | Modifiers::SHIFT, Key::A),
            always,
            |doc| {
                Batch::of(
                    "Select None",
                    [
                        boxed(SelectionChange::select_none(doc)),
                        boxed(FaceChange::select_none(doc)),
                    ],
                )
            },
        )
    });
    registry.register_menu_item(EditCommand {
        bar: bar(icons::SELECTION_INVERSE, "", -2),
        ..edit(
            "Invert Selection",
            select,
            shortcut(Modifiers::COMMAND, Key::I),
            always,
            |doc| {
                Batch::of(
                    "Invert Selection",
                    [
                        boxed(SelectionChange::invert(doc)),
                        boxed(FaceChange::invert(doc)),
                    ],
                )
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
            "Delete Selected",
            delete,
            shortcut(Modifiers::NONE, Key::Delete),
            has_selection,
            |doc| {
                Batch::of(
                    "Delete",
                    [
                        boxed(FlagSelected::delete(doc)),
                        boxed(faces::delete_selected_faces(doc)),
                    ],
                )
            },
        )
    });
    registry.register_menu_item(EditCommand {
        hint: Some("Moves the selected mesh faces to a new layer of their own"),
        disabled_hint: Some("Select some mesh faces first."),
        ..edit(
            "Split Off Selected Faces",
            delete,
            None,
            |ctx| ctx.face_counts().selected > 0,
            |doc| boxed(faces::split_off_selected_faces(doc)),
        )
    });
}

fn register_hide(registry: &mut Registry) {
    let hide = "hide";
    registry.register_menu_item(EditCommand {
        bar: bar(icons::EYE_SLASH, "Hide", -5),
        ..edit(
            "Hide Selected",
            hide,
            shortcut(Modifiers::NONE, Key::H),
            has_selection,
            |doc| {
                Batch::of(
                    "Hide",
                    [
                        boxed(FlagSelected::hide(doc)),
                        boxed(faces::hide_selected_faces(doc)),
                    ],
                )
            },
        )
    });
    registry.register_menu_item(edit(
        "Hide Unselected",
        hide,
        shortcut(Modifiers::SHIFT, Key::H),
        always,
        |doc| {
            Batch::of(
                "Hide Unselected",
                [
                    boxed(FlagSelected::hide_unselected(doc)),
                    boxed(faces::hide_unselected_faces(doc)),
                ],
            )
        },
    ));
    registry.register_menu_item(edit(
        "Unhide All",
        hide,
        shortcut(Modifiers::ALT, Key::H),
        |ctx| ctx.counts().hidden + ctx.face_counts().hidden > 0,
        |doc| {
            Batch::of(
                "Unhide All",
                [
                    boxed(ClearFlag::unhide_all(doc)),
                    boxed(faces::unhide_all_faces(doc)),
                ],
            )
        },
    ));
}

fn register_lock(registry: &mut Registry) {
    let lock = "lock";
    registry.register_menu_item(EditCommand {
        bar: bar(icons::LOCK_SIMPLE, "Lock", -4),
        ..edit(
            "Lock Selected",
            lock,
            shortcut(Modifiers::NONE, Key::L),
            has_selection,
            |doc| {
                Batch::of(
                    "Lock",
                    [
                        boxed(FlagSelected::lock(doc)),
                        boxed(faces::lock_selected_faces(doc)),
                    ],
                )
            },
        )
    });
    registry.register_menu_item(edit(
        "Unlock All",
        lock,
        shortcut(Modifiers::ALT, Key::L),
        |ctx| ctx.counts().locked + ctx.face_counts().locked > 0,
        |doc| {
            Batch::of(
                "Unlock All",
                [
                    boxed(ClearFlag::unlock_all(doc)),
                    boxed(faces::unlock_all_faces(doc)),
                ],
            )
        },
    ));
}
