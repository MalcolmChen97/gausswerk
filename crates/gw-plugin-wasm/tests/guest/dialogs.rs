//! The file dialogs a plugin asks for, and the jobs it gives what was picked.

use gw_plugin_api::gw_core::{Edit, NewLayer};
use gw_plugin_api::{FileSink, FileTarget, PickedFiles, WriteSeek};

use super::*;

/// The example in the app, or `None` without the target.
fn app() -> Option<App> {
    Some(App::new(load(limits())?, "Opacity Filter"))
}

/// Clicks the menu item `label`: the one dialog it asks the app for.
fn click(app: &mut App, label: &str) -> (RequestId, Request) {
    let asked = run_in_app(&mut app.registry, label, &app.doc).expect("it can run");
    app.actions.extend(asked);
    let mut asked = app.hook_asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    asked.remove(0)
}

/// Answers the dialog `id`, for the job the plugin starts then, if any.
fn answer(app: &mut App, id: RequestId, answer: Answer) -> Option<Job> {
    app.answer_hook(id, answer);
    // The frame that sends the call of `answered`, and the next, which does
    // what it asks for.
    for _ in 0..2 {
        with_context(&app.doc, &mut app.actions, |mut ctx| {
            frame_hooks_alone(&mut app.registry, &mut ctx)
        });
    }
    take_job(&mut app.actions)
}

/// What `job` leaves, or why it failed.
fn done(job: Job) -> Result<JobOutput, String> {
    run_job(job, None).map_err(|e| match e {
        JobError::Failed(why) => why.text,
        JobError::Cancelled => "cancelled".into(),
    })
}

/// The layer of splats `output` adds: its name and where they are along x.
fn added(output: JobOutput) -> (String, Vec<f32>) {
    let (name, edit) = output.edit.expect("an edit");
    assert_eq!(name, "Add Points");
    let Edit::AddLayer {
        name,
        content: NewLayer::Splats(cloud),
        ..
    } = edit
    else {
        panic!("a layer of splats");
    };
    (name, cloud.positions.iter().map(|p| p[0]).collect())
}

#[test]
fn a_folder_is_read_with_every_folder_under_it() {
    let Some(mut app) = app() else {
        return;
    };
    let house = cache_dir("picked-folder").join("house");
    let deep = house.join("upstairs/left/closet");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(house.join("empty")).unwrap();
    std::fs::write(house.join("ground.xyz"), "1 0 0\n").unwrap();
    std::fs::write(house.join("notes.md"), "not points").unwrap();
    std::fs::write(house.join("upstairs/left/room.xyz"), "2 0 0\n").unwrap();
    std::fs::write(deep.join("shelf.xyz"), "3 0 0\n4 0 0\n").unwrap();

    let (id, request) = click(&mut app, "Add Folder of Points…");
    let Request::OpenFolder { title } = request else {
        panic!("{request:?}");
    };
    assert_eq!(title, "Add every point list in a folder");
    let picked = PickedFiles::of_folder(&house).unwrap();
    let job = answer(&mut app, id, Answer::Picked(Some(picked))).expect("a job");
    let output = done(job).unwrap();
    assert_eq!(output.message, "3 point lists added");
    let (name, along) = added(output);
    assert_eq!(name, "house");
    assert_eq!(along, [1.0, 2.0, 3.0, 4.0]);

    // One that fails says which file, by its path in the folder.
    std::fs::write(deep.join("shelf.xyz"), "3 0 zero\n").unwrap();
    let (id, _) = click(&mut app, "Add Folder of Points…");
    let picked = PickedFiles::of_folder(&house).unwrap();
    let job = answer(&mut app, id, Answer::Picked(Some(picked))).expect("a job");
    let why = done(job).err().expect("it fails");
    assert!(
        why.contains("upstairs/left/closet/shelf.xyz: line 1: zero isn't a number"),
        "{why}"
    );
}

#[test]
fn files_picked_from_different_folders_are_read() {
    let Some(mut app) = app() else {
        return;
    };
    let dir = cache_dir("picked-files");
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("one.xyz"), "1 0 0\n").unwrap();
    std::fs::write(dir.join("b/two.xyz"), "2 0 0\n").unwrap();
    let (id, request) = click(&mut app, "Add Point Files…");
    let Request::OpenFiles {
        description,
        extensions,
        several,
    } = request
    else {
        panic!("{request:?}");
    };
    assert_eq!(description, "Point lists");
    assert_eq!(extensions, ["xyz", "txt"]);
    assert!(several);
    let picked = PickedFiles::of_files([dir.join("one.xyz"), dir.join("b/two.xyz")]);
    let job = answer(&mut app, id, Answer::Picked(Some(picked))).expect("a job");
    assert_eq!(added(done(job).unwrap()).1, [1.0, 2.0]);

    // Cancelled: the plugin leaves it at that.
    let (id, _) = click(&mut app, "Add Point Files…");
    app.actions.clear();
    assert!(answer(&mut app, id, Answer::Picked(None)).is_none());
    assert!(app.actions.is_empty());
}

/// A file kept in memory, as the app's save dialog gives one.
struct Kept(Arc<OnceLock<Vec<u8>>>);

impl FileSink for Kept {
    fn write(
        self: Box<Self>,
        write: &mut dyn FnMut(&mut dyn WriteSeek) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut out = std::io::Cursor::new(Vec::new());
        write(&mut out)?;
        self.0.set(out.into_inner()).map_err(|_| "twice".into())
    }
}

/// A file called `name` to save, and what's saved in it.
fn target(name: &str) -> (FileTarget, Arc<OnceLock<Vec<u8>>>) {
    let kept = Arc::new(OnceLock::new());
    let sink = Kept(Arc::clone(&kept));
    (FileTarget::new(name, Box::new(sink)), kept)
}

#[test]
fn a_job_saves_the_file_the_user_named() {
    let Some(mut app) = app() else {
        return;
    };
    app.doc.set_flags(&[2, 4], SplatState::SELECTED, true);
    let (id, request) = click(&mut app, "Save Selection as Points…");
    let Request::SaveFile {
        name, extension, ..
    } = request
    else {
        panic!("{request:?}");
    };
    assert_eq!((name.as_str(), extension.as_str()), ("points.xyz", "xyz"));
    let (file, kept) = target("mine.xyz");
    let job = answer(&mut app, id, Answer::SaveFile(Some(file))).expect("a job");
    assert!(kept.get().is_none(), "nothing is written before the job");
    assert_eq!(done(job).unwrap().message, "2 points saved to mine.xyz");
    let text = String::from_utf8(kept.get().expect("saved").clone()).unwrap();
    assert_eq!(text, "2 0 0 128 128 128\n4 0 0 128 128 128\n");

    let (id, _) = click(&mut app, "Save Selection as Points…");
    assert!(answer(&mut app, id, Answer::SaveFile(None)).is_none());
}

#[test]
fn a_dialog_is_asked_for_once_a_click_and_its_answer_used_once() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Views");
    let said = |app: &mut App| {
        let said = std::mem::take(&mut app.actions).into_iter();
        let mut said = said.filter_map(|a| match a {
            ToolAction::Say(said) => Some(said),
            _ => None,
        });
        said.next().expect("it says why")
    };
    let (id, request) = click(&mut app, "Ask Badly");
    assert!(matches!(request, Request::SaveFile { .. }), "{request:?}");
    let why = said(&mut app);
    assert!(why.contains("once per call"), "{why}");

    let (file, kept) = target("bad.xyz");
    assert!(answer(&mut app, id, Answer::SaveFile(Some(file))).is_some());
    let why = said(&mut app);
    let refused: Vec<_> = why.split("; ").collect();
    let expected = [
        "not files to read",
        "taken already",
        "can only be shown from",
        "only be read during `run-job`",
        "has been written to",
    ];
    assert_eq!(refused.len(), expected.len(), "{why}");
    for (refused, expected) in refused.iter().zip(expected) {
        assert!(refused.contains(expected), "{refused}: {expected}");
    }
    assert!(kept.get().is_none(), "never saved");
}
