//! Menu items that edit the splats themselves, through the `editing`
//! interface: each call asks for edits, which the app makes (with undo)
//! once the call returns, before the actions it returns.

use crate::gausswerk::plugin::editing::{StateChange, add_layer, change_states, set_splats};
use crate::gausswerk::plugin::splat_io::Splats;
use crate::gausswerk::plugin::types::{Action, SelectionMode};
use crate::{Document, chunks, faint, thousands};

pub fn delete_faint(doc: &Document) -> Result<Vec<Action>, String> {
    let faint = faint(doc);
    let n = faint.len() as u32;
    change_states(&faint, StateChange::Delete, "Delete Faint Splats")?;
    Ok(vec![Action::Status(format!(
        "{} faint splats deleted",
        thousands(n)
    ))])
}

/// Sets the selected splats' base color to mid grey (a DC coefficient of
/// 0), and their view-dependent color to none.
pub fn grey_out(doc: &Document) -> Result<Vec<Action>, String> {
    let mut selected = Vec::new();
    for (start, count) in chunks(doc.splat_count()) {
        let flags = doc.selected(start, count);
        selected.extend((0..count).filter(|&k| flags[k as usize]).map(|k| start + k));
    }
    if selected.is_empty() {
        return Err("nothing selected".into());
    }
    let n = selected.len();
    let values = Splats {
        colors: vec![0.0; 3 * n],
        sh_rest: vec![0.0; doc.sh_rest_count() as usize * n],
        ..nothing()
    };
    set_splats(&selected, &values, "Grey Out Selection")?;
    Ok(Vec::new())
}

/// Three rows of splats from the origin along x, y and z, in red, green
/// and blue, as a new layer.
pub fn add_axes() -> Result<Vec<Action>, String> {
    const PER_AXIS: usize = 20;
    let mut splats = nothing();
    for axis in 0..3 {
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
    }
    add_layer("Axes", &splats, false, "Add Axis Splats")?;
    Ok(vec![Action::Status(format!(
        "{} splats added",
        3 * PER_AXIS
    ))])
}

/// Asks for an edit whose lists don't agree: it fails, and so does the
/// call (with `?`).
pub fn bad_edit() -> Result<Vec<Action>, String> {
    let values = Splats {
        opacities: vec![0.0; 2],
        ..nothing()
    };
    set_splats(&[1, 2, 3], &values, "Bad Edit")?;
    Ok(Vec::new())
}

/// Deletes splats 3 and 4, then adds 3, 4 and 5 to the selection: the
/// selection is made after the delete, so only 5 is selected.
pub fn delete_then_select() -> Result<Vec<Action>, String> {
    change_states(&[3, 4], StateChange::Delete, "Delete Two")?;
    Ok(vec![Action::Select((
        vec![3, 4, 5],
        SelectionMode::Add,
        "Select Three".into(),
    ))])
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
