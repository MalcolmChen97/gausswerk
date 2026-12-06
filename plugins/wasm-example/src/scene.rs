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

use gausswerk_plugin::app_control::{Notice, move_camera, notify, set_active_layer, set_tool};
use gausswerk_plugin::editing::{
    add_measurement, change_measurement, commit_transform, move_scene, open_step,
    remove_measurement, set_layer_visible, set_plugin_data, set_setting, set_units,
};
use gausswerk_plugin::host::{LayerKind, Measurement, SettingValue, SplatState};
use gausswerk_plugin::prelude::*;

/// Where Hide Other Layers keeps the layers it hid: their indices, by
/// commas.
const HIDDEN: &str = "wasm-example/hidden";

/// The events heard, oldest first, as `Debug` prints what they say.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A low, warm sun that casts shadows: the settings with one label in a
/// row are one undo step.
pub(crate) fn golden_hour() -> Result<Vec<Action>, String> {
    let label = "Golden Hour";
    set_setting("lighting.sun", &SettingValue::Flag(true), label)?;
    set_setting("lighting.sun-elevation", &SettingValue::Number(8.0), label)?;
    let warm = SettingValue::Color((1.0, 0.55, 0.25));
    set_setting("lighting.sun-color", &warm, label)?;
    set_setting("lighting.shadows", &SettingValue::Flag(true), label)?;
    Ok(Vec::new())
}

/// Scales the scene to meters once its units are known (measured): a move
/// of the scene and its units as one undo step, as the app's Set length
/// makes them.
pub(crate) fn scale_to_meters(doc: &Document) -> Result<Vec<Action>, String> {
    let Some(per_meter) = doc.units_per_meter() else {
        return Err("the scene's units aren't known: measure a known length first".into());
    };
    if per_meter == 1.0 {
        return Ok(vec![Action::Status(
            "The scene is in meters already".into(),
        )]);
    }
    // Bound to a name: `let _ = ..` would drop the handle, and close the
    // step, at once. Dropping it closes the step, as the call's end would.
    let step = open_step("Scale to Meters")?;
    move_scene(&[1.0, 0.0, 0.0, 0.0], 1.0 / per_meter, &[0.0; 3], "Scale")?;
    set_units(Some(1.0), "Units")?;
    drop(step);
    Ok(Vec::new())
}

/// For the host's tests: reads the exposure and the measurements, keeps a
/// distance and a height, renames the first and removes the second, and
/// brightens by a stop. Then asks for a setting the app hasn't, which
/// fails: its error is the status, with what was read.
pub(crate) fn light_and_measure(doc: &Document) -> Result<Vec<Action>, String> {
    let Some(SettingValue::Number(exposure)) = doc.setting("lighting.exposure") else {
        return Err("no exposure".into());
    };
    let kept = doc.measurements().len() as u32;
    let line = Measurement {
        name: "Line".into(),
        visible: true,
        kind: "distance".into(),
        points: vec![(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)],
    };
    add_measurement(&line, "Add Line")?;
    let height = Measurement {
        name: "Height".into(),
        visible: false,
        kind: "from-plane".into(),
        points: vec![(0.0, 0.0, 0.0), (0.0, 2.0, 0.0), (1.0, 3.0, 0.0)],
    };
    add_measurement(&height, "Add Height")?;
    let renamed = Measurement {
        name: "Renamed".into(),
        ..line
    };
    change_measurement(kept, &renamed, "Rename Line")?;
    remove_measurement(kept + 1, "Remove Height")?;
    set_setting(
        "lighting.exposure",
        &SettingValue::Number(exposure + 1.0),
        "Brighter",
    )?;
    let failed = set_setting("lighting.fog", &SettingValue::Flag(true), "Fog").unwrap_err();
    Ok(vec![Action::Status(format!(
        "exposure {exposure}, {kept} kept; {failed}"
    ))])
}

/// Hides each shown layer but the active one, and keeps which.
pub(crate) fn hide_others(doc: &Document) -> Result<Vec<Action>, String> {
    let label = "Hide Other Layers";
    let active = doc.active_layer();
    let mut hidden = Vec::new();
    for (i, layer) in doc.layers().iter().enumerate() {
        let i = i as u32;
        if i != active && layer.visible && !layer.removed {
            set_layer_visible(i, false, label)?;
            hidden.push(i.to_string());
        }
    }
    if hidden.is_empty() {
        notify(Notice::Info, "No other layer is shown")?;
        return Ok(Vec::new());
    }
    set_plugin_data(HIDDEN, None, Some(&hidden.join(",")), label)?;
    notify(Notice::Done, &format!("Hid {} layers", hidden.len()))?;
    Ok(Vec::new())
}

/// Shows the layers Hide Other Layers hid, and frames the scene.
pub(crate) fn show_hidden(doc: &Document) -> Result<Vec<Action>, String> {
    let label = "Show Hidden Layers";
    let Some(hidden) = doc.plugin_data(HIDDEN, None) else {
        notify(Notice::Info, "Hide Other Layers hid nothing")?;
        return Ok(Vec::new());
    };
    let count = doc.layers().len() as u32;
    let layers = hidden.split(',').filter_map(|i| i.parse::<u32>().ok());
    for layer in layers.filter(|&l| l < count) {
        set_layer_visible(layer, true, label)?;
    }
    set_plugin_data(HIDDEN, None, None, label)?;
    move_camera("frame-scene")?;
    notify(Notice::Done, "Showed the hidden layers")?;
    Ok(Vec::new())
}

/// Asks the app for one of each request: the first layer, Box Select, a
/// camera move, a move of what's selected by (1, 0, 0) and a notice; and
/// says why a camera move it doesn't know fails.
pub(crate) fn ask_app() -> Result<Vec<Action>, String> {
    set_active_layer(0)?;
    set_tool(Some("Box Select"))?;
    move_camera("frame-selection")?;
    let mut delta = [0.0f32; 16];
    for i in [0, 5, 10, 15] {
        delta[i] = 1.0;
    }
    delta[12] = 1.0;
    commit_transform(&delta, "Move Right")?;
    notify(Notice::Info, "Asked the app")?;
    let spin = move_camera("spin").err().unwrap_or_default();
    Ok(vec![Action::Status(spin)])
}

/// Keeps what `events` say happened, the last 20.
pub(crate) fn hear(events: Vec<AppEvent>) {
    let mut heard = HEARD.lock().unwrap();
    heard.extend(events.iter().map(|e| format!("{:?}", e.happened())));
    let over = heard.len().saturating_sub(20);
    heard.drain(..over);
}

/// The events heard, by "; ".
pub(crate) fn heard() -> Vec<Action> {
    vec![Action::Status(HEARD.lock().unwrap().join("; "))]
}

/// The layers (each with its kind, splat count and whether it's shown),
/// the active one and where its origin is, the splats hidden, locked and
/// deleted, and the scene's scale.
pub(crate) fn describe(doc: &Document) -> Vec<Action> {
    let layers = doc.layers();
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
        .filter(|(l, _)| !l.removed)
        .map(|(l, n)| {
            let what = match l.kind {
                LayerKind::Splats => format!("{n} splats"),
                LayerKind::Meshes => "meshes".into(),
            };
            let shown = if l.visible { "" } else { ", hidden" };
            format!("{} ({what}{shown})", l.name)
        })
        .collect();
    let active = match layers.get(doc.active_layer() as usize) {
        // The translation is the matrix's last column.
        Some(l) => format!("{} at {:?}", l.name, &l.transform[12..15]),
        None => "none".into(),
    };
    let scale = match doc.units_per_meter() {
        Some(units) => format!("{units} units a meter"),
        None => "scale unknown".into(),
    };
    vec![Action::Status(format!(
        "{}; active: {active}; {hidden} hidden, {locked} locked, {deleted} deleted; {scale}",
        listed.join(", ")
    ))]
}
