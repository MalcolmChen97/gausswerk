//! The Layers panel: the scene's layers, top first, in the order the app's
//! Layers panel shows them (`layer-order`), each with buttons for the
//! edits of a whole layer: Up and Down (`move-layer`), Merge Down
//! (`merge-layer`, into the layer below when both hold splats or both
//! meshes), Apply Crop (`apply-crop`, shown for a layer whose crop is on,
//! `layer.cropped`) and Remove (`remove-layer`). Its view is asked for
//! again after every edit, undo included, so it keeps up without hearing
//! events.

use gausswerk_plugin::editing::{apply_crop, merge_layer, move_layer, remove_layer};
use gausswerk_plugin::prelude::*;

/// The layers still there, top first: each one's index and what it is.
fn shown(doc: &Document) -> Vec<(u32, Layer)> {
    let order = doc.layer_order().into_iter().rev();
    order
        .filter_map(|i| Some((i, doc.layer(i)?)))
        .filter(|(_, layer)| !layer.removed())
        .collect()
}

/// A row per layer: its name, then its buttons, those that can't be used
/// greyed out (Up on the top layer, say), so the rows line up.
pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let shown = shown(doc);
    let active = doc.active_layer();
    for (k, (i, layer)) in shown.iter().enumerate() {
        let below = shown.get(k + 1);
        let button = |what: &str, label: &str, enabled: bool| {
            let button = ui.button(&format!("{what}:{i}"), label);
            button.set_enabled(enabled);
            button
        };
        let name = match *i == active {
            true => format!("{} (active)", layer.name()),
            false => layer.name(),
        };
        let mergeable = below.is_some_and(|(_, b)| b.kind() == layer.kind());
        ui.begin_row();
        ui.text(&name);
        button("up", "Up", k > 0);
        button("down", "Down", below.is_some());
        let merge = button("merge", "Merge Down", mergeable);
        merge.set_hint("Moves its splats (or meshes) into the layer below, looking as before.");
        if layer.cropped() {
            let crop = button("crop", "Apply Crop", true);
            crop.set_hint("Deletes the splats its crop leaves out.");
        }
        button("remove", "Remove", true);
        ui.end();
    }
    if shown.is_empty() {
        ui.text("No layers");
    }
    Ok(())
}

/// Makes the edit a button names (`up:3`: move layer 3 up), worked out
/// against the order the document has now, which the view showed.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    if !event.clicked() {
        return Ok(());
    }
    let id = event.id();
    let (what, layer) = id
        .split_once(':')
        .ok_or_else(|| format!("no button {id}"))?;
    let layer: u32 = layer.parse().map_err(|_| format!("no layer {layer}"))?;
    let shown = shown(doc);
    let k =
        (shown.iter().position(|(i, _)| *i == layer)).ok_or_else(|| format!("no layer {layer}"))?;
    let name = &shown[k].1.name();
    let above = k.checked_sub(1).map(|k| shown[k].0);
    let below = shown.get(k + 1).map(|(i, _)| *i);
    match (what, above, below) {
        ("up", Some(above), _) => move_layer(layer, above, true, &format!("Move {name} Up"))?,
        ("down", _, Some(below)) => move_layer(layer, below, false, &format!("Move {name} Down"))?,
        ("merge", _, Some(below)) => merge_layer(layer, below, &format!("Merge {name} Down"))?,
        ("crop", ..) => apply_crop(layer, &format!("Apply {name}'s Crop"))?,
        ("remove", ..) => remove_layer(layer, &format!("Remove {name}"))?,
        _ => return Err(format!("can't {what} {name}")),
    }
    Ok(())
}
