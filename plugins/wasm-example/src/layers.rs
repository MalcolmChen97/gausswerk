//! The Layers panel: the scene's layers, top first, in the order the app's
//! Layers panel shows them (`layer-order`), each with buttons for the
//! edits of a whole layer: Up and Down (`move-layer`), Merge Down
//! (`merge-layer`, into the layer below when both hold splats or both
//! meshes), Apply Crop (`apply-crop`, shown for a layer whose crop is on,
//! `layer.cropped`) and Remove (`remove-layer`); and a slider for the active
//! layer's opacity, previewed while it's dragged (`open-preview`) and set
//! once it's let go. Its view is asked for
//! again after every edit, undo included, so it keeps up without hearing
//! events.

use std::sync::Mutex;

use gausswerk_plugin::editing::{
    apply_crop, merge_layer, move_layer, open_preview, open_step, remove_layer, set_layer_setting,
};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::names::layer_setting::COLOR_OPACITY;
use gausswerk_plugin::prelude::*;

const OPACITY: &str = "opacity";

/// The opacity the slider is dragged to, which the layer hasn't until it's
/// let go.
static DRAGGED: Mutex<Option<f64>> = Mutex::new(None);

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
        return Ok(());
    }
    let setting = doc.layer(active).and_then(|l| l.setting(COLOR_OPACITY));
    if let Some(SettingValue::Number(opacity)) = setting {
        let shown = DRAGGED.lock().unwrap().unwrap_or(opacity.into());
        ui.slider(OPACITY, "Opacity", shown, 0.01, 1.0);
    }
    Ok(())
}

/// Makes the edit a button names (`up:3`: move layer 3 up), worked out
/// against the order the document has now, which the view showed.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    if event.id() == OPACITY {
        return set_opacity(event, doc.active_layer());
    }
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

/// Shows `layer` as opaque as the slider says, or makes it so once it's let
/// go: the same edit, in a preview or in a step.
fn set_opacity(event: &Event, layer: u32) -> Result<(), String> {
    let opacity = event.number().ok_or("not a number")?;
    let done = event.done();
    let _step = match done {
        true => open_step("Layer Opacity")?,
        false => open_preview()?,
    };
    let value = SettingValue::Number(opacity as f32);
    set_layer_setting(layer, COLOR_OPACITY, &value, "Layer Opacity")?;
    *DRAGGED.lock().unwrap() = (!done).then_some(opacity);
    Ok(())
}
