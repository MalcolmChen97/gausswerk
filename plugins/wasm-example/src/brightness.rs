//! The Brightness panel: work handed to the GPU whose answer comes back to
//! the panel. "Count" asks for the splats a filter keeps (`ask-hits`),
//! "Measure" for a number per splat (`ask-values`); each answer comes to
//! `answered` a frame or more later, with the id the request was given,
//! and the panel shows it.
//!
//! Its sliders add to the selection, made again as they move but one undo
//! step (`replace-step`): "Brighter than" by a filter, previewed until it's
//! let go (`replace-preview`), and "Darkest", among the active layer's splats
//! measured (a selection lies in that layer), at every move. They share a key, so each replaces the other's, until Keep
//! starts another.
//!
//! "Auto Level" previews what the GPU's answer is for: `answered` shows the
//! active layer as bright as makes its median splat mid-grey
//! (`open-preview`), until Apply makes it so or Cancel shows nothing.

use std::sync::Mutex;

use gausswerk_plugin::editing::{
    open_preview, open_step, replace_preview, replace_step, set_layer_setting,
};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::names::layer_setting::COLOR_BRIGHTNESS;
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::requests::{ask_hits, ask_values};

use crate::{BRIGHTER, thousands};

/// Each splat's brightness, its base color's luminance.
pub(crate) const LUMINANCE: &str = "
fn value(i: u32) -> f32 {
    return dot(splat_color(i), vec3<f32>(0.2126, 0.7152, 0.0722));
}
";

const SELECT: &str = "Select by Brightness";
const LEVEL: &str = "Auto Level";

/// What the panel waits for, and shows.
struct Brightness {
    /// The ids of the requests still to be answered.
    counting: Option<u64>,
    measuring: Option<u64>,
    leveling: Option<u64>,
    /// The layer Auto Level previews, and the brightness it shows it with.
    level: Option<(u32, f32)>,
    shown: String,
    /// The active layer's splats measured, the darkest first.
    measured: Vec<u32>,
    /// The sliders' values: a brightness, and a percentage.
    above: f64,
    darkest: f64,
    /// Which selection the sliders make again.
    key: u64,
}

static BRIGHTNESS: Mutex<Brightness> = Mutex::new(Brightness {
    counting: None,
    measuring: None,
    leveling: None,
    level: None,
    shown: String::new(),
    measured: Vec::new(),
    above: 0.5,
    darkest: 0.0,
    key: 0,
});

pub fn view(ui: &Ui) -> Result<(), String> {
    let state = BRIGHTNESS.lock().unwrap();
    let asked = [state.counting, state.measuring, state.leveling];
    let waiting = asked.iter().any(Option::is_some);
    ui.begin_row();
    ui.button("count", "Count");
    ui.button("measure", "Measure");
    ui.end();
    ui.text(if waiting {
        "Working on it..."
    } else {
        &state.shown
    });
    ui.slider("above", "Brighter than", state.above, 0.0, 1.0);
    if !state.measured.is_empty() {
        ui.slider("darkest", "Darkest %", state.darkest, 0.0, 100.0);
    }
    let keep = ui.button("keep", "Keep");
    keep.set_hint("Keeps this selection: the sliders add to it, as a step of its own.");
    ui.begin_row();
    match state.level {
        None => {
            let level = ui.button("level", LEVEL);
            level.set_hint("Shows the active layer with its median splat mid-grey.");
        }
        Some((_, brightness)) => {
            ui.text(&format!("Brightness ×{brightness:.2}"));
            ui.button("apply", "Apply");
            ui.button("cancel", "Cancel");
        }
    }
    ui.end();
    Ok(())
}

pub fn update(event: &Event) -> Result<(), String> {
    let mut state = BRIGHTNESS.lock().unwrap();
    match event.id().as_str() {
        "count" => {
            let filter = Shader::new(BRIGHTER);
            filter.set_params(&[(0.5, 0.0, 0.0, 0.0)])?;
            state.counting = Some(ask_hits(&filter)?);
        }
        "measure" => state.measuring = Some(ask_values(&Shader::new(LUMINANCE))?),
        "above" => {
            state.above = event.number().ok_or("not a number")?;
            let filter = Shader::new(BRIGHTER);
            filter.set_params(&[(state.above as f32, 0.0, 0.0, 0.0)])?;
            let _step = match event.done() {
                true => replace_step(state.key, SELECT)?,
                false => replace_preview(state.key)?,
            };
            selecting::select_by_filter(&filter, SelectionMode::Add, SELECT)?;
        }
        "darkest" => {
            state.darkest = event.number().ok_or("not a number")?;
            let n = (state.measured.len() as f64 * state.darkest / 100.0).round() as usize;
            let darkest = &state.measured[..n.min(state.measured.len())];
            let darkest = SplatSet::Mask(mask(darkest));
            let _step = replace_step(state.key, SELECT)?;
            selecting::select(&darkest, SelectionMode::Add, SELECT)?;
        }
        "keep" => state.key += 1,
        "level" => state.leveling = Some(ask_values(&Shader::new(LUMINANCE))?),
        // The edit takes the preview's place.
        "apply" => {
            if let Some(level) = state.level.take() {
                let _step = open_step(LEVEL)?;
                set_level(level)?;
            }
        }
        // Closed at once, without edits: it shows nothing.
        "cancel" => {
            state.level = None;
            drop(open_preview()?);
        }
        id => return Err(format!("no widget {id}")),
    }
    Ok(())
}

/// Sets a layer's brightness: in a preview, shows it.
fn set_level((layer, brightness): (u32, f32)) -> Result<(), String> {
    let value = SettingValue::Number(brightness);
    set_layer_setting(layer, COLOR_BRIGHTNESS, &value, LEVEL)
}

pub fn answered(id: u64, doc: &Document) -> Result<(), String> {
    let mut state = BRIGHTNESS.lock().unwrap();
    if state.counting == Some(id) {
        state.counting = None;
        let n = read_hits(id)?.len() as u32;
        state.shown = format!("{} splats brighter than grey", thousands(n));
    } else if state.measuring == Some(id) {
        state.measuring = None;
        // NaN for the splats that can't be selected.
        let layer = doc.active_layer();
        let layers = doc.layer_of(0, doc.splat_count());
        let mut values: Vec<(u32, f32)> = ((0..).zip(read_values(id)?))
            .zip(layers)
            .filter(|((_, v), of)| !v.is_nan() && *of == layer)
            .map(|(measured, _)| measured)
            .collect();
        values.sort_by(|(_, a), (_, b)| a.total_cmp(b));
        state.shown = match values.as_slice() {
            [] => "No splats to measure".into(),
            [(_, lowest), .., (_, highest)] | [(_, lowest @ highest)] => format!(
                "Brightness {lowest:.2} to {highest:.2}, median {:.2}",
                values[values.len() / 2].1
            ),
        };
        state.measured = values.into_iter().map(|(i, _)| i).collect();
    } else if state.leveling == Some(id) {
        state.leveling = None;
        let layer = doc.active_layer();
        let layers = doc.layer_of(0, doc.splat_count());
        let mut values: Vec<f32> = (read_values(id)?.into_iter().zip(layers))
            .filter(|(v, of)| !v.is_nan() && *of == layer)
            .map(|(v, _)| v)
            .collect();
        values.sort_by(f32::total_cmp);
        let Some(median) = values.get(values.len() / 2).filter(|m| **m > 0.0) else {
            state.shown = "No splats to level".into();
            return Ok(());
        };
        let level = (layer, (0.5 / median).clamp(0.1, 4.0));
        let _shown = open_preview()?;
        set_level(level)?;
        state.level = Some(level);
    }
    // Another id was asked for before a newer request replaced it.
    Ok(())
}
