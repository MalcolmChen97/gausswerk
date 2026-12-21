//! The Edit menu's Cut, Copy, Paste and Duplicate: the selected splats
//! copied out in world space, and the selected mesh faces with the settings
//! of their layers, pasted back as new layers.

use std::cell::RefCell;
use std::rc::Rc;

use gw_core::layer::extract_world;
use gw_core::{
    Document, Edit, Faces, Layer, LayerChange, NewLayer, SplatCloud, Splats, StateChange, faces,
};
use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{
    ClipboardCommand, EditorContext, Menu, MenuAbout, MenuItem, Registry, gw_core,
};
use gw_plugin_kit::widgets::format_count;

/// The Clipboard plugin.
pub struct ClipboardPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    ClipboardPlugin
}

impl gw_plugin_api::Plugin for ClipboardPlugin {
    fn id(&self) -> &str {
        "gausswerk.clipboard"
    }

    fn name(&self) -> &str {
        "Clipboard"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

/// Put on the system clipboard when something is copied. Pasting only uses
/// the copy while the system clipboard still holds this text, so copying
/// something else elsewhere behaves as users expect.
const CLIPBOARD_MARKER: &str = "Gausswerk selection";

const GROUP: &str = "clipboard";

/// What the four items share: the copy, and a count to number pasted
/// layers.
#[derive(Default)]
struct Clipboard {
    copied: Option<Copied>,
    pastes: usize,
}

/// A copy of the selection.
#[derive(Clone)]
struct Copied {
    /// The selected splats, in world space; `None` if none were.
    splats: Option<SplatCloud>,
    /// Per mesh layer with selected faces, the layer holding only those
    /// ([`faces::copy_selected_faces`]).
    meshes: Vec<Layer>,
}

impl Copied {
    /// The selection of `doc`; `None` if nothing is selected.
    fn of(doc: &Document) -> Option<Self> {
        let indices = doc.selected_indices();
        let splats = (!indices.is_empty()).then(|| extract_world(doc, &indices));
        let meshes = faces::copy_selected_faces(doc);
        (splats.is_some() || !meshes.is_empty()).then_some(Self { splats, meshes })
    }

    /// What it holds, as "1,234 splats and 56 faces".
    fn describe(&self) -> String {
        let faces: usize = self
            .meshes
            .iter()
            .filter_map(Layer::mesh_scene)
            .map(|s| s.stats().triangles)
            .sum();
        let count = |n: usize, what: &str| {
            let s = if n == 1 { "" } else { "s" };
            format!("{} {what}{s}", format_count(n))
        };
        let faces = (faces > 0).then(|| count(faces, "face"));
        let splats = self.splats.as_ref().map(|s| count(s.len(), "splat"));
        match (splats, faces) {
            (Some(s), Some(f)) => format!("{s} and {f}"),
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => "nothing".into(),
        }
    }
}

/// `Rc<RefCell<..>>` lets the four items own one clipboard together: `Rc`
/// shares it (each holds a pointer, and it's freed with the last), and
/// `RefCell` lends it out mutably one at a time, checked at run time rather
/// than by the borrow checker, which can't see that the items never run at
/// once. (Menu items needn't be `Send`, so the thread-safe `Arc<Mutex<..>>`
/// isn't needed.)
type Shared = Rc<RefCell<Clipboard>>;

pub(crate) fn register(registry: &mut Registry) {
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
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: GROUP,
            shortcut: (self.action == Action::Duplicate)
                .then_some(KeyboardShortcut::new(Modifiers::COMMAND, Key::D)),
            clipboard: match self.action {
                Action::Cut => Some(ClipboardCommand::Cut),
                Action::Copy => Some(ClipboardCommand::Copy),
                Action::Paste => Some(ClipboardCommand::Paste),
                Action::Duplicate => None,
            },
            description: match self.action {
                Action::Cut => "Copies the selected splats and faces, then deletes them.",
                Action::Copy => "Copies the selected splats and faces.",
                Action::Paste => "Adds the copied splats and faces as new layers.",
                Action::Duplicate => "Copies the selected splats and faces to new layers.",
            },
            why_disabled: match self.action {
                Action::Paste => Some("Copy some splats or faces first."),
                _ => Some("Select some splats or faces first."),
            }
            .unwrap_or_default(),
            order: match self.action {
                Action::Cut => 0,
                Action::Copy => 10,
                Action::Paste => 20,
                Action::Duplicate => 30,
            },
            ..match self.action {
                Action::Cut => MenuAbout::new("cut", "Cut", Menu::Edit),
                Action::Copy => MenuAbout::new("copy", "Copy", Menu::Edit),
                Action::Paste => MenuAbout::new("paste", "Paste as New Layer", Menu::Edit),
                Action::Duplicate => {
                    MenuAbout::new("duplicate", "Duplicate to New Layer", Menu::Edit)
                }
            }
        }
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        let selected = ctx.counts().selected > 0 || ctx.face_counts().selected > 0;
        match self.action {
            // Copying changes nothing, so it works while edits wait.
            Action::Copy => selected,
            Action::Cut | Action::Duplicate => ctx.can_edit() && selected,
            Action::Paste => ctx.can_edit() && self.clipboard.borrow().copied.is_some(),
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
                let delete = StateChange::Delete;
                let cut = Edit::Batch(vec![
                    Edit::SetStates {
                        splats: Splats::Selected,
                        change: delete,
                    },
                    Edit::SetFaceStates {
                        faces: Faces::Selected,
                        change: delete,
                    },
                ]);
                ctx.edit("Cut", cut);
            }
            Action::Paste => {
                // Text copied in another program since: not ours to paste.
                if ctx
                    .pasted()
                    .is_some_and(|text| !text.starts_with(CLIPBOARD_MARKER))
                {
                    return;
                }
                if let Some(copied) = clipboard.copied.clone() {
                    clipboard.pastes += 1;
                    let paste = paste(ctx.document(), "Paste", copied, clipboard.pastes);
                    ctx.edit("Paste", paste);
                }
            }
            // Doesn't replace what's on the clipboard.
            Action::Duplicate => {
                if let Some(copied) = Copied::of(ctx.document()) {
                    clipboard.pastes += 1;
                    let paste = paste(ctx.document(), "Duplicate", copied, clipboard.pastes);
                    ctx.edit("Duplicate", paste);
                }
            }
        }
    }
}

fn copy(ctx: &mut EditorContext<'_>, clipboard: &mut Clipboard) {
    let Some(copied) = Copied::of(ctx.document()) else {
        return;
    };
    let what = copied.describe();
    ctx.say(format!("Copied {what}"));
    ctx.copy_text(format!("{CLIPBOARD_MARKER} ({what})"));
    clipboard.copied = Some(copied);
}

/// `copied` as new layers, selected (the rest deselected), as one edit:
/// the splats as a layer called `"{name} {number}"`, each mesh layer's
/// faces as one called the same, or, if more than one layer is pasted,
/// after the layer they were copied from too.
fn paste(doc: &Document, name: &str, copied: Copied, number: usize) -> Edit {
    let mut parts = vec![Edit::deselect_all()];
    let pasted = format!("{name} {number}");
    let several = usize::from(copied.splats.is_some()) + copied.meshes.len() > 1;
    // Added layers go at the end of the list.
    let mut index = doc.layers().len();
    if let Some(splats) = copied.splats {
        parts.push(Edit::AddLayer {
            name: pasted.clone(),
            content: NewLayer::Splats(splats),
            settings: Vec::new(),
            select: true,
        });
        index += 1;
    }
    for layer in copied.meshes {
        let Some(scene) = layer.mesh_scene().cloned() else {
            continue;
        };
        parts.push(Edit::AddLayer {
            name: if several {
                format!("{pasted} ({})", layer.name)
            } else {
                pasted.clone()
            },
            content: NewLayer::Mesh(scene),
            settings: LayerChange::settings_of(&layer),
            select: true,
        });
        // The plugins' data about the layer comes along.
        parts.extend(
            layer
                .plugin_data
                .into_iter()
                .map(|(key, value)| Edit::SetPluginData {
                    key,
                    layer: Some(index),
                    value: Some(value),
                }),
        );
        index += 1;
    }
    Edit::Batch(parts)
}
