//! The Layers panel: the scene's layers, top first, in the order the app's
//! Layers panel shows them (`layer-order`), each with buttons for the
//! edits of a whole layer: Up and Down (`move-layer`), Merge Down
//! (`merge-layer`, into the layer below when both hold splats or both
//! meshes), Apply Crop (`apply-crop`, shown for a layer whose crop is on,
//! `layer-cropped`) and Remove (`remove-layer`). Its view is asked for
//! again after every edit, undo included, so it keeps up without hearing
//! events.

use gausswerk_plugin::editing::{apply_crop, merge_layer, move_layer, remove_layer};
use gausswerk_plugin::host::LayerInfo;
use gausswerk_plugin::prelude::*;

use crate::{hint, widget};

/// The layers still there, top first: each one's index and what it is.
fn shown(doc: &Document) -> Vec<(u32, LayerInfo)> {
    let layers = doc.layers();
    let order = doc.layer_order().into_iter().rev();
    order
        .filter_map(|i| Some((i, layers.get(i as usize)?.clone())))
        .filter(|(_, layer)| !layer.removed)
        .collect()
}

/// A row per layer: its name, then its buttons, those that can't be used
/// greyed out (Up on the top layer, say), so the rows line up.
pub fn view(doc: &Document) -> Vec<Widget> {
    let shown = shown(doc);
    let active = doc.active_layer();
    let mut widgets = Vec::new();
    for (k, (i, layer)) in shown.iter().enumerate() {
        let below = shown.get(k + 1);
        let id = |what: &str| format!("{what}:{i}");
        let button = |what: &str, label: &str, enabled: bool| Widget {
            enabled,
            ..widget(&id(what), label, WidgetKind::Button)
        };
        let name = match *i == active {
            true => format!("{} (active)", layer.name),
            false => layer.name.clone(),
        };
        let mergeable = below.is_some_and(|(_, b)| b.kind == layer.kind);
        widgets.extend([
            widget(&id("row"), "", WidgetKind::Row),
            widget(&id("name"), &name, WidgetKind::Text),
            button("up", "Up", k > 0),
            button("down", "Down", below.is_some()),
            hint(
                button("merge", "Merge Down", mergeable),
                "Moves its splats (or meshes) into the layer below, looking as before",
            ),
        ]);
        if doc.layer_cropped(*i) {
            let crop = button("crop", "Apply Crop", true);
            widgets.push(hint(crop, "Deletes the splats its crop leaves out."));
        }
        widgets.extend([
            button("remove", "Remove", true),
            widget(&id("end"), "", WidgetKind::End),
        ]);
    }
    if widgets.is_empty() {
        widgets.push(widget("none", "No layers", WidgetKind::Text));
    }
    widgets
}

/// Makes the edit a button names (`up:3`: move layer 3 up), worked out
/// against the order the document has now, which the view showed.
pub fn update(event: Event, doc: &Document) -> Result<Vec<Action>, String> {
    let Value::Clicked = event.value else {
        return Ok(Vec::new());
    };
    let (what, layer) =
        (event.id.split_once(':')).ok_or_else(|| format!("no button {}", event.id))?;
    let layer: u32 = layer.parse().map_err(|_| format!("no layer {layer}"))?;
    let shown = shown(doc);
    let k =
        (shown.iter().position(|(i, _)| *i == layer)).ok_or_else(|| format!("no layer {layer}"))?;
    let name = &shown[k].1.name;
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
    Ok(Vec::new())
}
