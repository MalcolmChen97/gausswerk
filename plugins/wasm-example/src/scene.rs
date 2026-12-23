//! The scene's layers. Describe the Scene says what the document says of
//! its layers and its splats' states, read in chunks, in a passing message (a
//! menu item, and the same in a job, which reads the copy of the document a
//! job is lent). Hide Other Layers hides every layer but the active one and
//! keeps which in the scene's plugin data, for Show Hidden Layers to show
//! them again, with notices and a camera move. The events the plugin heard
//! are kept for a test to read. Golden Hour sets the lighting by name, a
//! setting at a time, as one undo step; Scale to Meters moves the scene and
//! sets its units in one step (`open-step`).

use std::sync::Mutex;

use gausswerk_plugin::app_control::{
    move_camera, notify, notify_with_details, set_active_layer, set_active_object, set_tool,
};
use gausswerk_plugin::editing::{
    add_measurement, change_measurement, commit_transform, move_scene, open_step,
    remove_measurement, set_layer_visible, set_plugin_data, set_setting, set_units,
};
use gausswerk_plugin::host::{Measurement, SettingValue, SplatState};
use gausswerk_plugin::names::{measurement, object, setting};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::ObjectRef;

use crate::menu;

/// Where Hide Other Layers keeps the layers it hid: their indices, by
/// commas.
const HIDDEN: &str = "hidden";

/// The events heard, oldest first, as `Debug` prints what they say.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A low, warm sun that casts shadows: the settings with one label in a
/// row are one undo step.
pub(crate) fn golden_hour() -> Result<(), String> {
    let label = "Golden Hour";
    set_setting(setting::LIGHTING_SUN, &SettingValue::Flag(true), label)?;
    let low = SettingValue::Number(8.0);
    set_setting(setting::LIGHTING_SUN_ELEVATION, &low, label)?;
    let warm = SettingValue::Color((1.0, 0.55, 0.25));
    set_setting(setting::LIGHTING_SUN_COLOR, &warm, label)?;
    set_setting(setting::LIGHTING_SHADOWS, &SettingValue::Flag(true), label)?;
    Ok(())
}

/// Scales the scene to meters once its units are known (measured): a move
/// of the scene and its units as one undo step, as the app's Set length
/// makes them.
pub(crate) fn scale_to_meters(doc: &Document) -> Result<(), String> {
    let Some(per_meter) = doc.units_per_meter() else {
        return Err("the scene's units aren't known: measure a known length first".into());
    };
    if per_meter == 1.0 {
        return app_control::status("The scene is in meters already");
    }
    // Bound to a name: `let _ = ..` would drop the handle, and close the
    // step, at once. Dropping it closes the step, as the call's end would.
    let step = open_step("Scale to Meters")?;
    move_scene(
        (1.0, 0.0, 0.0, 0.0),
        1.0 / per_meter,
        (0.0, 0.0, 0.0),
        "Scale",
    )?;
    set_units(Some(1.0), "Units")?;
    drop(step);
    Ok(())
}

/// For the host's tests: reads the exposure, the measurements and the
/// active object, keeps a distance and a height, renames the first, makes
/// it the active object and removes the second, and brightens by a stop.
/// Then asks for a setting the app hasn't, which fails: its error is the
/// status, with what was read.
pub(crate) fn light_and_measure(doc: &Document) -> Result<(), String> {
    let Some(SettingValue::Number(exposure)) = doc.setting(setting::LIGHTING_EXPOSURE) else {
        return Err("no exposure".into());
    };
    let kept = doc.measurements().len() as u32;
    let active = doc.active_object().kind;
    let line = Measurement {
        name: "Line".into(),
        visible: true,
        kind: measurement::DISTANCE.into(),
        points: vec![(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)],
    };
    add_measurement(&line, "Add Line")?;
    let height = Measurement {
        name: "Height".into(),
        visible: false,
        kind: measurement::FROM_PLANE.into(),
        points: vec![(0.0, 0.0, 0.0), (0.0, 2.0, 0.0), (1.0, 3.0, 0.0)],
    };
    add_measurement(&height, "Add Height")?;
    let renamed = Measurement {
        name: "Renamed".into(),
        ..line
    };
    change_measurement(kept, &renamed, "Rename Line")?;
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

/// Hides each shown layer but the active one, and keeps which.
pub(crate) fn hide_others(doc: &Document) -> Result<(), String> {
    let label = "Hide Other Layers";
    let active = doc.active_layer();
    let mut hidden = Vec::new();
    for i in 0..doc.layer_count() {
        let Some(layer) = doc.layer(i) else {
            continue;
        };
        if i != active && layer.visible() && !layer.removed() {
            set_layer_visible(i, false, label)?;
            hidden.push(i.to_string());
        }
    }
    if hidden.is_empty() {
        notify(names::notice::INFO, "No other layer is shown")?;
        return Ok(());
    }
    set_plugin_data(HIDDEN, None, Some(&hidden.join(",")), label)?;
    notify(names::notice::DONE, &format!("Hid {} layers", hidden.len()))?;
    menu::can_show_hidden(true);
    Ok(())
}

/// Shows the layers Hide Other Layers hid, and frames the scene.
pub(crate) fn show_hidden(doc: &Document) -> Result<(), String> {
    let label = "Show Hidden Layers";
    let Some(hidden) = doc.plugin_data(HIDDEN, None) else {
        notify(names::notice::INFO, "Hide Other Layers hid nothing")?;
        menu::can_show_hidden(false);
        return Ok(());
    };
    let count = doc.layer_count();
    let layers = hidden.split(',').filter_map(|i| i.parse::<u32>().ok());
    for layer in layers.filter(|&l| l < count) {
        set_layer_visible(layer, true, label)?;
    }
    set_plugin_data(HIDDEN, None, None, label)?;
    move_camera(names::camera_move::FRAME_SCENE)?;
    notify(names::notice::DONE, "Showed the hidden layers")?;
    menu::can_show_hidden(false);
    Ok(())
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

/// The layers (each with its kind, splat count and whether it's shown),
/// the active one and where its origin is, the splats hidden, locked and
/// deleted, and the scene's scale and up axis.
pub(crate) fn describe(doc: &Document) -> Result<(), String> {
    let layers: Vec<Layer> = (0..doc.layer_count())
        .filter_map(|i| doc.layer(i))
        .collect();
    let mut counts = vec![0u32; layers.len()];
    let (mut hidden, mut locked, mut deleted) = (0, 0, 0);
    for (start, count) in chunks(doc.splat_count()) {
        for state in doc.states(start, count) {
            hidden += u32::from(state.contains(SplatState::HIDDEN));
            locked += u32::from(state.contains(SplatState::LOCKED));
            deleted += u32::from(state.contains(SplatState::DELETED));
        }
        for layer in doc.layer_of(start, count) {
            if let Some(n) = counts.get_mut(layer as usize) {
                *n += 1;
            }
        }
    }
    let listed: Vec<String> = layers
        .iter()
        .zip(&counts)
        .filter(|(l, _)| !l.removed())
        .map(|(l, n)| {
            let what = match l.kind() {
                LayerKind::Splats => format!("{n} splats"),
                LayerKind::Meshes => "meshes".into(),
                LayerKind::Other => l.kind_name(),
            };
            let shown = if l.visible() { "" } else { ", hidden" };
            format!("{} ({what}{shown})", l.name())
        })
        .collect();
    let active = match layers.get(doc.active_layer() as usize) {
        // The translation is the matrix's last column.
        Some(l) => format!("{} at {:?}", l.name(), &l.transform()[12..15]),
        None => "none".into(),
    };
    let scale = match doc.units_per_meter() {
        Some(units) => format!("{units} units a meter"),
        None => "scale unknown".into(),
    };
    // The axis nearest the scene's up direction.
    let (x, y, z) = doc.up();
    let axes = [("X", x), ("Y", y), ("Z", z)];
    let (axis, along) = axes
        .into_iter()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .expect("three axes");
    let sign = if along < 0.0 { "-" } else { "+" };
    app_control::status(&format!(
        "{}; active: {active}; {hidden} hidden, {locked} locked, {deleted} deleted; {scale}, \
         {sign}{axis} up",
        listed.join(", ")
    ))
}
