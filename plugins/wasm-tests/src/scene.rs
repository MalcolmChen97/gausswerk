//! The document as a job reads it, measurements and settings, one of each
//! request of the app, and the events heard.

use std::sync::Mutex;

use gausswerk_plugin::app_control::{
    move_camera, notify_with_details, set_active_layer, set_active_object, set_tool,
};
use gausswerk_plugin::editing::{
    add_measurement, change_measurement, commit_transform, make_measurement, remove_measurement,
    set_setting,
};
use gausswerk_plugin::host::{SettingValue, SplatState};
use gausswerk_plugin::names::{measurement, object, setting};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::ObjectRef;

/// The events heard, oldest first, as `Debug` prints what they say.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Says what the document says of its layers, the splats' layers and states,
/// the scale and the up axis.
pub(crate) fn describe(doc: &Document) -> Result<(), String> {
    let layers: Vec<Layer> = (0..doc.layer_count())
        .filter_map(|i| doc.layer(i))
        .collect();
    let shown = |l: &Layer| if l.visible() { "shown" } else { "hidden" };
    let named: Vec<String> = (layers.iter())
        .map(|l| format!("{} {}", l.name(), shown(l)))
        .collect();
    let mut splats = vec![0u32; layers.len()];
    let (mut hidden, mut locked, mut deleted) = (0, 0, 0);
    for (start, count) in chunks(doc.splat_count()) {
        for layer in doc.layer_of(start, count) {
            splats[layer as usize] += 1;
        }
        for state in doc.states(start, count) {
            hidden += u32::from(state.contains(SplatState::HIDDEN));
            locked += u32::from(state.contains(SplatState::LOCKED));
            deleted += u32::from(state.contains(SplatState::DELETED));
        }
    }
    let active = &layers[doc.active_layer() as usize];
    app_control::status(&format!(
        "{}; {} active at {:?}; {splats:?} splats; {hidden} hidden, {locked} locked, \
         {deleted} deleted; {:?} units a meter; {:?} up",
        named.join(", "),
        active.name(),
        &active.transform()[12..15],
        doc.units_per_meter(),
        doc.up()
    ))
}

/// Reads the exposure, the measurements and the active object, keeps a
/// distance and a height, renames the first, makes it the active object and
/// removes the second, and brightens by a stop.
/// Then asks for a setting the app hasn't, which fails: its error is the
/// status, with what was read.
pub(crate) fn light_and_measure(doc: &Document) -> Result<(), String> {
    let Some(SettingValue::Number(exposure)) = doc.setting(setting::LIGHTING_EXPOSURE) else {
        return Err("no exposure".into());
    };
    let kept = doc.measurements().len() as u32;
    let active = doc.active_object().kind;
    let ends = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)];
    let line = make_measurement("Line", measurement::DISTANCE, &ends)?;
    add_measurement(&line, "Add Line")?;
    let height = make_measurement("Height", measurement::DISTANCE, &ends)?;
    let plane = [(0.0, 0.0, 0.0), (0.0, 2.0, 0.0), (1.0, 3.0, 0.0)];
    height.set_points(measurement::FROM_PLANE, &plane)?;
    height.set_visible(false);
    add_measurement(&height, "Add Height")?;
    line.set_name("Renamed");
    change_measurement(kept, &line, "Rename Line")?;
    let line = ObjectRef {
        kind: object::MEASUREMENT.into(),
        at: vec![kept],
    };
    set_active_object(&line)?;
    remove_measurement(kept + 1, "Remove Height")?;
    set_setting(
        setting::LIGHTING_EXPOSURE,
        &SettingValue::Number(exposure + 1.0),
        "Brighter",
    )?;
    let failed = set_setting("lighting.fog", &SettingValue::Flag(true), "Fog").unwrap_err();
    app_control::status(&format!(
        "exposure {exposure}, {kept} kept, {active} active; {failed}"
    ))
}

/// Asks the app for one of each request: the first layer, Box Select, a
/// camera move, a move of what's selected by (1, 0, 0) and a notice; and
/// says why a camera move it doesn't know fails.
pub(crate) fn ask_app() -> Result<(), String> {
    set_active_layer(0)?;
    set_tool(Some(names::tool::GAUSSWERK_SELECT_BOX_SELECT))?;
    move_camera(names::camera_move::FRAME_SELECTION)?;
    let mut delta = [0.0f32; 16];
    for i in [0, 5, 10, 15] {
        delta[i] = 1.0;
    }
    delta[12] = 1.0;
    commit_transform(&delta, "Move Right")?;
    notify_with_details(
        names::notice::WARNING,
        "Asked the app",
        "It does what was asked once this call returns",
    )?;
    let spin = move_camera("spin").err().unwrap_or_default();
    app_control::status(&spin)
}

/// Keeps what happened, the last 20 events.
pub(crate) fn hear(happened: Happened) {
    let mut heard = HEARD.lock().unwrap();
    heard.push(format!("{happened:?}"));
    let over = heard.len().saturating_sub(20);
    heard.drain(..over);
}

/// The events heard, by "; ".
pub(crate) fn heard() -> Result<(), String> {
    app_control::status(&HEARD.lock().unwrap().join("; "))
}
