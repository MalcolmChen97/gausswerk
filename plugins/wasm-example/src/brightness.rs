//! The Brightness panel: work handed to the GPU whose answer comes back to
//! the panel. "Count" asks for the splats a filter keeps (`ask-hits`),
//! "Measure" for a number per splat (`ask-values`); each answer comes to
//! `answered` a frame or more later, with the id the request was given,
//! and the panel shows it.
//!
//! Its sliders add to the selection, made again as they move but one undo
//! step (`replace-step`): "Brighter than" by a filter, once it's let go, and
//! "Darkest", among the splats measured, at every move. They share a key, so
//! each replaces the other's, until Keep starts another.

use std::sync::Mutex;

use gausswerk_plugin::editing::replace_step;
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::requests::{ask_hits, ask_values};

use crate::isolated::mask;
use crate::{BRIGHTER, thousands};

/// Each splat's brightness, its base color's luminance.
pub(crate) const LUMINANCE: &str = "
fn value(i: u32) -> f32 {
    return dot(splat_color(i), vec3<f32>(0.2126, 0.7152, 0.0722));
}
";

const SELECT: &str = "Select by Brightness";

/// What the panel waits for, and shows.
struct Brightness {
    /// The ids of the requests still to be answered.
    counting: Option<u64>,
    measuring: Option<u64>,
    shown: String,
    /// The splats measured, the darkest first.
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
    shown: String::new(),
    measured: Vec::new(),
    above: 0.5,
    darkest: 0.0,
    key: 0,
});

pub fn view(ui: &Ui) -> Result<(), String> {
    let state = BRIGHTNESS.lock().unwrap();
    let waiting = state.counting.is_some() || state.measuring.is_some();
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
            // The GPU takes a moment, in which nothing else can be edited.
            if event.done() {
                let filter = Shader::new(BRIGHTER);
                filter.set_params(&[(state.above as f32, 0.0, 0.0, 0.0)])?;
                let _step = replace_step(state.key, SELECT)?;
                selecting::select_by_filter(&filter, SelectionMode::Add, SELECT)?;
            }
        }
        "darkest" => {
            state.darkest = event.number().ok_or("not a number")?;
            let n = (state.measured.len() as f64 * state.darkest / 100.0).round() as usize;
            let darkest = mask(&state.measured[..n.min(state.measured.len())]);
            let _step = replace_step(state.key, SELECT)?;
            selecting::select(&darkest, SelectionMode::Add, SELECT)?;
        }
        "keep" => state.key += 1,
        id => return Err(format!("no widget {id}")),
    }
    Ok(())
}

pub fn answered(id: u64) -> Result<(), String> {
    let mut state = BRIGHTNESS.lock().unwrap();
    if state.counting == Some(id) {
        state.counting = None;
        let n = read_hits(id)?.len() as u32;
        state.shown = format!("{} splats brighter than grey", thousands(n));
    } else if state.measuring == Some(id) {
        state.measuring = None;
        // NaN for the splats that can't be selected.
        let mut values: Vec<(u32, f32)> = (0..)
            .zip(read_values(id)?)
            .filter(|(_, v)| !v.is_nan())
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
    }
    // Another id was asked for before a newer request replaced it.
    Ok(())
}
