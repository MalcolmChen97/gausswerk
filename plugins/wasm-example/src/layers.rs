//! The Layers panel: the scene's layers as a tree, the splats' and the meshes'
//! each in a branch (`begin-branch`) that folds, top first, in the order the
//! app's Layers panel shows them (`layer-order`). A line has an eye
//! (`set-icons`), and an item (`ui.item`) that a click makes active, a double
//! click renames in its place (`set-focused`) and a right click opens the menu
//! of (`begin-menu`): Up and Down (`move-layer`), Merge Down (`merge-layer`),
//! Apply Crop (`apply-crop`, for a layer whose crop is on, `layer.cropped`)
//! and Remove (`remove-layer`). Dragged (`set-drag`), a layer moves beside
//! another of its kind, or merges into it (`event.dropped`). A layer's crop
//! volumes are under it, each with an eye that turns it on and off
//! (`set-layer-crop`), and a click makes one the active object
//! (`set-active-object`), as in the app's own panel. The active object is brought into
//! view when it's picked elsewhere: what it's under unfolds (`fold`), and the
//! tree scrolls to it (`set-reveal`). Below the tree, in sight however long it is (`begin-footer`), are
//! the active layer's name and a slider for its opacity, which is previewed while it's dragged (`open-preview`) and set once
//! it's let go. The view is asked for again after every edit, undo included,
//! so it keeps up without hearing events.

use std::sync::Mutex;

use gausswerk_plugin::app_control::{set_active_layer, set_active_object};
use gausswerk_plugin::editing::{
    apply_crop, merge_layer, move_layer, open_preview, open_step, remove_layer, set_layer_crop,
    set_layer_name, set_layer_setting, set_layer_visible,
};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::names::layer_setting::COLOR_OPACITY;
use gausswerk_plugin::names::{icon, object};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::ObjectRef;

const OPACITY: &str = "opacity";
const ACTIVE: &str = "active";

/// The opacity the slider is dragged to, which the layer hasn't until it's
/// let go.
static DRAGGED: Mutex<Option<f64>> = Mutex::new(None);

/// The layer being renamed, and the name typed so far: the view is asked for
/// again after each key.
static RENAMING: Mutex<Option<(u32, String)>> = Mutex::new(None);

/// The layers still there that hold `kind`, top first: each one's index and
/// what it is.
fn shown(doc: &Document, kind: LayerKind) -> Vec<(u32, Layer)> {
    let order = doc.layer_order().into_iter().rev();
    order
        .filter_map(|i| Some((i, doc.layer(i)?)))
        .filter(|(_, layer)| !layer.removed() && layer.kind() == kind)
        .collect()
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let picked = doc.active_object();
    for (kind, title) in [(LayerKind::Splats, "Splats"), (LayerKind::Meshes, "Meshes")] {
        let layers = shown(doc, kind);
        if layers.is_empty() {
            continue;
        }
        // Unfolds as the active object comes to be one of them.
        let active = (layers.iter()).any(|(i, _)| picked.at.first() == Some(i));
        ui.begin_branch(title, if active { Fold::Unfold } else { Fold::Open });
        ui.text(title).set_dim(true)?;
        for k in 0..layers.len() {
            branch(ui, &layers, k, &picked)?;
        }
        ui.end();
    }
    let Some(layer) = doc.layer(doc.active_layer()) else {
        return Ok(());
    };
    ui.begin_footer();
    ui.separator();
    let title = ui.title(ACTIVE, &format!("Active: {}", layer.name()));
    title.set_hint("Double-click to rename it.");
    if let Some(SettingValue::Number(opacity)) = layer.setting(COLOR_OPACITY) {
        let shown = DRAGGED.lock().unwrap().unwrap_or(opacity.into());
        ui.slider(OPACITY, "Opacity", shown, 0.01, 1.0);
    }
    ui.end();
    Ok(())
}

/// Whether `picked` is the object of `kind` that `at` finds.
fn is(picked: &ObjectRef, kind: &str, at: &[u32]) -> bool {
    picked.kind == kind && picked.at == at
}

/// Layer `k` of `layers`: its line, and its crop volumes under it.
fn branch(ui: &Ui, layers: &[(u32, Layer)], k: usize, picked: &ObjectRef) -> Result<(), String> {
    let (i, layer) = &layers[k];
    // Unfolded at first, so its volumes are seen to be there.
    let volume = picked.kind == object::CROP_VOLUME && picked.at.first() == Some(i);
    let fold = if volume { Fold::Unfold } else { Fold::Open };
    ui.begin_branch(&format!("branch:{i}"), fold);
    ui.begin_row();
    let visible = layer.visible();
    let eye = ui.checkbox(&format!("eye:{i}"), "Visible", visible);
    eye.set_icons(icon::EYE, icon::EYE_SLASH)?;
    eye.set_hint("Shows or hides the layer.");
    match &*RENAMING.lock().unwrap() {
        Some((renamed, typed)) if renamed == i => {
            let name = ui.text_input(&format!("name:{i}"), "", typed);
            name.set_full_width()?;
            name.set_focused()?;
            name.set_placeholder(&layer.name())?;
        }
        _ => line(ui, layers, k, picked)?,
    }
    ui.end();
    for (n, volume) in layer.crop().iter().enumerate() {
        let n = n as u32;
        ui.begin_row();
        let on = ui.checkbox(&format!("on:{i}:{n}"), "On", volume.enabled());
        on.set_icons(icon::EYE, icon::EYE_SLASH)?;
        on.set_hint("Turns the volume on or off: off, it cuts nothing but stays.");
        let (what, glyph) = match volume.cut() {
            true => ("Cut", icon::SCISSORS),
            false => ("Crop", icon::CROP),
        };
        let active = is(picked, object::CROP_VOLUME, &[*i, n]);
        let item = ui.item(
            &format!("volume:{i}:{n}"),
            &format!("{what} {} {}", volume.shape(), n + 1),
            active,
        );
        if active {
            item.set_reveal()?;
        }
        item.set_icon(glyph)?;
        item.set_dim(!volume.enabled())?;
        ui.end();
    }
    ui.end();
    Ok(())
}

/// The item of layer `k` of `layers`, with its menu, whose buttons that can't
/// be used are greyed out (Up on the top layer, say).
fn line(ui: &Ui, layers: &[(u32, Layer)], k: usize, picked: &ObjectRef) -> Result<(), String> {
    let (i, layer) = &layers[k];
    let name = layer.name();
    let active = is(picked, object::LAYER, &[*i]);
    let item = ui.item(&format!("layer:{i}"), &name, active);
    if active {
        item.set_reveal()?;
    }
    item.set_dim(!layer.visible())?;
    if layer.cropped() {
        item.set_detail("cropped")?;
    }
    // Only layers of a kind can be merged, so they're dragged as it.
    let kind = layer.kind_name();
    item.set_drag(&kind)?;
    item.take_beside(&kind)?;
    item.take_onto(&kind, &format!("Merge into {name}"))?;

    ui.begin_menu(&item);
    let button = |what: &str, label: &str, enabled: bool| {
        let button = ui.button(&format!("{what}:{i}"), label);
        button.set_enabled(enabled);
        button
    };
    let below = k + 1 < layers.len();
    button("rename", "Rename", true);
    button("up", "Up", k > 0);
    button("down", "Down", below);
    let merge = button("merge", "Merge Down", below);
    merge.set_hint("Moves its splats (or meshes) into the layer below, looking as before.");
    if layer.cropped() {
        let crop = button("crop", "Apply Crop", true);
        crop.set_hint("Deletes the splats its crop leaves out.");
    }
    ui.separator();
    button("remove", "Remove", true);
    ui.end();
    Ok(())
}

/// The layer that `id` ("up:3") names, and what of it.
fn named(id: &str) -> Result<(&str, u32), String> {
    let (what, layer) = id
        .split_once(':')
        .ok_or_else(|| format!("no widget {id}"))?;
    let layer = layer.parse().map_err(|_| format!("no layer {layer}"))?;
    Ok((what, layer))
}

/// Does what a line, its eye, its name or its menu was used for, worked out
/// against the order the document has now, which the view showed.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let id = event.id();
    if id == OPACITY {
        return set_opacity(event, doc.active_layer());
    }
    if id == ACTIVE {
        let active = doc.active_layer();
        let layer = doc.layer(active).ok_or("no active layer")?;
        *RENAMING.lock().unwrap() = Some((active, layer.name()));
        return Ok(());
    }
    if let [what, i, n] = id.split(':').collect::<Vec<_>>()[..] {
        let index = |of: &str| of.parse().map_err(|_| format!("no crop volume {id}"));
        return update_volume(event, doc, what, (index(i)?, index(n)?));
    }
    let (what, i) = named(&id)?;
    let layer = doc.layer(i).ok_or_else(|| format!("no layer {i}"))?;
    let name = layer.name();
    if let Some((target, place)) = event.dropped() {
        let (_, target) = named(&target)?;
        return match place {
            DropPlace::Onto => merge_layer(i, target, &format!("Merge {name}")),
            beside => move_layer(
                i,
                target,
                beside == DropPlace::Above,
                &format!("Move {name}"),
            ),
        };
    }
    let layers = shown(doc, layer.kind());
    let k = (layers.iter().position(|(l, _)| *l == i)).ok_or_else(|| format!("no layer {i}"))?;
    let above = k.checked_sub(1).map(|k| layers[k].0);
    let below = layers.get(k + 1).map(|(l, _)| *l);
    match (what, above, below) {
        ("layer", ..) if !event.double_clicked() => set_active_layer(i)?,
        ("layer" | "rename", ..) => *RENAMING.lock().unwrap() = Some((i, name)),
        ("name", ..) => rename(event, i, &name)?,
        ("eye", ..) => {
            let visible = event.on().ok_or("not a checkbox")?;
            let label = if visible { "Show" } else { "Hide" };
            set_layer_visible(i, visible, &format!("{label} {name}"))?;
        }
        ("up", Some(above), _) => move_layer(i, above, true, &format!("Move {name} Up"))?,
        ("down", _, Some(below)) => move_layer(i, below, false, &format!("Move {name} Down"))?,
        ("merge", _, Some(below)) => merge_layer(i, below, &format!("Merge {name} Down"))?,
        ("crop", ..) => apply_crop(i, &format!("Apply {name}'s Crop"))?,
        ("remove", ..) => remove_layer(i, &format!("Remove {name}"))?,
        _ => return Err(format!("can't {what} {name}")),
    }
    Ok(())
}

/// Does what volume `n` of layer `i`'s crop, or its eye, was clicked for.
fn update_volume(
    event: &Event,
    doc: &Document,
    what: &str,
    (i, n): (u32, u32),
) -> Result<(), String> {
    if what == "volume" {
        // Its layer becomes the active one with it.
        return set_active_object(&ObjectRef {
            kind: object::CROP_VOLUME.into(),
            at: vec![i, n],
        });
    }
    let on = event.on().ok_or("not a checkbox")?;
    let layer = doc.layer(i).ok_or_else(|| format!("no layer {i}"))?;
    let volumes = layer.crop();
    let volume = (volumes.get(n as usize)).ok_or_else(|| format!("no crop volume {n}"))?;
    volume.set_enabled(on);
    let label = if on {
        "Crop Volume On"
    } else {
        "Crop Volume Off"
    };
    set_layer_crop(i, &volumes.iter().collect::<Vec<_>>(), label)
}

/// Names layer `i`, now `name`, what was typed, once the field is left, unless
/// that was with Escape or it's left empty.
fn rename(event: &Event, i: u32, name: &str) -> Result<(), String> {
    let typed = event.text().ok_or("not a text")?;
    if !event.done() {
        *RENAMING.lock().unwrap() = Some((i, typed));
        return Ok(());
    }
    *RENAMING.lock().unwrap() = None;
    let typed = typed.trim();
    if event.cancelled() || typed.is_empty() || typed == name {
        return Ok(());
    }
    set_layer_name(i, typed, "Rename Layer")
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
