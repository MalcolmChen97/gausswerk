//! What's asked of the app and answered later, or refused: jobs and their GPU
//! work, a filter's hits, a file dialog and views, each misused too; and
//! events answered with one of each thing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use gausswerk_plugin::editing::{
    StateChange, change_states, commit_transform, open_preview, replace_step,
};
use gausswerk_plugin::job_control::{given, given_views, start_job, warn};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::requests::{
    ask_folder, ask_hits, ask_save, ask_views, picked, save_to, views,
};
use gausswerk_plugin::views::ViewRequest;

use crate::{BRIGHTER, BY_OPACITY, say_refused, select_above};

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

/// Runs the jobs that end in GPU work, or never.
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
            app_control::show_splat_colors(&Shader::new(BY_OPACITY))?;
            select_above(0.5, "Select Brighter than Grey")?;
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
pub(crate) fn answer_events() -> Result<(), String> {
    ANSWERING.store(true, Ordering::Relaxed);
    Ok(())
}

/// Answers an event with one of each thing, saying why those turned away
/// were, and with a job, whose end is answered in turn.
pub(crate) fn hear(doc: Option<&Document>) -> Result<(), String> {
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
pub(crate) fn count_brighter() -> Result<(), String> {
    let grey = Shader::new(BRIGHTER);
    grey.set_params(&[(0.5, 0.0, 0.0, 0.0)])?;
    *COUNTING.lock().unwrap() = Some(ask_hits(&grey)?);
    Ok(())
}

/// Asks for a file to save, then for a folder in the same call.
pub(crate) fn ask_badly() -> Result<(), String> {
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
pub(crate) fn view_badly() -> Result<(), String> {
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

/// Answers the request `id`: the count, or Ask Badly's, View Badly's or an
/// event's.
pub(crate) fn answered(id: u64) -> Result<(), String> {
    let is_it = |asked: &Mutex<Option<u64>>| asked.lock().unwrap().take_if(|a| *a == id).is_some();
    if is_it(&VIEWING) {
        return misread(id);
    }
    if is_it(&SAVING) {
        return misuse(id);
    }
    if is_it(&ENDING) {
        return change_states(
            &SplatSet::Indices(vec![4]),
            StateChange::Lock,
            "Lock Splat 4",
        );
    }
    if is_it(&COUNTING) {
        let hits = read_hits(id)?;
        return app_control::status(&format!("{} splats brighter than grey", hits.len()));
    }
    Err(format!("request {id} wasn't asked for"))
}
