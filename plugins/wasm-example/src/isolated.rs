//! The Isolated Splats panel: finds splats with no other within a
//! distance, then shows how bright they are and offers to select or delete
//! them. It chains the ways a plugin hears back from the app:
//!
//! 1. Finding neighbours takes a while for a large cloud, so the panel only
//!    asks for a job (`start-job`), which the app runs on a worker thread,
//!    in a fresh instance of this plugin, with its progress shown and a
//!    button to cancel it. The panel asks to hear when it ends
//!    (`ask-job-ended`).
//! 2. The job's instance is gone by then, so it hands back what it found,
//!    the splats' indices (`hand-back`), which `answered` reads with how
//!    the job ended (`job-ended`, `job-result`).
//! 3. `answered` asks the GPU for every splat's brightness
//!    (`ask-values`), whose answer comes to `answered` again, and the
//!    panel plots the found splats' among it.
//! 4. Select Them and Delete Them name the found splats by a mask
//!    (`select-set`, `change-set-states`), worked out when the edit is
//!    made. Indices hold until the scene is saved, so the mask still names
//!    them after other edits.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::brightness::LUMINANCE;
use crate::exports::gausswerk::plugin::panels::{
    Event, Number, Plot, Series, Value, Widget, WidgetKind,
};
use crate::gausswerk::plugin::editing::{
    SplatSet, StateChange, change_set_states, change_states, select_set,
};
use crate::gausswerk::plugin::job_control::{Progress, hand_back, start_job};
use crate::gausswerk::plugin::requests::{JobEnd, ask_job_ended, ask_values, job_ended};
use crate::gausswerk::plugin::types::{Action, SelectionMode, Shader};
use crate::{Document, chunks, hint, read_job_result, read_values, thousands, widget};

/// The bars of the brightness plot, over 0 to 1.
const BARS: usize = 10;

/// What the panel waits for and shows.
struct Isolated {
    /// The distance, in world units. Only the panel's instance has it: the
    /// job gets it as its input.
    distance: f64,
    /// The id of the job's end, until it has come.
    finding: Option<u64>,
    /// The id of the brightness asked of the GPU, until it has come.
    measuring: Option<u64>,
    /// The splats the last job found.
    found: Vec<u32>,
    /// How many of them are how bright, by tenths; none until measured.
    bars: Option<[u32; BARS]>,
    /// Why there's nothing to show (the job failed or was cancelled).
    note: String,
}

static ISOLATED: Mutex<Isolated> = Mutex::new(Isolated {
    distance: 0.05,
    finding: None,
    measuring: None,
    found: Vec::new(),
    bars: None,
    note: String::new(),
});

pub fn view() -> Vec<Widget> {
    let state = ISOLATED.lock().unwrap();
    let distance = state.distance;
    let mut widgets = vec![
        widget(
            "about",
            "Finds splats with no other within the distance, in the background.",
            WidgetKind::Text,
        ),
        // A number rather than a slider: a scene's size can be anything.
        widget(
            "distance",
            "Distance",
            WidgetKind::Number(Number {
                value: distance,
                min: Some(0.001),
                max: Some(1000.0),
                // A hundredth of the distance per point dragged, whatever
                // its size.
                speed: distance / 100.0,
                decimals: None,
                suffix: String::new(),
            }),
        ),
        hint(
            widget("find", "Find Isolated", WidgetKind::Button),
            "Only visible splats count as neighbours",
        ),
    ];
    let shown = if state.finding.is_some() {
        "Looking...".to_owned()
    } else if !state.note.is_empty() {
        state.note.clone()
    } else if state.measuring.is_some() {
        format!("Found {}. Measuring them...", thousands(state.found.len() as u32))
    } else {
        format!("Found {}.", thousands(state.found.len() as u32))
    };
    let looked = state.finding.is_some() || state.bars.is_some() || state.measuring.is_some();
    if looked || !state.note.is_empty() {
        widgets.push(widget("shown", &shown, WidgetKind::Text));
    }
    if let Some(bars) = state.bars.filter(|_| state.finding.is_none()) {
        widgets.push(plot(&bars));
    }
    if state.finding.is_none() && !state.found.is_empty() {
        widgets.extend([
            widget("row", "", WidgetKind::Row),
            widget("select-found", "Select Them", WidgetKind::Button),
            widget("delete-found", "Delete Them", WidgetKind::Button),
            widget("end", "", WidgetKind::End),
        ]);
    }
    widgets
}

/// How many of the found splats are how bright, as a line over the bars'
/// middles.
fn plot(bars: &[u32; BARS]) -> Widget {
    let points = (bars.iter().enumerate())
        .map(|(k, &n)| ((k as f64 + 0.5) / BARS as f64, f64::from(n)))
        .collect();
    widget(
        "brightness",
        "Their brightness",
        WidgetKind::Plot(Plot {
            series: vec![Series {
                name: "Splats".into(),
                color: (1.0, 0.8, 0.1),
                points,
            }],
            x_label: "Brightness".into(),
            y_label: "Splats".into(),
            height: 80.0,
        }),
    )
}

/// The end of the job the panel started, or the brightness it asked for
/// then, if `id` is one of them.
pub fn answered(id: u64) -> Option<Result<Vec<Action>, String>> {
    let mut state = ISOLATED.lock().unwrap();
    if state.finding == Some(id) {
        state.finding = None;
        return Some(job_done(&mut state, id));
    }
    if state.measuring == Some(id) {
        state.measuring = None;
        return Some(measured(&mut state, id));
    }
    None
}

/// Reads what the job found, and asks the GPU how bright it is.
fn job_done(state: &mut Isolated, id: u64) -> Result<Vec<Action>, String> {
    match job_ended(id)? {
        JobEnd::Done(_) => {
            let bytes = read_job_result(id)?;
            let (indices, _) = bytes.as_chunks::<4>();
            state.found = indices.iter().map(|&b| u32::from_le_bytes(b)).collect();
            if !state.found.is_empty() {
                let shader = Shader {
                    source: LUMINANCE.into(),
                    params: Vec::new(),
                };
                state.measuring = Some(ask_values(&shader)?);
            }
        }
        JobEnd::Failed(why) => state.note = format!("Failed: {why}"),
        JobEnd::Cancelled => state.note = "Cancelled.".into(),
    }
    Ok(Vec::new())
}

/// Counts the found splats by brightness, from every splat's.
fn measured(state: &mut Isolated, id: u64) -> Result<Vec<Action>, String> {
    let values = read_values(id)?;
    let mut bars = [0; BARS];
    // NaN for a splat that can't be selected now: left out.
    for v in state.found.iter().filter_map(|&i| values.get(i as usize)) {
        if !v.is_nan() {
            bars[((v.clamp(0.0, 1.0) * BARS as f32) as usize).min(BARS - 1)] += 1;
        }
    }
    state.bars = Some(bars);
    Ok(Vec::new())
}

pub fn update(event: Event) -> Result<Vec<Action>, String> {
    let mut state = ISOLATED.lock().unwrap();
    match (event.id.as_str(), event.value) {
        ("distance", Value::Number(d)) => state.distance = d.clamp(0.001, 1000.0),
        ("find", Value::Clicked) => {
            let distance = state.distance as f32;
            start_job("Find Isolated Splats", "isolated", &distance.to_le_bytes(), crate::PLAIN)?;
            // Heard in `answered`, whichever instance ran the job.
            *state = Isolated {
                finding: Some(ask_job_ended()?),
                measuring: None,
                found: Vec::new(),
                bars: None,
                note: String::new(),
                ..*state
            };
        }
        ("select-found", Value::Clicked) => {
            select_set(&mask(&state.found), SelectionMode::Set, "Select Isolated Splats")?;
        }
        ("delete-found", Value::Clicked) => {
            let found = mask(&state.found);
            change_set_states(&found, StateChange::Delete, "Delete Isolated Splats")?;
            state.found.clear();
            state.bars = None;
        }
        (id, _) => return Err(format!("no widget {id}")),
    }
    Ok(Vec::new())
}

/// `indices` as a mask: bit `i % 32` of word `i / 32` for splat `i`.
fn mask(indices: &[u32]) -> SplatSet {
    let words = indices.iter().max().map_or(0, |&i| i as usize / 32 + 1);
    let mut mask = vec![0u32; words];
    for &i in indices {
        mask[i as usize / 32] |= 1 << (i % 32);
    }
    SplatSet::Mask(mask)
}

pub(crate) fn run_job(
    job: String,
    input: Vec<u8>,
    doc: &Document,
    progress: &Progress,
) -> Result<Vec<Action>, String> {
    match job.as_str() {
        "isolated" => {
            let distance = input.try_into().map_err(|_| "no distance given")?;
            let isolated = isolated(f32::from_le_bytes(distance), doc, progress);
            // For the panel, once the job's done: this instance is gone by
            // then.
            let bytes: Vec<u8> = isolated.iter().flat_map(|i| i.to_le_bytes()).collect();
            hand_back(&bytes)?;
            let n = thousands(isolated.len() as u32);
            Ok(vec![Action::Status(format!("{n} isolated splats found"))])
        }
        "soften" => crate::edits::soften(doc),
        "describe" => Ok(crate::scene::describe(doc)),
        "brightest" => crate::select_brightest(doc, progress),
        // Never checks whether it was cancelled: the host stops it.
        "endless" if cfg!(feature = "misbehave") => loop {
            std::hint::black_box(());
        },
        // The GPU work is done after the edit, in order.
        "gpu" if cfg!(feature = "misbehave") => {
            change_states(&[3], StateChange::Delete, "Delete Splat 3")?;
            Ok(vec![
                Action::SetSplatColors(Some(Shader {
                    source: crate::BY_OPACITY.into(),
                    params: Vec::new(),
                })),
                crate::select_above(0.5, "Select Brighter than Grey"),
                Action::Status("GPU work asked for".into()),
            ])
        }
        _ => Err(format!("no job {job}")),
    }
}

/// The selectable splats with no other within `distance`. Puts every
/// selectable splat in a grid of cells `distance` wide, so that a splat's
/// neighbours within `distance` are in its own cell or the 26 around it,
/// and looks there.
fn isolated(distance: f32, doc: &Document, progress: &Progress) -> Vec<u32> {
    let n = doc.splat_count();
    let mut points: Vec<[f32; 3]> = Vec::with_capacity(n as usize);
    let mut selectable = Vec::with_capacity(n as usize);
    for (start, count) in chunks(n) {
        points.extend_from_slice(doc.world_positions(start, count).as_chunks().0);
        selectable.extend(doc.selectable(start, count));
        // Reading is about a third of the work.
        progress.report(0.3 * (start + count) as f32 / n as f32);
    }
    let cell = |p: &[f32; 3]| p.map(|c| (c / distance).floor() as i32);
    let mut grid: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    for (i, p) in points.iter().enumerate() {
        if selectable[i] {
            grid.entry(cell(p)).or_default().push(i as u32);
        }
    }
    let near = |i: usize, j: u32| {
        let (a, b) = (points[i], points[j as usize]);
        let d2: f32 = (0..3).map(|k| (a[k] - b[k]) * (a[k] - b[k])).sum();
        j as usize != i && d2 <= distance * distance
    };
    let mut isolated = Vec::new();
    for (i, p) in points.iter().enumerate() {
        if !selectable[i] {
            continue;
        }
        let [x, y, z] = cell(p);
        let mut around = (-1..=1).flat_map(|dx| {
            (-1..=1).flat_map(move |dy| (-1..=1).map(move |dz| [x + dx, y + dy, z + dz]))
        });
        let alone = !around.any(|c| {
            grid.get(&c)
                .is_some_and(|js| js.iter().any(|&j| near(i, j)))
        });
        if alone {
            isolated.push(i as u32);
        }
        if i % 65536 == 0 {
            progress.report(0.3 + 0.7 * i as f32 / n as f32);
        }
    }
    progress.report(1.0);
    isolated
}
