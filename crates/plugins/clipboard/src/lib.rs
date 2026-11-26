//! The Edit menu's Cut, Copy, Paste and Duplicate: the selected splats
//! copied out in world space, and pasted back as a new layer.

use std::cell::RefCell;
use std::rc::Rc;

use gw_core::layer::extract_world;
use gw_core::{
    AddLayer, Batch, Command, Document, FlagSelected, Layer, SelectionChange, SplatCloud,
};
use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{ClipboardCommand, EditorContext, Menu, MenuItem, Registry, gw_core};
use gw_plugin_kit::widgets::format_count;

/// The Clipboard plugin.
pub struct ClipboardPlugin;

impl gw_plugin_api::Plugin for ClipboardPlugin {
    fn name(&self) -> &str {
        "Clipboard"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

/// Put on the system clipboard when splats are copied. Pasting only uses the
/// copied splats while the system clipboard still holds this text, so copying
/// something else elsewhere behaves as users expect.
const CLIPBOARD_MARKER: &str = "Gausswerk splats";

const GROUP: &str = "clipboard";

/// What the four items share: the copied splats, and a count to number
/// pasted layers.
#[derive(Default)]
struct Clipboard {
    /// In world space.
    splats: Option<SplatCloud>,
    pastes: usize,
}

/// `Rc<RefCell<..>>` lets the four items own one clipboard together: `Rc`
/// shares it (each holds a pointer, and it's freed with the last), and
/// `RefCell` lends it out mutably one at a time, checked at run time rather
/// than by the borrow checker, which can't see that the items never run at
/// once. (Menu items needn't be `Send`, so the thread-safe `Arc<Mutex<..>>`
/// isn't needed.)
type Shared = Rc<RefCell<Clipboard>>;

pub fn register(registry: &mut Registry) {
    let clipboard = Shared::default();
    for action in [Action::Cut, Action::Copy, Action::Paste, Action::Duplicate] {
        registry.register_menu_item(ClipboardItem {
            action,
            clipboard: Rc::clone(&clipboard),
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Cut,
    Copy,
    Paste,
    Duplicate,
}

struct ClipboardItem {
    action: Action,
    clipboard: Shared,
}

impl MenuItem for ClipboardItem {
    fn name(&self) -> &str {
        match self.action {
            Action::Cut => "Cut",
            Action::Copy => "Copy",
            Action::Paste => "Paste as New Layer",
            Action::Duplicate => "Duplicate to New Layer",
        }
    }

    fn menu(&self) -> Menu {
        Menu::Edit
    }

    fn group(&self) -> &str {
        GROUP
    }

    fn clipboard(&self) -> Option<ClipboardCommand> {
        match self.action {
            Action::Cut => Some(ClipboardCommand::Cut),
            Action::Copy => Some(ClipboardCommand::Copy),
            Action::Paste => Some(ClipboardCommand::Paste),
            Action::Duplicate => None,
        }
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        (self.action == Action::Duplicate)
            .then_some(KeyboardShortcut::new(Modifiers::COMMAND, Key::D))
    }

    fn disabled_hint(&self) -> Option<&str> {
        match self.action {
            Action::Paste => Some("Copy some splats first"),
            _ => Some("Select some splats first"),
        }
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        let selected = ctx.counts().selected > 0;
        match self.action {
            // Copying changes nothing, so it works while edits wait.
            Action::Copy => selected,
            Action::Cut | Action::Duplicate => ctx.can_edit() && selected,
            Action::Paste => ctx.can_edit() && self.clipboard.borrow().splats.is_some(),
        }
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        // `borrow_mut` hands out the shared clipboard; the guard returns it
        // at the end of this function.
        let mut clipboard = self.clipboard.borrow_mut();
        match self.action {
            Action::Copy => copy(ctx, &mut clipboard),
            Action::Cut => {
                copy(ctx, &mut clipboard);
                if let Some(delete) = FlagSelected::delete(ctx.document()) {
                    // Named "Cut" in the history.
                    ctx.execute(Batch {
                        name: "Cut".into(),
                        commands: vec![Box::new(delete)],
                    });
                }
            }
            Action::Paste => {
                // Text copied in another program since: not ours to paste.
                if ctx
                    .pasted()
                    .is_some_and(|text| !text.starts_with(CLIPBOARD_MARKER))
                {
                    return;
                }
                if let Some(splats) = clipboard.splats.clone() {
                    clipboard.pastes += 1;
                    let paste = paste(ctx.document(), "Paste", splats, clipboard.pastes);
                    ctx.execute(paste);
                }
            }
            // Doesn't replace what's on the clipboard.
            Action::Duplicate => {
                let indices = ctx.document().selected_indices();
                if !indices.is_empty() {
                    let splats = extract_world(ctx.document(), &indices);
                    clipboard.pastes += 1;
                    let paste = paste(ctx.document(), "Duplicate", splats, clipboard.pastes);
                    ctx.execute(paste);
                }
            }
        }
    }
}

fn copy(ctx: &mut EditorContext<'_>, clipboard: &mut Clipboard) {
    let indices = ctx.document().selected_indices();
    if indices.is_empty() {
        return;
    }
    let copied = extract_world(ctx.document(), &indices);
    ctx.set_status(format!("Copied {} splats", format_count(copied.len())));
    ctx.copy_text(format!("{CLIPBOARD_MARKER} ({})", copied.len()));
    clipboard.splats = Some(copied);
}

/// `splats` as a new, selected layer (the rest deselected), as one undo
/// step named `name`; the layer is called `"{name} {number}"`.
fn paste(doc: &Document, name: &str, splats: SplatCloud, number: usize) -> Batch {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    if let Some(deselect) = SelectionChange::select_none(doc) {
        commands.push(Box::new(deselect));
    }
    let layer = Layer::new(format!("{name} {number}"));
    commands.push(Box::new(AddLayer::new(name, splats, layer, true)));
    Batch {
        name: name.into(),
        commands,
    }
}
