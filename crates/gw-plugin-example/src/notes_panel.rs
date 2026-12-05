//! A panel keeping data in the document: a note on each layer (what it is,
//! what's left to clean up), saved in the project file.
//!
//! Plugin data lives in `Layer::plugin_data` (or `Document::plugin_data` for
//! the whole scene): strings by key, the key starting with the plugin's name.
//! It changes through the [`Edit::SetPluginData`] edit, so it's undoable like
//! everything else, and marks the project as having unsaved changes.

use gw_plugin_api::egui;
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::{EditorContext, Panel, PanelCategory};

/// Where the note is kept in a layer's plugin data.
pub const NOTE_KEY: &str = "example/note";

#[derive(Default)]
pub struct NotesPanel {
    /// The note being typed, and the layer it's for. Kept apart from the
    /// document until the text field is left, so typing a sentence makes
    /// one undo step rather than one per key.
    draft: Option<(usize, String)>,
}

impl Panel for NotesPanel {
    fn title(&self) -> &str {
        "Notes"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::NOTEPAD
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Scene
    }

    /// The note is the active layer's: a section of the Properties tab,
    /// with that layer's other properties, rather than a tab of its own.
    fn in_properties(&self) -> bool {
        true
    }

    // `section` keeps its default: an Information section, after the
    // built-in ones, for every layer.

    /// A dot on its row while the layer has a note.
    fn edited(&self, ctx: &EditorContext<'_>) -> bool {
        let doc = ctx.document();
        doc.layers()
            .get(doc.active_layer())
            .is_some_and(|layer| layer.plugin_data.contains_key(NOTE_KEY))
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let layer = ctx.document().active_layer();
        let Some(active) = ctx.document().layers().get(layer) else {
            return;
        };
        ui.label(format!("Note on layer “{}”", active.name));
        let saved = active
            .plugin_data
            .get(NOTE_KEY)
            .cloned()
            .unwrap_or_default();
        // A draft for another layer (the active one changed) is dropped.
        let mut text = match self.draft.take() {
            Some((l, text)) if l == layer => text,
            _ => saved,
        };
        let response = ui.add(
            egui::TextEdit::multiline(&mut text)
                .hint_text("What this layer is, what's left to do…")
                .desired_width(f32::INFINITY),
        );
        if response.lost_focus() {
            let value = (!text.is_empty()).then(|| text.clone());
            let edit = Edit::SetPluginData {
                key: NOTE_KEY.into(),
                layer: Some(layer),
                value,
            };
            ctx.edit("Edit Note", edit);
        } else if response.has_focus() {
            self.draft = Some((layer, text));
        }
    }
}
