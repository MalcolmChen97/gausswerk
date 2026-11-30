//! Panels for the host's tests (feature `misbehave`): one with each of the
//! newer widgets, which says what it last heard from them; two whose image
//! and plot the host has to turn away; one that counts how often it's
//! viewed, one whose view never ends and one whose row isn't closed. And
//! jobs: one that never ends, one whose edit comes before its GPU work.

use std::sync::Mutex;

use crate::exports::gausswerk::plugin::panels::{
    Event, Image, Number, Plot, Series, TextArea, Value, Widget, WidgetKind,
};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::gausswerk::plugin::editing::{StateChange, change_states};
use crate::gausswerk::plugin::job_control::{hand_back, start_job};
use crate::gausswerk::plugin::requests::{ask_hits, ask_job_ended};
use crate::gausswerk::plugin::types::{Action, Shader};
use crate::{PLAIN, read_hits, widget};

/// How often the Views panel was asked for its widgets.
static VIEWS: AtomicU32 = AtomicU32::new(0);

/// The id of the count Count Brighter than Grey asked for last.
static COUNTING: Mutex<Option<u64>> = Mutex::new(None);

/// Jobs for the host's tests.
pub(crate) fn run_job(job: &str) -> Result<Vec<Action>, String> {
    match job {
        // Never checks whether it was cancelled: the host stops it.
        "endless" => loop {
            std::hint::black_box(());
        },
        // The GPU work is done after the edit, in order.
        "gpu" => {
            change_states(&[3], StateChange::Delete, "Delete Splat 3")?;
            Ok(vec![
                Action::SetSplatColors(Some(Shader {
                    source: crate::BY_OPACITY.into(),
                    params: Vec::new(),
                })),
                crate::menu::select_above(0.5, "Select Brighter than Grey"),
                Action::Status("GPU work asked for".into()),
            ])
        }
        _ => Err(format!("no job {job}")),
    }
}

/// A menu item's GPU work: it gets no answers, so the frame hook asks for
/// it, and the answer comes to `answered` all the same.
pub fn count_brighter() -> Result<Vec<Action>, String> {
    let grey = Shader {
        source: crate::BRIGHTER.into(),
        params: vec![(0.5, 0.0, 0.0, 0.0)],
    };
    *COUNTING.lock().unwrap() = Some(ask_hits(&grey)?);
    Ok(Vec::new())
}

/// The count, if `id` is the one asked for last.
pub fn answered(id: u64) -> Option<Result<Vec<Action>, String>> {
    let mut counting = COUNTING.lock().unwrap();
    if *counting != Some(id) {
        return None;
    }
    *counting = None;
    Some(read_hits(id).map(|hits| {
        let n = hits.len();
        vec![Action::Status(format!("{n} splats brighter than grey"))]
    }))
}

/// The New Widgets panel's state.
struct Widgets {
    amount: f64,
    notes: String,
    /// Which way round the checkerboard is.
    flipped: bool,
    /// What the panel last heard.
    last: String,
}

static WIDGETS: Mutex<Widgets> = Mutex::new(Widgets {
    amount: 2.5,
    notes: String::new(),
    flipped: false,
    last: String::new(),
});

/// A 4 by 4 checkerboard of red and clear pixels.
fn checkerboard(flipped: bool) -> Image {
    let pixels = (0..16)
        .flat_map(|k| {
            let on = (k % 4 + k / 4) % 2 == flipped as usize;
            if on { [255, 0, 0, 255] } else { [0, 0, 0, 0] }
        })
        .collect();
    Image {
        width: 4,
        height: 4,
        pixels,
        size: (32.0, 32.0),
    }
}

fn plot(points: Vec<(f64, f64)>) -> Plot {
    Plot {
        series: vec![Series {
            name: "Squares".into(),
            color: (0.2, 0.8, 0.3),
            points,
        }],
        x_label: "x".into(),
        y_label: "x²".into(),
        height: 80.0,
    }
}

pub fn view(panel: &str) -> Vec<Widget> {
    let w = WIDGETS.lock().unwrap();
    match panel {
        // How often the host asks: it should keep the last view until
        // something changes. And a job and an edit asked for at the wrong
        // time, a job's end with no job and a result outside a job.
        "views" => {
            let n = VIEWS.fetch_add(1, Ordering::Relaxed) + 1;
            let job = start_job("Job", "endless", &[], PLAIN)
                .err()
                .unwrap_or_default();
            let edit = change_states(&[1], StateChange::Delete, "Delete")
                .err()
                .unwrap_or_default();
            let ended = ask_job_ended().err().unwrap_or_default();
            let handed = hand_back(&[1]).err().unwrap_or_default();
            vec![
                widget("count", &format!("Viewed {n} times"), WidgetKind::Text),
                widget("again", "Again", WidgetKind::Button),
                widget("job", &job, WidgetKind::Text),
                widget("edit", &edit, WidgetKind::Text),
                widget("ended", &ended, WidgetKind::Text),
                widget("handed", &handed, WidgetKind::Text),
            ]
        }
        "slow" => loop {
            std::hint::black_box(());
        },
        "unclosed" => vec![widget("row", "", WidgetKind::Row)],
        "widgets" => vec![
            widget(
                "amount",
                "Amount",
                WidgetKind::Number(Number {
                    value: w.amount,
                    min: Some(0.0),
                    max: Some(10.0),
                    speed: 0.1,
                    decimals: Some(2),
                    suffix: " m".into(),
                }),
            ),
            widget(
                "notes",
                "Notes",
                WidgetKind::TextArea(TextArea {
                    text: w.notes.clone(),
                    rows: 3,
                }),
            ),
            widget(
                "checker",
                "Checkerboard",
                WidgetKind::Image(checkerboard(w.flipped)),
            ),
            widget("again", "Again", WidgetKind::Button),
            widget("flip", "Flip", WidgetKind::Button),
            widget(
                "curve",
                "Curve",
                WidgetKind::Plot(plot((0..5).map(|x| (x as f64, (x * x) as f64)).collect())),
            ),
            widget("progress", "", WidgetKind::Progress(0.25)),
            widget("last", &w.last, WidgetKind::Text),
        ],
        // 3 bytes for 4 pixels.
        "bad-image" => vec![widget(
            "image",
            "",
            WidgetKind::Image(Image {
                pixels: vec![0; 3],
                ..checkerboard(false)
            }),
        )],
        "bad-plot" => vec![widget(
            "plot",
            "",
            WidgetKind::Plot(plot(vec![(0.0, 0.0), (1.0, f64::NAN)])),
        )],
        _ => Vec::new(),
    }
}

pub fn update(event: Event) -> Result<Vec<Action>, String> {
    let mut w = WIDGETS.lock().unwrap();
    let done = if event.done { "done" } else { "not done" };
    w.last = match (event.id.as_str(), event.value) {
        ("amount", Value::Number(v)) => {
            w.amount = v;
            format!("amount {v}, {done}")
        }
        ("notes", Value::Text(text)) => {
            let last = format!("notes {:?}, {done}", text);
            w.notes = text;
            last
        }
        ("again", Value::Clicked) => "again".into(),
        ("flip", Value::Clicked) => {
            w.flipped = !w.flipped;
            "flipped".into()
        }
        (id, _) => return Err(format!("no widget {id}")),
    };
    Ok(Vec::new())
}
