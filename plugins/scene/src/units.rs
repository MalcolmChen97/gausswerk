//! The Scene's Units section: how many scene units make a meter, which
//! lengths are given in (Measure, Align) and walking sizes the player by.
//! Scans come in arbitrary units; Measure's Set length sets them from one
//! measurement, this section by hand.

use std::cell::Cell;

use gausswerk_plugin::editing::set_units;
use gausswerk_plugin::maths::format_length;
use gausswerk_plugin::prelude::*;

pub const ID: &str = "units";

/// The range offered, as walking's.
const RANGE: (f64, f64) = (1e-3, 1e3);

thread_local! {
    /// The value being dragged, committed as one edit once it's let go.
    static DRAGGING: Cell<Option<f32>> = const { Cell::new(None) };
}

pub fn register(app: &Registrar) -> Result<(), String> {
    let panel = app.add_panel(ID, "Units")?;
    panel.set_description("How many scene units make a meter: the scene's real-world size.")?;
    let keywords = ["scale", "meters", "size", "units per meter", "real world"];
    panel.set_keywords(&keywords.map(String::from))?;
    panel.set_icon(names::icon::RULER)?;
    panel.set_order(0)?;
    let applies_to = [names::applies_to::SCENE.to_owned()];
    panel.set_section(names::section_group::PLACEMENT, &applies_to)
}

/// A unit's length, or that it isn't known.
pub fn row(row: &SectionRow, doc: &Document) {
    let units = doc.units_per_meter();
    row.set_summary(&match units {
        Some(_) => format!("1 unit = {}", format_length(1.0, units)),
        None => "Not set".to_owned(),
    });
    row.set_edited(units.is_some());
    row.set_resettable(true);
}

pub fn reset() -> Result<(), String> {
    set_units(None, "Reset Units")
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let set = doc.units_per_meter();
    if set.is_none() {
        ui.note(
            "Not set: lengths are in scene units, and walking guesses the scale from the scene's \
             size. Set it here, or from one measurement with Measure's Set length.",
        );
    }
    // Unset, the slider shows 1 (as many units as meters).
    let per_meter = DRAGGING.get().or(set).unwrap_or(1.0);
    let (min, max) = RANGE;
    let slider = ui.slider("per-meter", "Units per meter", per_meter.into(), min, max);
    slider.set_logarithmic(true)?;
    slider.set_hint(
        "How many scene units make one meter. A larger value means the scene is smaller in \
         meters, so a walking player is bigger in it. Saved with the project; the wheel changes \
         it while walking.",
    );
    if set.is_some() {
        slider.set_reset("not set")?;
    }
    Ok(())
}

pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let per_meter = match event.reset() {
        true => None,
        false => Some(event.number().ok_or("not a number")? as f32),
    };
    if !event.done() {
        DRAGGING.set(per_meter);
        return Ok(());
    }
    DRAGGING.set(None);
    if doc.units_per_meter() == per_meter {
        return Ok(());
    }
    set_units(per_meter, "Set Units")
}
