//! The Isolated Splats panel: selects or deletes splats with no other
//! within a distance, as a background job. Finding neighbours takes a while for a
//! large cloud, so the panel only asks for the job (`start-job`), and the
//! app runs it on a worker thread, in a fresh instance of this plugin, with
//! its progress shown and a button to cancel it.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::exports::gausswerk::plugin::jobs;
use crate::exports::gausswerk::plugin::panels2::{Event, Number, Value, Widget, WidgetKind};
use crate::gausswerk::plugin::editing::{StateChange, change_states};
use crate::gausswerk::plugin::job_control::{Progress, start_job};
use crate::gausswerk::plugin::types::{Action, SelectionMode, Shader};
use crate::{Document, Example, chunks, hint, thousands, widget};

/// The distance, in world units. Only the panel's instance has it: the job
/// gets it as its input.
static DISTANCE: Mutex<f64> = Mutex::new(0.05);

pub fn view() -> Vec<Widget> {
    let distance = *DISTANCE.lock().unwrap();
    vec![
        widget(
            "about",
            "Selects splats with no other within the distance, in the background.",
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
        widget("row", "", WidgetKind::Row),
        hint(
            widget("select", "Select Isolated", WidgetKind::Button),
            "Only visible splats count as neighbours",
        ),
        widget("delete", "Delete Isolated", WidgetKind::Button),
        widget("", "", WidgetKind::End),
    ]
}

pub fn update(event: Event) -> Result<Vec<Action>, String> {
    match (event.id.as_str(), event.value) {
        ("distance", Value::Number(d)) => {
            *DISTANCE.lock().unwrap() = d.clamp(0.001, 1000.0);
            Ok(Vec::new())
        }
        (id @ ("select" | "delete"), Value::Clicked) => {
            let distance = *DISTANCE.lock().unwrap() as f32;
            let (name, job) = match id {
                "select" => ("Select Isolated Splats", "isolated"),
                _ => ("Delete Isolated Splats", "delete-isolated"),
            };
            start_job(name, job, &distance.to_le_bytes())?;
            Ok(Vec::new())
        }
        (id, _) => Err(format!("no widget {id}")),
    }
}

impl jobs::Guest for Example {
    fn run_job(
        job: String,
        input: Vec<u8>,
        doc: &Document,
        progress: &Progress,
    ) -> Result<Vec<Action>, String> {
        match job.as_str() {
            "isolated" | "delete-isolated" => {
                let distance = input.try_into().map_err(|_| "no distance given")?;
                let isolated = isolated(f32::from_le_bytes(distance), doc, progress);
                let n = thousands(isolated.len() as u32);
                if job == "isolated" {
                    return Ok(vec![
                        Action::Status(format!("{n} isolated splats")),
                        Action::Select((
                            isolated,
                            SelectionMode::Set,
                            "Select Isolated Splats".into(),
                        )),
                    ]);
                }
                // Jobs can edit too: made when the job's done.
                change_states(&isolated, StateChange::Delete, "Delete Isolated Splats")?;
                Ok(vec![Action::Status(format!("{n} isolated splats deleted"))])
            }
            "soften" => crate::edits::soften(doc),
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
}

/// The selectable splats with no other within `distance`. Puts every
/// selectable splat in a grid of cells `distance` wide, so that a splat's
/// neighbours within `distance` are in its own cell or the 26 around it,
/// and looks there.
fn isolated(distance: f32, doc: &Document, progress: &Progress) -> Vec<u32> {
    let n = doc.splat_count();
    // Reading takes about a third of the time.
    let mut points: Vec<[f32; 3]> = Vec::with_capacity(n as usize);
    let mut selectable = Vec::with_capacity(n as usize);
    for (start, count) in chunks(n) {
        points.extend_from_slice(doc.world_positions(start, count).as_chunks().0);
        selectable.extend(doc.selectable(start, count));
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
