//! Menu items that edit the splats themselves, through the `editing`
//! interface: each call asks for edits, which the app makes (with undo)
//! once the call returns, in the order asked.

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::{
    NewLayer, StateChange, add_layer, change_states, set_splats,
};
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
        ..Splats::default()
    };
    set_splats(&selected, &values, "Grey Out Selection")?;
    Ok(())
}

/// Halves the selected splats' higher SH coefficients, so their color
/// changes half as much with the view. Run as a job, which has to ask for
/// them.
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
        ..Splats::default()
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
        let mask = doc.selected(start, count);
        let chunk = (start..).zip(bits(&mask));
        selected.extend(chunk.filter(|(_, on)| *on).map(|(i, _)| i));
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
        let mut splats = Splats::default();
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
