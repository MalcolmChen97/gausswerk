//! The Layer Note section: a line of text about a layer, kept in its
//! plugin data, under the active layer's other sections. Its closed row
//! shows the note (`sections.row`), with the dot of a section changed from
//! its default, and Reset takes the note away (`sections.reset`). The note
//! is shown in the scene, pinned where its handle is dragged
//! (`sections.handle-moved`), unless the switch on the section's row
//! (`section-row.add-switch`) is off. A link leads to the layers (`ui.link`).

use std::cell::{Cell, RefCell};

use gausswerk_plugin::app_control::show_panel;
use gausswerk_plugin::editing::set_plugin_data;
use gausswerk_plugin::prelude::*;

pub const ID: &str = "note";

/// Where the note is kept in a layer's plugin data.
const KEY: &str = "note";

/// Where the note is pinned in the scene, in the layer's plugin data, as
/// "x y z": at the origin until its handle is dragged.
const AT_KEY: &str = "note-at";

/// Kept in the layer's plugin data while the note isn't shown in the scene.
const HIDDEN_KEY: &str = "note-hidden";

/// The row's switch, and the view's link.
const SHOWN: &str = "shown";
const LAYERS: &str = "layers";

/// The longest summary shown, in characters.
const SHORT: usize = 24;

/// The pin's handle's radius, in points.
const PIN: f32 = 5.0;
const PIN_COLOR: Rgba = (1.0, 0.85, 0.3, 1.0);

thread_local! {
    /// Where the pin is while its handle is dragged, drawn there until
    /// it's let go and kept.
    static DRAGGED: Cell<Option<Point>> = const { Cell::new(None) };

    /// The note typed so far, and the layer it's for, until the field is left:
    /// the view is asked for again after each key, and shows what it's given.
    static TYPING: RefCell<Option<(u32, String)>> = const { RefCell::new(None) };
}

pub fn register(app: &Registrar) -> Result<(), String> {
    let applies_to = [
        names::applies_to::SPLAT_LAYER,
        names::applies_to::MESH_LAYER,
    ];
    let applies_to = applies_to.map(String::from);
    let panel = app.add_panel(ID, "Layer Note")?;
    panel.set_description("A note about the layer, kept in the project.")?;
    panel.set_order(50)?;
    panel.set_section(names::section_group::INFORMATION, &applies_to)
}

/// The active layer's note, if it has one.
fn note(doc: &Document) -> Option<String> {
    doc.plugin_data(KEY, Some(doc.active_layer()))
        .filter(|note| !note.is_empty())
}

/// Whether the active layer's note is shown in the scene.
fn shown(doc: &Document) -> bool {
    doc.plugin_data(HIDDEN_KEY, Some(doc.active_layer()))
        .is_none()
}

/// Where the active layer's note is pinned.
fn pinned(doc: &Document) -> Point {
    let at = doc.plugin_data(AT_KEY, Some(doc.active_layer()));
    let xyz: Option<Vec<f32>> = at.map(|at| at.split(' ').filter_map(|v| v.parse().ok()).collect());
    match xyz.as_deref() {
        Some(&[x, y, z]) => (x, y, z),
        _ => (0.0, 0.0, 0.0),
    }
}

/// The note at its pin, with the pin's handle.
pub fn overlay(camera: &Camera, painter: &Painter, doc: &Document) -> Result<(), String> {
    let Some(note) = note(doc).filter(|_| shown(doc)) else {
        return Ok(());
    };
    let at = DRAGGED.get().unwrap_or_else(|| pinned(doc));
    painter.scene_handle(0, at, PIN).set_color(PIN_COLOR);
    if let Some((x, y)) = to_pixel(camera, at) {
        let gap = 2.0 * PIN * camera.pixels_per_point();
        painter.text((x + gap, y - gap), &note);
    }
    Ok(())
}

/// Follows the pin's handle while it's dragged, and pins the note where
/// it's let go: one undoable edit.
pub fn handle_moved(drag: &HandleDrag, doc: &Document) -> Result<(), String> {
    if !drag.done() {
        DRAGGED.set(Some(drag.at()));
        return Ok(());
    }
    DRAGGED.set(None);
    let (x, y, z) = drag.at();
    if (x, y, z) == pinned(doc) {
        return Ok(());
    }
    let at = format!("{x} {y} {z}");
    set_plugin_data(
        AT_KEY,
        Some(doc.active_layer()),
        Some(&at),
        "Move Layer Note",
    )
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let typing = TYPING.with_borrow(|typing| match typing {
        Some((layer, text)) if *layer == doc.active_layer() => Some(text.clone()),
        _ => None,
    });
    let text = typing.or_else(|| note(doc)).unwrap_or_default();
    let field = ui.text_input("note", "Note", &text);
    field.set_hint("A line about this layer, kept in the project.");
    if note(doc).is_none() {
        ui.note("A note shows at a pin in the viewport, which any tool can drag.");
    }
    ui.link(LAYERS, "All layers");
    Ok(())
}

/// Keeps the note once the user leaves the field, one undoable edit, as is a
/// click of the row's switch.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    match event.id().as_str() {
        LAYERS => return show_panel("layers"),
        SHOWN => {
            let on = event.on().unwrap_or(true);
            let hidden = (!on).then_some("yes");
            let name = if on {
                "Show Layer Note"
            } else {
                "Hide Layer Note"
            };
            return set_plugin_data(HIDDEN_KEY, Some(doc.active_layer()), hidden, name);
        }
        _ => {}
    }
    let Some(text) = event.text() else {
        return Ok(());
    };
    if !event.done() {
        TYPING.set(Some((doc.active_layer(), text)));
        return Ok(());
    }
    TYPING.set(None);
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
    let more = if note.chars().count() > SHORT {
        "…"
    } else {
        ""
    };
    row.set_summary(&format!("{short}{more}"));
    row.set_edited(true);
    row.set_resettable(true);
    let on = shown(doc);
    let switch = row.add_switch(SHOWN, names::icon::MAP_PIN, "Show in the scene", on)?;
    switch.set_hint("Draws the note at its pin in the viewport.");
    if !on {
        switch.set_reset("on")?;
    }
    Ok(())
}

pub fn reset(doc: &Document) -> Result<(), String> {
    set_plugin_data(KEY, Some(doc.active_layer()), None, "Reset Layer Note")
}
