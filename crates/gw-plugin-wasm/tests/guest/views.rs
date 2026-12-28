//! The views a plugin has the app draw, read and given to a job.

use gw_plugin_api::ViewJob;
use gw_plugin_api::gw_core::capture::depth::ViewDepth;
use gw_plugin_api::gw_core::views::{ColorView, ViewImage, ViewOutput};
use gw_plugin_api::gw_core::{Edit, NewLayer};

use super::*;

/// The example in the app, or `None` without the target.
fn app() -> Option<App> {
    Some(App::new(load(limits())?, "Opacity Filter"))
}

/// The plugin's frame hook `frames` times: one sends a call, the next does what
/// it asks for.
fn frames(app: &mut App, frames: usize) {
    for _ in 0..frames {
        with_context(&app.doc, &mut app.actions, |mut ctx| {
            frame_hooks_alone(&mut app.registry, &mut ctx)
        });
    }
}

fn click(app: &mut App, label: &str) {
    let asked = run_in_app(&mut app.registry, label, &app.doc).expect("it can run");
    app.actions.extend(asked);
}

/// The jobs that draw views asked of the app.
fn view_jobs(app: &mut App) -> Vec<ViewJob> {
    let mut jobs = Vec::new();
    for action in std::mem::take(&mut app.actions) {
        match action {
            ToolAction::RunViewJob(job) => jobs.push(job),
            other => app.actions.push(other),
        }
    }
    jobs
}

/// The one job that draws views, and the request that hears its end.
fn view_job(app: &mut App) -> (RequestId, ViewJob) {
    let mut jobs = view_jobs(app);
    assert_eq!(jobs.len(), 1);
    let job = jobs.remove(0);
    let ends = app
        .hook_asked()
        .into_iter()
        .find_map(|(id, request)| matches!(request, Request::JobEnded(_)).then_some(id));
    (ends.expect("it hears the end"), job)
}

/// Does `job` as the app does, with `draw` for each camera, and says it's done.
fn draw(app: &mut App, id: RequestId, job: ViewJob, draw: impl Fn(u32, u32) -> ViewImage) {
    let ViewJob {
        handle,
        request,
        mut sink,
        ..
    } = job;
    for (i, camera) in request.cameras.iter().enumerate() {
        sink.view(i, draw(camera.width, camera.height));
    }
    let output = sink.finish(handle.progress().span(0.0, 1.0));
    let output = output.expect("nothing to fail");
    assert_eq!(output.message, "", "no notice");
    output.hand_back.expect("the views")();
    app.answer_hook(id, Answer::Job(JobOutcome::Done(String::new())));
    frames(app, 2);
}

/// What the plugin said last in the status line.
fn said(app: &mut App) -> String {
    let said = std::mem::take(&mut app.actions).into_iter();
    let mut said = said.filter_map(|a| match a {
        ToolAction::Say(said) => Some(said),
        _ => None,
    });
    said.next_back().expect("it says something")
}

fn assert_refused(said: &str, expected: &[&str]) {
    let refused: Vec<_> = said.split("; ").collect();
    assert_eq!(refused.len(), expected.len(), "{said}");
    for (refused, expected) in refused.iter().zip(expected) {
        assert!(refused.contains(expected), "{refused}: {expected}");
    }
}

/// The pixel of a view that sees something, five units away.
const SEEN: usize = 100 * 320 + 200;

fn one_deep(width: u32, height: u32) -> ViewImage {
    let mut alpha = vec![0.0; (width * height) as usize];
    let mut weighted = alpha.clone();
    (alpha[SEEN], weighted[SEEN]) = (1.0, 5.0);
    // Next to it, an edge.
    (alpha[SEEN + 1], weighted[SEEN + 1]) = (0.5, 2.5);
    ViewImage::Depth(ViewDepth {
        width,
        height,
        weighted,
        alpha,
    })
}

fn all_grey(width: u32, height: u32) -> ViewImage {
    ViewImage::Color(ColorView {
        width,
        height,
        // sRGB's 0.5, linear.
        pixels: vec![[0.214, 0.214, 0.214, 1.0]; (width * height) as usize],
    })
}

#[test]
fn a_job_makes_points_of_the_views_the_app_drew() {
    let Some(mut app) = app() else {
        return;
    };
    click(&mut app, "Add Points Seen from Here");
    let (id, job) = view_job(&mut app);
    assert_eq!(job.name, "Measure Depths");
    assert_eq!(job.request.output, ViewOutput::Depth);
    assert_eq!(job.request.layers, Some(vec![0]));
    assert!(!job.request.only_selected);
    assert_eq!(job.request.progress_share, 1.0);
    let [camera] = job.request.cameras[..] else {
        panic!("one camera");
    };
    assert_eq!((camera.width, camera.height), (320, 240));
    draw(&mut app, id, job, one_deep);

    let (id, job) = view_job(&mut app);
    assert_eq!(job.request.output, ViewOutput::Color);
    assert_eq!(job.request.cameras, [camera]);
    draw(&mut app, id, job, all_grey);

    let job = take_job(&mut app.actions).expect("a job");
    let output = run_job(job, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(output.message, "1 points added");
    let (name, edit) = output.edit.expect("an edit");
    assert_eq!(name, "Add Points Seen from Here");
    let Edit::AddLayer {
        content: NewLayer::Splats(cloud),
        ..
    } = edit
    else {
        panic!("a layer of splats");
    };
    assert_eq!(cloud.len(), 1);
    assert!(
        cloud.sh_dc[0].iter().all(|dc| dc.abs() < 1e-2),
        "{:?}",
        cloud.sh_dc
    );
    // Where the camera itself puts it: in the middle of the pixel, and as deep.
    let point = Vec3::from(cloud.positions[0]).extend(1.0);
    let seen = camera.view * point;
    assert!((seen.z + 5.0).abs() < 1e-3, "{seen}");
    let clip = camera.proj * seen;
    let pixel = [
        (clip.x / clip.w + 1.0) / 2.0 * 320.0,
        (1.0 - clip.y / clip.w) / 2.0 * 240.0,
    ];
    let middle = [200.5, 100.5];
    assert!(
        pixel.iter().zip(middle).all(|(p, m)| (p - m).abs() < 0.01),
        "{pixel:?}"
    );
}

#[test]
fn views_cancelled_or_failed_are_heard() {
    let Some(mut app) = app() else {
        return;
    };
    // Cancelled: the plugin leaves it at that.
    app.doc.set_flags(&[2, 4], SplatState::SELECTED, true);
    click(&mut app, "Add Points Seen from Here");
    let (id, job) = view_job(&mut app);
    assert!(job.request.only_selected);
    assert_eq!(job.request.layers, None);
    app.answer_hook(id, Answer::Job(JobOutcome::Cancelled));
    app.actions.clear();
    frames(&mut app, 3);
    assert!(app.actions.is_empty());

    click(&mut app, "Add Points Seen from Here");
    let (id, _) = view_job(&mut app);
    let why = "Wait for Export to finish.";
    app.answer_hook(id, Answer::Job(JobOutcome::Failed(why.into())));
    frames(&mut app, 2);
    let said = said(&mut app);
    assert!(said.contains(why), "{said}");
    assert!(take_job(&mut app.actions).is_none());
}

/// Views wait for the job the same call started, then for each other: the app
/// runs one at a time, and fails one started meanwhile.
#[test]
fn views_wait_their_turn_and_are_read_only_as_they_were_drawn() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Views");
    click(&mut app, "View Badly");
    assert!(view_jobs(&mut app).is_empty(), "after the job");
    assert!(take_job(&mut app.actions).is_some());
    assert_refused(
        &said(&mut app),
        &[
            "without cameras",
            "larger than the",
            "no layer 99",
            "no view output",
            "along `up`",
            "can't be inverted",
            "SH degree 4",
            "during `run-job`",
        ],
    );
    let busy = Busy {
        job: Some("Before the Views".into()),
        ..Busy::default()
    };
    with_busy_context(&app.doc, busy, &mut app.actions, |mut ctx| {
        frame_hooks_alone(&mut app.registry, &mut ctx)
    });
    assert!(view_jobs(&mut app).is_empty(), "while it runs");
    frames(&mut app, 1);
    let (id, job) = view_job(&mut app);
    assert_eq!(job.request.output, ViewOutput::Depth);
    draw(&mut app, id, job, |width, height| {
        let pixels = (width * height) as usize;
        let mut alpha = vec![0.5; pixels];
        alpha[pixels - 1] = 0.0;
        ViewImage::Depth(ViewDepth {
            width,
            height,
            weighted: vec![2.0; pixels],
            alpha,
        })
    });
    assert_eq!(
        view_job(&mut app).1.request.output,
        ViewOutput::Color,
        "the second"
    );
    assert_refused(
        &said(&mut app),
        &[
            "is for views, not hits",
            "drawn as \"color\"",
            "no view 2",
            "given something as \"depth\" already",
            "2 views, the first (2, 1) with [4.0, NaN]",
        ],
    );
}
