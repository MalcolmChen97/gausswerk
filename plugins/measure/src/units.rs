//! The Scene's Units section: how many scene units make a meter, which
//! lengths are given in (Measure, Align) and walking sizes the player by.
//! Scans come in arbitrary units; Set length (the tool) sets them from one
//! measurement, this section by hand.

use gausswerk_plugin::editing::set_units;
use gausswerk_plugin::prelude::*;

use crate::geometry::format_length;

pub const ID: &str = "units";

/// The range offered, as walking's.
const RANGE: (f64, f64) = (1e-3, 1e3);

pub fn register(app: &Registrar) -> Result<(), String> {
    let applies_to = [names::applies_to::SCENE.to_owned()];
    app.add_panel(ID, "Units")?
        .set_section(names::section_group::PLACEMENT, &applies_to, 0)
}

/// A unit's length, or that it isn't known.
pub fn row(row: &SectionRow, doc: &Document) {
    let set = doc.units_per_meter();
    row.set_summary(&match set {
        Some(units) => format!("1 unit = {}", format_length(1.0, Some(units))),
        None => "Not set".to_owned(),
    });
    row.set_edited(set.is_some());
    row.set_resettable(set.is_some());
}

pub fn reset() -> Result<(), String> {
    set_units(None, "Reset Units")
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let set = doc.units_per_meter();
    if set.is_none() {
        ui.text(
            "Not set: lengths are in scene units, and walking guesses the scale from the \
             scene's size. Set it here, or from one measurement with Measure's Set length.",
        );
    }
    // Unset, the slider shows 1 (as many units as meters).
    let value = set.map_or(1.0, f64::from);
    let slider = ui.slider("per-meter", "Units per meter", value, RANGE.0, RANGE.1);
    slider.set_logarithmic(true)?;
    slider.set_hint(
        "How many scene units make one meter. A larger value means the scene is smaller in \
         meters, so a walking player is bigger in it. Saved with the project; the wheel \
         changes it while walking.",
    );
    Ok(())
}

/// The slider, once let go: one undoable edit.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let (Some(value), true) = (event.number(), event.done()) else {
        return Ok(());
    };
    let per_meter = Some(value.clamp(RANGE.0, RANGE.1) as f32);
    if doc.units_per_meter() == per_meter {
        return Ok(());
    }
    set_units(per_meter, "Set Units")
}
