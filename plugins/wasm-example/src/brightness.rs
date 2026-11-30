//! The Brightness panel: work handed to the GPU whose answer comes back to
//! the panel. "Count" asks for the splats a filter keeps (`ask-hits`),
//! "Measure" for a number per splat (`ask-values`); each answer comes to
//! `answered` a frame or more later, with the id the request was given,
//! and the panel shows it.

use std::sync::Mutex;

use gausswerk_plugin::requests::{ask_hits, ask_values};
use gausswerk_plugin::{read_hits, read_values};

use crate::exports::gausswerk::plugin::panels::{Event, Value, Widget, WidgetKind};
use crate::gausswerk::plugin::types::{Action, Shader};
use crate::{BRIGHTER, thousands, widget};

/// Each splat's brightness, its base color's luminance.
pub(crate) const LUMINANCE: &str = "
fn value(i: u32) -> f32 {
    return dot(splat_color(i), vec3<f32>(0.2126, 0.7152, 0.0722));
}
";

/// What the panel waits for, and shows.
struct Brightness {
    /// The ids of the requests still to be answered.
    counting: Option<u64>,
    measuring: Option<u64>,
    shown: String,
}

static BRIGHTNESS: Mutex<Brightness> = Mutex::new(Brightness {
    counting: None,
    measuring: None,
    shown: String::new(),
});

pub fn view() -> Vec<Widget> {
    let state = BRIGHTNESS.lock().unwrap();
    let waiting = state.counting.is_some() || state.measuring.is_some();
    vec![
        widget("row", "", WidgetKind::Row),
        widget("count", "Count", WidgetKind::Button),
        widget("measure", "Measure", WidgetKind::Button),
        widget("", "", WidgetKind::End),
        widget(
            "shown",
            if waiting {
                "Working on it..."
            } else {
                &state.shown
            },
            WidgetKind::Text,
        ),
    ]
}

pub fn update(event: Event) -> Result<Vec<Action>, String> {
    let mut state = BRIGHTNESS.lock().unwrap();
    match (event.id.as_str(), event.value) {
        ("count", Value::Clicked) => {
            let filter = Shader {
                source: BRIGHTER.into(),
                params: vec![(0.5, 0.0, 0.0, 0.0)],
            };
            state.counting = Some(ask_hits(&filter)?);
        }
        ("measure", Value::Clicked) => {
            let shader = Shader {
                source: LUMINANCE.into(),
                params: Vec::new(),
            };
            state.measuring = Some(ask_values(&shader)?);
        }
        (id, _) => return Err(format!("no widget {id}")),
    }
    Ok(Vec::new())
}

pub fn answered(id: u64) -> Result<Vec<Action>, String> {
    let mut state = BRIGHTNESS.lock().unwrap();
    if state.counting == Some(id) {
        state.counting = None;
        let n = read_hits(id)?.len() as u32;
        state.shown = format!("{} splats brighter than grey", thousands(n));
    } else if state.measuring == Some(id) {
        state.measuring = None;
        // NaN for the splats that can't be selected.
        let mut values: Vec<f32> = read_values(id)?
            .into_iter()
            .filter(|v| !v.is_nan())
            .collect();
        values.sort_by(f32::total_cmp);
        state.shown = match values.as_slice() {
            [] => "No splats to measure".into(),
            [lowest, .., highest] | [lowest @ highest] => format!(
                "Brightness {lowest:.2} to {highest:.2}, median {:.2}",
                values[values.len() / 2]
            ),
        };
    }
    // Another id was asked for before a newer request replaced it.
    Ok(Vec::new())
}
