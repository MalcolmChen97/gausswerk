//! Panels for the host's tests (feature `misbehave`): one with each of the
//! newer widgets, which says what it last heard from them; two whose
//! picture and plot the host has to turn away; one that counts how often
//! it's viewed, one whose view never ends, one whose row isn't closed, one
//! that tints the selected faces and one that says why its setters are refused.
//! And jobs: one that never ends, one whose edit comes before its GPU work.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::{FaceBits, FaceSet};
use gausswerk_plugin::views::ViewRequest;

use crate::gausswerk::plugin::editing::{
    StateChange, change_states, commit_transform, open_preview, replace_step,
};
use crate::gausswerk::plugin::job_control::{given, given_views, hand_back, start_job, warn};
use crate::gausswerk::plugin::requests::{
    ask_folder, ask_hits, ask_save, ask_views, job_ended, picked, save_to, views,
};
use crate::read_hits;

/// How often the Views panel was asked for its widgets.
static VIEWS: AtomicU32 = AtomicU32::new(0);

/// The id of the count Count Brighter than Grey asked for last.
static COUNTING: Mutex<Option<u64>> = Mutex::new(None);

/// The file dialog Ask Badly asked for, until it's answered.
static SAVING: Mutex<Option<u64>> = Mutex::new(None);

/// The views View Badly asked for, until they're answered.
static VIEWING: Mutex<Option<u64>> = Mutex::new(None);

/// Whether Answer Events was run.
static ANSWERING: AtomicBool = AtomicBool::new(false);

/// The end of the job an event was answered with, until it's told.
static ENDING: Mutex<Option<u64>> = Mutex::new(None);

/// The panels for the host's tests.
pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    for (id, title) in crate::MISBEHAVING.iter().zip([
        "New Widgets",
        "Bad Image",
        "Bad Plot",
        "Views",
        "Slow View",
        "Unclosed Row",
        "Tint Test",
        "Refused Setters",
    ]) {
        let panel = app.add_panel(id, title)?;
        // The selection bar has commands, and this is a page.
        if panel.set_selection_bar("", 0).is_ok() {
            return Err(format!("{title} has a button in the selection bar"));
        }
    }
    Ok(())
}

/// Jobs for the host's tests.
pub(crate) fn run_job(job: &str) -> Result<(), String> {
    match job {
        // Never checks whether it was cancelled: the host stops it.
        "endless" => loop {
            std::hint::black_box(());
        },
        // The GPU work is done after the edit, in order.
        "gpu" => {
            change_states(
                &SplatSet::Indices(vec![3]),
                StateChange::Delete,
                "Delete Splat 3",
            )?;
            app_control::show_splat_colors(&Shader::new(crate::BY_OPACITY))?;
            crate::menu::select_above(0.5, "Select Brighter than Grey")?;
            warn("Splat 4 was left out.", Some("Only splat 3 goes."))?;
            app_control::status("GPU work asked for")
        }
        "answer" => change_states(
            &SplatSet::Indices(vec![2]),
            StateChange::Delete,
            "Delete Splat 2",
        ),
        _ => Err(format!("no job {job}")),
    }
}

/// Has every event from here on answered ([`hear`]).
pub fn answer_events() -> Result<(), String> {
    ANSWERING.store(true, Ordering::Relaxed);
    Ok(())
}

/// Answers an event with one of each thing, saying why those turned away
/// were, and with a job, whose end is answered in turn.
pub fn hear(doc: Option<&Document>) -> Result<(), String> {
    if !ANSWERING.load(Ordering::Relaxed) || doc.is_none() {
        return Ok(());
    }
    let mut still = vec![0.0; 16];
    for i in 0..4 {
        still[i * 5] = 1.0;
    }
    let hide = change_states(
        &SplatSet::Indices(vec![1]),
        StateChange::Hide,
        "Hide Splat 1",
    );
    let refused = [
        hide.err(),
        replace_step(7, "Again").err(),
        open_preview().err(),
        commit_transform(&still, "Stay").err(),
        app_control::set_tool(None).err(),
        ask_folder("Pick").err(),
    ];
    let job = start_job("Answer", "answer", &[])?;
    *ENDING.lock().unwrap() = Some(job.ask_ended()?);
    say_refused(refused)
}

/// A menu item's GPU work: it gets no answers, so the frame hook asks for
/// it, and the answer comes to `answered` all the same.
pub fn count_brighter() -> Result<(), String> {
    let grey = Shader::new(crate::BRIGHTER);
    grey.set_params(&[(0.5, 0.0, 0.0, 0.0)])?;
    *COUNTING.lock().unwrap() = Some(ask_hits(&grey)?);
    Ok(())
}

/// Asks for a file to save, then for a folder in the same call.
pub fn ask_badly() -> Result<(), String> {
    *SAVING.lock().unwrap() = Some(ask_save("bad.xyz", "Point list", "xyz")?);
    match ask_folder("Again") {
        Ok(id) => Err(format!("asked again, as {id}")),
        Err(why) => app_control::status(&why),
    }
}

/// Says why each of the wrong things to do with the answer isn't done.
fn misuse(id: u64) -> Result<(), String> {
    let files = picked(id).err();
    let target = save_to(id)?.ok_or("nowhere to save")?;
    target.write(b"half")?;
    let job = start_job("Misuse", "endless", &[])?;
    let refused = [
        files,
        save_to(id).err(),
        ask_folder("Again").err(),
        given("picked").err(),
        job.give_target("target", target).err(),
    ];
    say_refused(refused)
}

/// Says why each of the views that can't be drawn isn't, then asks for two that
/// can, one after the other, and a job.
pub fn view_badly() -> Result<(), String> {
    const EYE: (f32, f32, f32) = (0.0, 0.0, 5.0);
    const AHEAD: (f32, f32, f32) = (0.0, 0.0, -1.0);
    const UP: (f32, f32, f32) = (0.0, 1.0, 0.0);
    let ask = |output: &str, request: &ViewRequest| ask_views("View Badly", output, request);
    let empty = ViewRequest::new();
    let large = ViewRequest::new();
    for _ in 0..10 {
        large.add_camera(EYE, AHEAD, UP, 1.0, 8192, 8192)?;
    }
    let good = ViewRequest::new();
    good.add_camera(EYE, AHEAD, UP, 1.0, 2, 1)?;
    good.add_camera(EYE, AHEAD, UP, 1.0, 1, 1)?;
    let elsewhere = ViewRequest::new();
    elsewhere.add_camera(EYE, AHEAD, UP, 1.0, 1, 1)?;
    elsewhere.set_layers(&[99]);
    let refused = [
        ask(names::view_output::COLOR, &empty).err(),
        ask(names::view_output::COLOR, &large).err(),
        ask(names::view_output::COLOR, &elsewhere).err(),
        ask("normals", &good).err(),
        good.add_camera(EYE, UP, UP, 1.0, 1, 1).err(),
        good.add_camera_matrices(&[0.0; 16], &[0.0; 16], 1, 1).err(),
        good.set_sh_degree(4).err(),
        given_views("depth").err(),
    ];
    *VIEWING.lock().unwrap() = Some(ask(names::view_output::DEPTH, &good)?);
    ask(names::view_output::COLOR, &good)?;
    start_job("Before the Views", "gpu", &[])?;
    say_refused(refused)
}

/// Says why each of the wrong ways to read the views fails, and what the right
/// one reads.
fn misread(id: u64) -> Result<(), String> {
    let Some(drawn) = views(id)? else {
        return app_control::status("no views");
    };
    let read = format!(
        "{} views, the first {:?} with {:?}",
        drawn.count(),
        drawn.size(0)?,
        drawn.depths(0, 0, 9)?,
    );
    let job = start_job("Misread", "endless", &[])?;
    job.give_views("depth", &drawn)?;
    say_refused([
        read_hits(id).err(),
        drawn.colors(0, 0, 1).err(),
        drawn.size(2).err(),
        job.give_views("depth", &drawn).err(),
        Some(read),
    ])
}

fn say_refused<const N: usize>(refused: [Option<String>; N]) -> Result<(), String> {
    let refused = refused.map(|why| why.unwrap_or_else(|| "done".into()));
    app_control::status(&refused.join("; "))
}

/// The count, if `id` is the one asked for last, or Ask Badly's or View
/// Badly's answer.
pub fn answered(id: u64) -> Option<Result<(), String>> {
    let is_it = |asked: &Mutex<Option<u64>>| asked.lock().unwrap().take_if(|a| *a == id).is_some();
    if is_it(&VIEWING) {
        return Some(misread(id));
    }
    if is_it(&SAVING) {
        return Some(misuse(id));
    }
    if is_it(&ENDING) {
        return Some(change_states(
            &SplatSet::Indices(vec![4]),
            StateChange::Lock,
            "Lock Splat 4",
        ));
    }
    let mut counting = COUNTING.lock().unwrap();
    if *counting != Some(id) {
        return None;
    }
    *counting = None;
    Some(
        read_hits(id).and_then(|hits| {
            app_control::status(&format!("{} splats brighter than grey", hits.len()))
        }),
    )
}

/// The New Widgets panel's state.
struct Widgets {
    amount: f64,
    steps: f64,
    notes: String,
    /// Which way round the checkerboard is.
    flipped: bool,
    /// The checkerboard both ways round, made once each and kept.
    checkers: [Option<Picture>; 2],
    /// What the panel last heard.
    last: String,
}

static WIDGETS: Mutex<Widgets> = Mutex::new(Widgets {
    amount: 2.5,
    steps: 0.5,
    notes: String::new(),
    flipped: false,
    checkers: [None, None],
    last: String::new(),
});

/// A 4 by 4 checkerboard of red and clear pixels.
fn checkerboard(flipped: bool) -> Vec<u8> {
    (0..16)
        .flat_map(|k| {
            let on = (k % 4 + k / 4) % 2 == flipped as usize;
            if on { [255, 0, 0, 255] } else { [0, 0, 0, 0] }
        })
        .collect()
}

/// A plot of `points`.
fn plot(ui: &Ui, id: &str, label: &str, points: &[(f64, f64)]) -> Result<(), String> {
    let plot = ui.plot(id, label);
    plot.add_series("Squares", points, Some((0.2, 0.8, 0.3)))?;
    plot.set_axes("x", "x²")?;
    plot.set_height(80.0)
}

pub fn view(panel: &str, ui: &Ui) -> Result<(), String> {
    let mut w = WIDGETS.lock().unwrap();
    match panel {
        // How often the host asks: it should keep the last view until
        // something changes. And a job and an edit asked for at the wrong
        // time, a job's end that was never asked for, and a result and a
        // warning outside a job.
        "views" => {
            let n = VIEWS.fetch_add(1, Ordering::Relaxed) + 1;
            let job = start_job("Job", "endless", &[]).err().unwrap_or_default();
            let edit = change_states(&SplatSet::Indices(vec![1]), StateChange::Delete, "Delete")
                .err()
                .unwrap_or_default();
            let ended = job_ended(12345).err().unwrap_or_default();
            let handed = hand_back(&[1]).err().unwrap_or_default();
            let warned = warn("Late", None).err().unwrap_or_default();
            ui.text(&format!("Viewed {n} times"));
            ui.button("again", "Again");
            for refused in [job, edit, ended, handed, warned] {
                ui.text(&refused);
            }
        }
        "slow" => loop {
            std::hint::black_box(());
        },
        "unclosed" => ui.begin_row(),
        "tint" => {
            ui.button("tint", "Tint");
            ui.button("clear", "Clear");
        }
        "widgets" => {
            let amount = ui.number("amount", "Amount", w.amount);
            amount.set_range(Some(0.0), Some(10.0))?;
            amount.set_speed(0.1)?;
            amount.set_decimals(2)?;
            amount.set_suffix(" m")?;
            let steps = ui.slider("steps", "Steps", w.steps, 0.0, 1.0);
            steps.set_step(0.25)?;
            steps.set_decimals(2)?;
            ui.text_input("notes", "Notes", &w.notes).set_rows(3)?;
            let flipped = w.flipped as usize;
            if w.checkers[flipped].is_none() {
                w.checkers[flipped] = Some(make_picture(4, 4, &checkerboard(w.flipped))?);
            }
            if let Some(checker) = &w.checkers[flipped] {
                let (width, height) = (checker.width(), checker.height());
                ui.heading(&format!("{width} by {height} pixels"));
                let image = ui.image("checker", "Checkerboard", checker, 32.0, 32.0);
                image.set_full_width()?;
                image.set_hears_pointer()?;
            }
            ui.button("again", "Again");
            ui.button("flip", "Flip");
            let squares: Vec<_> = (0..5).map(|x| (x as f64, (x * x) as f64)).collect();
            plot(ui, "curve", "Curve", &squares)?;
            ui.progress(0.25, "");
            ui.text(&w.last);
        }
        // Setters with what they can't take, or of another kind of widget.
        "refused" => {
            let number = ui.number("number", "", 1.0);
            let choice = ui.choice("choice", "", &["A".into(), "B".into()], 0);
            let histogram = ui.histogram("histogram", "", &[(1.0, 0.0)], 0.0, 1.0);
            let refused = [
                number.set_digits(0),
                number.set_max_decimals(16),
                number.set_pressed(),
                choice.set_option_headings(&[(2, "C".into())]),
                histogram.set_bar_hints(&["1".into(), "2".into()]),
                histogram.set_height(0.0),
                choice.set_wraps(),
                ui.text("").set_reveal(),
            ];
            for refused in refused {
                ui.text(&refused.err().unwrap_or_else(|| "done".into()));
            }
        }
        // 3 bytes for 4 pixels.
        "bad-image" => {
            let picture = make_picture(4, 4, &[0; 3])?;
            ui.image("image", "", &picture, 32.0, 32.0);
        }
        "bad-plot" => plot(ui, "plot", "", &[(0.0, 0.0), (1.0, f64::NAN)])?,
        _ => return Err(format!("no panel {panel}")),
    }
    Ok(())
}

/// The Tint Test's buttons: Tint asks for one with no color and one of a
/// primitive that isn't there too, and says why they're refused.
pub fn update_tint(event: &Event) -> Result<(), String> {
    if event.id() == "clear" {
        return app_control::clear_face_tint();
    }
    app_control::show_face_tint(&FaceSet::Selected, (0.0, 1.0, 0.0))?;
    let nowhere = FaceSet::Faces(vec![FaceBits {
        layer: 1,
        node: 0,
        primitive: 7,
        bits: vec![1],
    }]);
    let refused = [
        app_control::show_face_tint(&FaceSet::Selected, (2.0, 0.0, 0.0)),
        app_control::show_face_tint(&nowhere, (1.0, 0.0, 0.0)),
    ]
    .map(|r| r.err().unwrap_or_default());
    app_control::status(&refused.join("; "))
}

/// The keys held for `event` and the mode they pick, or nothing for none.
fn held(event: &Event) -> String {
    let keys = [
        ("shift", event.shift()),
        ("alt", event.alt()),
        ("ctrl", event.ctrl()),
        ("command", event.command()),
    ];
    let held: Vec<&str> = (keys.iter().filter(|(_, on)| *on))
        .map(|(key, _)| *key)
        .collect();
    match &held[..] {
        [] => String::new(),
        held => format!(" with {}: {:?}", held.join(" "), event.mode()),
    }
}

pub fn update(event: &Event) -> Result<(), String> {
    let mut w = WIDGETS.lock().unwrap();
    let done = if event.done() { "done" } else { "not done" };
    let id = event.id();
    w.last = match (id.as_str(), event.number(), event.text()) {
        ("amount", Some(v), _) => {
            w.amount = v;
            format!("amount {v}, {done}")
        }
        ("steps", Some(v), _) => {
            w.steps = v;
            format!("steps {v}, {done}")
        }
        ("notes", _, Some(text)) => {
            let last = format!("notes {text:?}, {done}");
            w.notes = text;
            last
        }
        ("checker", ..) => {
            let (x, y) = event.at().ok_or("nowhere")?;
            let (from_x, from_y) = event.pressed_at().ok_or("not pressed")?;
            let clicks = u32::from(event.clicked()) + u32::from(event.double_clicked());
            format!("checker {x:.2} {y:.2} from {from_x:.2} {from_y:.2}, {clicks} clicks, {done}")
        }
        ("again", ..) => format!("again{}", held(event)),
        ("flip", ..) => {
            w.flipped = !w.flipped;
            "flipped".into()
        }
        _ => return Err(format!("no widget {id}")),
    };
    Ok(())
}
