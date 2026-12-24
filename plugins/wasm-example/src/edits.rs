//! Menu items that edit the splats themselves, through the `editing`
//! interface: each call asks for edits, which the app makes (with undo)
//! once the call returns, in the order asked.

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::{
    NewLayer, Paint, StateChange, add_layer, change_states, deform, duplicate_layer,
    make_crop_volume, merge_splats, move_scene, open_step, paint_splats, reduce_sh, set_layer_name,
    set_layer_setting, set_layer_transform, set_splats, set_units, set_up_axis,
};
use crate::gausswerk::plugin::host::SettingValue;
use crate::gausswerk::plugin::splat_io::{CloudBuilder, Splats};
use crate::menu::faint;
use crate::thousands;

pub fn delete_faint(doc: &Document) -> Result<(), String> {
    let faint = faint(doc);
    let n = faint.len() as u32;
    change_states(
        &SplatSet::Indices(faint),
        StateChange::Delete,
        "Delete Faint Splats",
    )?;
    app_control::status(&format!("{} faint splats deleted", thousands(n)))
}

/// Sets the selected splats' base color to mid grey (a DC coefficient of
/// 0), and their view-dependent color to none.
pub fn grey_out(doc: &Document) -> Result<(), String> {
    let selected = selected(doc)?;
    let n = selected.len();
    let values = Splats {
        colors: vec![0.0; 3 * n],
        sh_rest: vec![0.0; doc.sh_rest_count() as usize * n],
        ..nothing()
    };
    set_splats(&selected, &values, "Grey Out Selection")?;
    Ok(())
}

/// Halves the selected splats' higher SH coefficients, so their color
/// changes half as much with the view. Run as a job (which has to ask for
/// them) or straight from a menu item.
pub fn soften(doc: &Document) -> Result<(), String> {
    let sh = doc.sh_rest_count() as usize;
    if sh == 0 {
        return Err("the splats have no view-dependent color".into());
    }
    let selected = selected(doc)?;
    // Read in runs of neighbours, a chunk at a time, rather than a call per
    // splat.
    let mut rest = Vec::with_capacity(selected.len() * sh);
    for run in selected.chunk_by(|a, b| b - a == 1) {
        for (start, count) in chunks(run.len() as u32) {
            let values = doc.sh_rest(run[0] + start, count);
            if values.len() != count as usize * sh {
                return Err("the higher SH coefficients weren't copied for this job".into());
            }
            rest.extend(values.iter().map(|v| v * 0.5));
        }
    }
    let values = Splats {
        sh_rest: rest,
        ..nothing()
    };
    set_splats(&selected, &values, "Soften View-Dependent Color")?;
    app_control::status(&format!(
        "{} splats softened",
        thousands(selected.len() as u32)
    ))
}

/// The selected splats, or an error if there are none.
fn selected(doc: &Document) -> Result<Vec<u32>, String> {
    let mut selected = Vec::new();
    for (start, count) in chunks(doc.splat_count()) {
        let flags = doc.selected(start, count);
        selected.extend((0..count).filter(|&k| flags[k as usize]).map(|k| start + k));
    }
    if selected.is_empty() {
        return Err("nothing selected".into());
    }
    Ok(selected)
}

/// A round splat over each of a few points of the selection, twice the size of
/// its splats and in the color there, as a new layer.
pub fn add_beads(doc: &Document) -> Result<(), String> {
    let sample = doc.sample_selection(200, 1).ok_or("nothing selected")?;
    let (positions, colors) = (sample.positions(), sample.colors());
    let n = positions.len() / 3;
    let size = 2.0 * sample.splat_size();
    let cloud = CloudBuilder::new();
    cloud.add(&Splats {
        positions,
        scales: vec![size.ln(); 3 * n],
        rotations: [1.0, 0.0, 0.0, 0.0].repeat(n),
        opacities: vec![4.0; n],
        // DC coefficients from colors, 0 to 1.
        colors: colors.iter().map(|c| (c - 0.5) / 0.282_095).collect(),
        sh_rest: Vec::new(),
    })?;
    add_layer(&NewLayer::new("Beads"), cloud, false, "Add Beads")?;
    let (r, g, b) = sample.mean_color();
    app_control::status(&format!(
        "{n} beads {size:.3} wide, {r:.2} {g:.2} {b:.2} on average"
    ))
}

/// Three rows of splats from the origin along x, y and z, in red, green
/// and blue, as a new layer.
pub fn add_axes() -> Result<(), String> {
    const PER_AXIS: usize = 20;
    let cloud = CloudBuilder::new();
    for axis in 0..3 {
        let mut splats = nothing();
        for k in 0..PER_AXIS {
            let mut p = [0.0; 3];
            p[axis] = (k + 1) as f32 * 0.05;
            splats.positions.extend(p);
            splats.scales.extend([0.01f32.ln(); 3]);
            splats.rotations.extend([1.0, 0.0, 0.0, 0.0]);
            // Opaque: the sigmoid of 4 is 0.98.
            splats.opacities.push(4.0);
            // DC coefficients: 0.5 + 0.28 · 1.77 is 1 (full), 0.5 − 0.28 ·
            // 1.77 is 0.
            let mut c = [-1.77; 3];
            c[axis] = 1.77;
            splats.colors.extend(c);
        }
        cloud.add(&splats)?;
    }
    add_layer(&NewLayer::new("Axes"), cloud, false, "Add Axis Splats")?;
    app_control::status(&format!("{} splats added", 3 * PER_AXIS))
}

/// Asks for an edit whose lists don't agree: it fails, and so does the
/// call (with `?`).
pub fn bad_edit() -> Result<(), String> {
    let values = Splats {
        opacities: vec![0.0; 2],
        ..nothing()
    };
    set_splats(&[1, 2, 3], &values, "Bad Edit")?;
    Ok(())
}

/// Deletes splats 3 and 4, then adds 3, 4 and 5 to the selection: the
/// selection is made after the delete, so only 5 is selected.
pub fn delete_then_select() -> Result<(), String> {
    change_states(
        &SplatSet::Indices(vec![3, 4]),
        StateChange::Delete,
        "Delete Two",
    )?;
    selecting::select(
        &SplatSet::Indices(vec![3, 4, 5]),
        SelectionMode::Add,
        "Select Three",
    )
}

/// Renames layer 0, moves it, turns its hue, keeps it from casting contact
/// shadows (settings with one label, so one undo step) and copies it, keeps
/// none of its higher SH, doubles the scene and says it's in meters: edits
/// of whole layers and of the scene, each its own undo step otherwise. Then
/// asks to rename a layer that isn't there and for a setting layers don't
/// have, which fail: their errors are the status.
pub fn layer_edits(doc: &Document) -> Result<(), String> {
    use names::layer_setting::{COLOR_HUE, LIGHTING_CASTS_CONTACT_SHADOWS};

    set_layer_name(0, "Renamed", "Rename Layer")?;
    set_layer_transform(
        0,
        (1.0, 0.0, 0.0),
        (1.0, 0.0, 0.0, 0.0),
        (1.0, 1.0, 1.0),
        "Move Layer",
    )?;
    let layer = doc.layer(0).ok_or("no layers")?;
    let Some(SettingValue::Number(hue)) = layer.setting(COLOR_HUE) else {
        return Err("no hue".into());
    };
    let (turned, off) = (SettingValue::Number(hue + 30.0), SettingValue::Flag(false));
    set_layer_setting(0, COLOR_HUE, &turned, "Layer Look")?;
    set_layer_setting(0, LIGHTING_CASTS_CONTACT_SHADOWS, &off, "Layer Look")?;
    duplicate_layer(0, "Duplicate Layer")?;
    reduce_sh(0, 0, "Reduce SH")?;
    move_scene(
        (1.0, 0.0, 0.0, 0.0),
        2.0,
        (0.0, 0.0, 0.0),
        "Double the Scene",
    )?;
    set_units(Some(1.0), "Set Units")?;
    set_up_axis((0.0, 0.0, 1.0), "Set Up Axis")?;
    let nowhere = set_layer_name(99, "Nowhere", "Rename Layer").unwrap_err();
    let unknown = set_layer_setting(0, "color.tint", &off, "Tint").unwrap_err();
    app_control::status(&format!("{nowhere}; {unknown}"))
}

/// Adds a hidden layer of splat 1 with a crop, whose volume is given its
/// shape and place once it's made. A shape the app doesn't have and a flat
/// volume are refused and change nothing: what the volume says of itself
/// then, and why they were, are the status.
pub fn add_cropped(doc: &Document) -> Result<(), String> {
    let unturned = (1.0, 0.0, 0.0, 0.0);
    let volume = make_crop_volume("box", (0.0, 0.0, 0.0), unturned, (1.0, 1.0, 1.0))?;
    volume.set_shape("sphere")?;
    // Half a turn about x.
    volume.set_placement((1.0, 2.0, 3.0), (0.0, 1.0, 0.0, 0.0), (4.0, 5.0, 6.0))?;
    let shape = volume.set_shape("cone").unwrap_err();
    let flat = volume.set_placement((0.0, 0.0, 0.0), unturned, (0.0, 1.0, 1.0));
    let flat = flat.unwrap_err();

    let layer = NewLayer::new("Cropped");
    layer.set_visible(false);
    layer.set_crop(&[&volume]);
    let splat = Splats {
        positions: doc.positions(1, 1),
        scales: doc.scales(1, 1),
        rotations: doc.rotations(1, 1),
        opacities: doc.opacities(1, 1),
        colors: doc.colors(1, 1),
        sh_rest: Vec::new(),
    };
    let cloud = CloudBuilder::new();
    cloud.add(&splat)?;
    add_layer(&layer, cloud, false, "Add Cropped Layer")?;
    app_control::status(&format!(
        "{} {:?} {:?} {:?}; {shape}; {flat}",
        volume.shape(),
        volume.translation(),
        volume.rotation(),
        volume.scale()
    ))
}

/// Hides splat 1 and locks splat 2 in a step, which makes them one undo
/// step; deletes splat 3 in another and cancels it. Opening a step inside
/// a step fails, and so does cancelling one that's closed: their errors
/// are the status.
pub fn step_edits() -> Result<(), String> {
    let grouped = open_step("Hide and Lock")?;
    change_states(&SplatSet::Indices(vec![1]), StateChange::Hide, "Hide")?;
    change_states(&SplatSet::Indices(vec![2]), StateChange::Lock, "Lock")?;
    let nested = open_step("Inside").err().unwrap_or_default();
    drop(grouped);
    let cancelled = open_step("Delete")?;
    change_states(&SplatSet::Indices(vec![3]), StateChange::Delete, "Delete")?;
    cancelled.cancel()?;
    let closed = cancelled.cancel().unwrap_err();
    app_control::status(&format!("{nested}; {closed}"))
}

/// Merges splats 1 and 2 into one between them, which splat 1 becomes.
pub fn merge_two(doc: &Document) -> Result<(), String> {
    let p = doc.positions(1, 2);
    let mid = [0, 1, 2].map(|k| (p[k] + p[3 + k]) / 2.0);
    let merged = Splats {
        positions: mid.to_vec(),
        scales: doc.scales(1, 1),
        rotations: doc.rotations(1, 1),
        opacities: doc.opacities(1, 1),
        colors: doc.colors(1, 1),
        sh_rest: Vec::new(),
    };
    merge_splats(&[1, 2], &[2], &[1.0, 1.0], &merged, "Merge Two")?;
    Ok(())
}

/// Selects every splat, paints splats 1 and 2 red (2 half as much), lifts
/// the selection by 1 with a lattice around the scene, then takes splat 1
/// out of the selection and locks what isn't selected: each its own undo
/// step. Asks for a paint mode that isn't there on the way, which fails:
/// its error is the status.
pub fn paint_and_bend(doc: &Document) -> Result<(), String> {
    selecting::select(&SplatSet::All, SelectionMode::Set, "Select All")?;
    let paint = Paint::new();
    paint.set_color(Some((1.0, 0.0, 0.0)))?;
    paint.set_strength(1.0)?;
    let failed = paint.set_mode("smudge").unwrap_err();
    // Their view-dependent color and their opacity kept as they are.
    paint.set_flatten(0.0)?;
    paint.set_opacity(None)?;
    paint_splats(&[1, 2], &[1.0, 0.5], &paint, "Paint Two")?;

    // The box around every splat, a little bigger.
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (start, count) in chunks(doc.splat_count()) {
        for p in doc.positions(start, count).as_chunks::<3>().0 {
            for k in 0..3 {
                min[k] = min[k].min(p[k] - 1.0);
                max[k] = max[k].max(p[k] + 1.0);
            }
        }
    }
    let size = [0, 1, 2].map(|k| max[k] - min[k]);
    // Its 2 × 2 × 2 corners, x varying fastest, each moved up by 1: the
    // lattice moves what's in it by as much.
    let mut points = Vec::new();
    for corner in 0..8 {
        let at = [0, 1, 2].map(|k| min[k] + size[k] * ((corner >> k) & 1) as f32);
        points.push((at[0], at[1] + 1.0, at[2]));
    }
    let still = (1.0, 0.0, 0.0, 0.0);
    deform(
        min.into(),
        still,
        size.into(),
        (2, 2, 2),
        &points,
        names::interpolation::LINEAR,
        "Lift",
    )?;

    selecting::select(
        &SplatSet::Mask(vec![0b10]),
        SelectionMode::Subtract,
        "Deselect One",
    )?;
    change_states(&SplatSet::Unselected, StateChange::Lock, "Lock the Rest")?;
    app_control::status(&failed)
}

/// No splats: every list empty, so `set-splats` keeps every value.
fn nothing() -> Splats {
    Splats {
        positions: Vec::new(),
        scales: Vec::new(),
        rotations: Vec::new(),
        opacities: Vec::new(),
        colors: Vec::new(),
        sh_rest: Vec::new(),
    }
}
