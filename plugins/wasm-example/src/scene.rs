//! The scene's layers. Describe the Scene says what the document says of
//! its layers and its splats' states, read in chunks, in a passing message (a
//! menu item, and the same in a job, which reads the copy of the document a
//! job is lent). Hide Other Layers hides every layer but the active one and
//! keeps which in the scene's plugin data, for Show Hidden Layers to show
//! them again, with notices and a camera move. The events the plugin heard
//! are kept for a test to read.

use std::sync::Mutex;

use gausswerk_plugin::app_control::{Notice, move_camera, notify, set_active_layer, set_tool};
use gausswerk_plugin::editing::{commit_transform, set_layer_visible, set_plugin_data};
use gausswerk_plugin::host::{LayerKind, SplatState};
use gausswerk_plugin::prelude::*;

/// Where Hide Other Layers keeps the layers it hid: their indices, by
/// commas.
const HIDDEN: &str = "wasm-example/hidden";

/// The events heard, oldest first, as `Debug` prints what they say.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
