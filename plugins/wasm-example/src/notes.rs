//! The Layer Note section: a line of text about a layer, kept in its
//! plugin data, under the active layer's other sections. Its closed row
//! shows the note (`sections.row`), with the dot of a section changed from
//! its default, and Reset takes the note away (`sections.reset`).

use gausswerk_plugin::editing::set_plugin_data;
use gausswerk_plugin::prelude::*;

pub const ID: &str = "note";

/// Where the note is kept in a layer's plugin data.
const KEY: &str = "wasm-example/note";

/// The longest summary shown, in characters.
const SHORT: usize = 24;

pub fn register(app: &Registrar) -> Result<(), String> {
    let applies_to = [names::applies_to::SPLAT_LAYER, names::applies_to::MESH_LAYER];
    let applies_to = applies_to.map(String::from);
    app.add_panel(ID, "Layer Note")?
        .set_section(names::section_group::INFORMATION, &applies_to, 50)
}

/// The active layer's note, if it has one.
fn note(doc: &Document) -> Option<String> {
    doc.plugin_data(KEY, Some(doc.active_layer()))
        .filter(|note| !note.is_empty())
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let field = ui.text_input("note", "Note", &note(doc).unwrap_or_default());
    field.set_hint("A line about this layer, kept in the project.");
    Ok(())
}

/// Keeps the note once the user leaves the field: one undoable edit.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let (Some(text), true) = (event.text(), event.done()) else {
        return Ok(());
    };
    let text = text.trim();
    if note(doc).as_deref().unwrap_or_default() == text {
        return Ok(());
    }
    let value = (!text.is_empty()).then_some(text);
    set_plugin_data(KEY, Some(doc.active_layer()), value, "Layer Note")
}

pub fn row(row: &SectionRow, doc: &Document) -> Result<(), String> {
    let Some(note) = note(doc) else {
        return Ok(());
    };
    let short: String = note.chars().take(SHORT).collect();
    let more = if note.chars().count() > SHORT { "…" } else { "" };
    row.set_summary(&format!("{short}{more}"));
    row.set_edited(true);
    row.set_resettable(true);
    Ok(())
}

pub fn reset(doc: &Document) -> Result<(), String> {
    set_plugin_data(KEY, Some(doc.active_layer()), None, "Reset Layer Note")
}
