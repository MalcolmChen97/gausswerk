//! Runs the example component (`plugins/wasm-example`, built here with its
//! `misbehave` items and panels) in the host. Skipped when the
//! `wasm32-wasip2` target isn't installed (`rustup target add
//! wasm32-wasip2`). Panels are drawn with egui_kittest, without a GPU.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use gw_plugin_api::egui;
use gw_plugin_api::glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};
use gw_plugin_api::glam::{Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::crop::{Crop, CropShape};
use gw_plugin_api::gw_core::faces::FaceHits;
use gw_plugin_api::gw_core::lighting::LightingSettings;
use gw_plugin_api::gw_core::measure::MeasureKind;
use gw_plugin_api::gw_core::mesh::{Material, Mesh, MeshNode, MeshScene, Primitive};
use gw_plugin_api::gw_core::scene_geometry::SceneGeometry;
use gw_plugin_api::gw_core::{
    Document, History, Named, SelectionMode, SelectionShape, SplatCloud, SplatState, Touch, Trs,
};
use gw_plugin_api::{
    Answer, Asker, Busy, CameraFocus, CameraMove, EditorContext, Job, JobError, JobOutcome,
    JobOutput, MeshFormat, Notice, OverlayContext, Registry, Request, RequestId, Role,
    ScenePainter, SelectionSettings, SelectionStep, SharedOptions, SplatFormat, StrokeUse, Tool,
    ToolAction, ToolContext, TransformSettings, TransformTarget, ViewInfo, ViewSettings, icons,
};
use gw_plugin_kit::formats::{FileFormats, Reader, format_for};
use gw_plugin_wasm::{
    Action, CallError, Event, Image, Limits, MAX_FILES, Number, Plot, PluginHost, Right, Series,
    TextArea, Value, WasmPlugin, Widget, WidgetKind, check, wait_for_calls,
};

const SPLATS: usize = 150_000;

/// The example component, built once per test run; `None` without the
/// target.
fn component() -> Option<&'static Path> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
            let sysroot = Command::new(rustc)
                .args(["--print", "sysroot"])
                .output()
                .ok()?;
            let sysroot = String::from_utf8(sysroot.stdout).ok()?;
            let target = Path::new(sysroot.trim()).join("lib/rustlib/wasm32-wasip2");
            if !target.exists() {
                eprintln!("skipped: the wasm32-wasip2 target isn't installed");
                return None;
            }
            let manifest =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/wasm-example/Cargo.toml");
            let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wasm-example");
            let status = Command::new(env!("CARGO"))
                .args(["build", "--release", "--target", "wasm32-wasip2"])
                .args(["--features", "misbehave", "--manifest-path"])
                .arg(&manifest)
                .arg("--target-dir")
                .arg(&target_dir)
                .status()
                .expect("cargo runs");
            assert!(status.success(), "the example component builds");
            Some(target_dir.join("wasm32-wasip2/release/gw_wasm_example.wasm"))
        })
        .as_deref()
}

/// The app's limits, but with more time for views: these tests run a
/// debug build of the host, many at once, where a first view can take
/// longer than the app's 50 ms.
fn limits() -> Limits {
    Limits {
        view_time: Duration::from_secs(1),
        ..Limits::default()
    }
}

fn load(limits: Limits) -> Option<WasmPlugin> {
    let host = PluginHost::new(limits).expect("the host starts");
    Some(host.load(component()?).expect("the component loads"))
}

/// Every third splat faint, the first of them hidden.
fn document() -> Document {
    let mut cloud = SplatCloud::with_capacity(SPLATS, 0);
    for i in 0..SPLATS {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push([-3.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(if i % 3 == 0 { -5.0 } else { 2.0 });
        // Splat 1 white, the rest mid grey.
        cloud.sh_dc.push([if i == 1 { 1.8 } else { 0.0 }; 3]);
    }
    let mut doc = Document::new(cloud, "test");
    doc.set_flags(&[0], SplatState::HIDDEN, true);
    doc
}

/// `document()` with splats 1 and 2 locked and 3 deleted, a hidden second
/// layer of two splats moved to (1, 2, 3), active, and a scale.
fn layered_document() -> Document {
    let mut doc = document();
    doc.set_flags(&[1, 2], SplatState::LOCKED, true);
    doc.set_flags(&[3], SplatState::DELETED, true);
    let mut cloud = SplatCloud::with_capacity(2, 0);
    for _ in 0..2 {
        cloud.positions.push([0.0; 3]);
        cloud.scales.push([-3.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(2.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    let mut layer = gw_plugin_api::gw_core::Layer::new("b");
    layer.transform.translation = Vec3::new(1.0, 2.0, 3.0);
    layer.visible = false;
    doc.add_layer(layer, cloud, SplatState::default(), 1);
    doc.set_active_layer(1);
    doc.set_units_per_meter(Some(2.0));
    doc
}

/// What Describe the Scene says of `layered_document()`.
const DESCRIBED: &str = "test (150000 splats), b (2 splats, hidden); active: b at [1.0, 2.0, 3.0]; \
                         1 hidden, 2 locked, 1 deleted; 2 units a meter";

/// A plugin reads the layers, the active one, each splat's layer and
/// state, and the scale: in a menu item, and in a job, from its copy.
#[test]
fn a_plugin_reads_layers_states_and_the_scale() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = layered_document();
    let actions = plugin.run_menu_item("describe", &doc).expect("it runs");
    let [Action::Status(status)] = &actions[..] else {
        panic!("a status, not {actions:?}");
    };
    assert_eq!(status, DESCRIBED);

    let mut registry = Registry::default();
    registry.register(plugin);
    let mut actions =
        run_in_app(&mut registry, "Describe the Scene in a Job", &doc).expect("it runs");
    let job = take_job(&mut actions).expect("a job asked for");
    let Ok(output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert_eq!(output.message, DESCRIBED);
}

/// Makes the edits among `actions` on `doc`, as the app would.
fn make_edits(actions: &mut Vec<ToolAction>, doc: &mut Document) {
    for action in std::mem::take(actions) {
        match action {
            ToolAction::Edit(named) => {
                make(named, doc);
            }
            other => actions.push(other),
        }
    }
}

/// Makes `named` on `doc` as the app would, in a history of its own,
/// which is returned to undo it with.
fn make(named: Named, doc: &mut Document) -> History {
    let mut history = History::default();
    let name = named.name.clone();
    history
        .apply(doc, named)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    history
}

/// The edit a job's output asks for, made on `doc`: its history.
fn make_output(output: &mut JobOutput, doc: &mut Document) -> History {
    let (name, edit) = output.edit.take().expect("an edit");
    make(Named::new(name, edit, doc), doc)
}

/// The notices among `actions`.
fn notices(actions: &[ToolAction]) -> Vec<(Notice, &str)> {
    actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::Notify(notice, message) => Some((*notice, message.as_str())),
            _ => None,
        })
        .collect()
}

/// Hide Other Layers hides layers and keeps which in the scene's plugin
/// data; Show Hidden Layers reads it, shows them, drops it and frames the
/// scene; each says so in a notice.
#[test]
fn a_plugin_shows_and_hides_layers_and_keeps_data_in_the_scene() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = layered_document();
    doc.layer_mut(1).visible = true;

    let mut actions = run_in_app(&mut registry, "Hide Other Layers", &doc).expect("it runs");
    make_edits(&mut actions, &mut doc);
    assert!(!doc.layers()[0].visible && doc.layers()[1].visible);
    let kept = doc.plugin_data().get("wasm-example/hidden");
    assert_eq!(kept.map(String::as_str), Some("0"));
    assert_eq!(notices(&actions), [(Notice::Done, "Hid 1 layers")]);

    let mut actions = run_in_app(&mut registry, "Show Hidden Layers", &doc).expect("it runs");
    make_edits(&mut actions, &mut doc);
    assert!(doc.layers()[0].visible);
    assert!(doc.plugin_data().get("wasm-example/hidden").is_none());
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ToolAction::MoveCamera(CameraMove::FrameScene)))
    );
    assert_eq!(
        notices(&actions),
        [(Notice::Done, "Showed the hidden layers")]
    );
}

/// What a plugin asks of the app is done once its call returns, in order:
/// the active layer, a tool, a camera move, a transform, a notice. A camera
/// move the app doesn't know fails, saying so.
#[test]
fn a_plugin_asks_the_app_for_a_layer_a_tool_the_camera_and_a_notice() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = layered_document();
    let actions = run_in_app(&mut registry, "Ask the App", &doc).expect("it runs");
    let asked: Vec<String> = actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::SetActiveLayer(l) => Some(format!("layer {l}")),
            ToolAction::SetTool(tool) => Some(format!("tool {tool:?}")),
            ToolAction::MoveCamera(m) => Some(format!("camera {m:?}")),
            ToolAction::CommitTransform { delta, name } => {
                Some(format!("{name} by {}", delta.w_axis.truncate()))
            }
            ToolAction::Notify(notice, message) => Some(format!("{notice:?}: {message}")),
            ToolAction::Say(status) => Some(status.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [
            "no camera move \"spin\"",
            "layer 0",
            "tool Some(\"Box Select\")",
            "camera FrameSelection",
            "Move Right by [1, 0, 0]",
            "Info: Asked the app",
        ]
    );
}

/// The plugin hears what happens in the app through its frame hook, and
/// later calls see what it heard.
#[test]
fn a_plugin_hears_what_happens() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let events = [
        gw_plugin_api::AppEvent::Edited {
            name: "Box Select".into(),
        },
        gw_plugin_api::AppEvent::ToolChanged { tool: None },
        gw_plugin_api::AppEvent::Closed,
    ];
    for hook in registry.frame_hooks_mut() {
        hook.on_events(&events);
    }
    let doc = document();
    let actions = run_in_app(&mut registry, "Events Heard", &doc).expect("it runs");
    let heard = actions.iter().find_map(|a| match a {
        ToolAction::Say(status) => Some(status.as_str()),
        _ => None,
    });
    assert_eq!(
        heard,
        Some("Edited(\"Box Select\"); ToolChanged(None); Closed")
    );
}

#[test]
fn a_plugin_reads_the_document_in_chunks_and_asks_for_a_selection() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let actions = plugin.run_menu_item("faint", &doc).expect("it runs");
    let [Action::Status(status), Action::Select((indices, _, label))] = &actions[..] else {
        panic!("a status and a selection, not {actions:?}");
    };
    // Past the plugin's 65536-splat chunks; the hidden splat 0 is left out.
    let expected: Vec<u32> = (3..SPLATS as u32).step_by(3).collect();
    assert_eq!(indices, &expected);
    assert_eq!(status, &format!("{} faint splats", expected.len()));
    assert_eq!(label, "Select Faint Splats");
    let mut doc = doc;
    let select = gw_plugin_api::gw_core::Edit::Select {
        splats: gw_plugin_api::gw_core::Splats::Indices(indices.clone()),
        mode: SelectionMode::Set,
    };
    make(Named::new(label.clone(), select, &doc), &mut doc);
    assert_eq!(doc.selected_count(), expected.len());
}

#[test]
fn a_plugin_can_hand_work_to_the_gpu_and_keep_state() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let actions = plugin.run_menu_item("brighter", &doc).expect("it runs");
    let [Action::SelectByFilter((shader, _, _))] = &actions[..] else {
        panic!("a GPU selection, not {actions:?}");
    };
    assert!(shader.source.contains("fn keep"));
    // One white splat among grey ones raises the average a little above grey.
    let average = shader.params[0].0;
    assert!(average > 0.5 && average < 0.51, "{average}");

    // On, then off again: the plugin remembers between calls.
    let colors = |plugin: &WasmPlugin| match &plugin.run_menu_item("by-opacity", &doc).unwrap()[..]
    {
        [Action::SetSplatColors(shader)] => shader.is_some(),
        other => panic!("splat colors, not {other:?}"),
    };
    assert!(colors(&plugin));
    assert!(!colors(&plugin));
}

#[test]
fn errors_go_back_as_messages() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let empty = Document::new(SplatCloud::default(), "empty");
    let err = plugin.run_menu_item("brighter", &empty).unwrap_err();
    assert!(
        matches!(err, CallError::Plugin(ref m) if m == "no splats to compare"),
        "{err}"
    );
    assert!(plugin.run_menu_item("nope", &empty).is_err());
    assert!(plugin.broken().is_none(), "an error isn't a crash");
}

#[test]
#[cfg_attr(wcmp, ignore = "calls can't be stopped on wcmp")]
fn a_plugin_that_runs_too_long_is_stopped_and_switched_off() {
    let limits = Limits {
        time: Duration::from_millis(200),
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let doc = document();
    let started = Instant::now();
    let err = plugin.run_menu_item("loop", &doc).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(matches!(err, CallError::Trapped(_)), "{err}");
    let why = plugin.broken().expect("switched off").to_owned();
    assert!(why.contains("interrupt"), "{why}");
    // Its other items don't run any more.
    let again = plugin.run_menu_item("faint", &doc).unwrap_err();
    assert!(matches!(again, CallError::Trapped(ref w) if *w == why));
}

/// On wcmp too: the component's memories are given the limit as their
/// maximum before it's compiled (`memory.rs`).
#[test]
fn a_plugin_that_panics_or_grabs_too_much_memory_is_switched_off() {
    let limits = Limits {
        memory: 256 << 20,
        ..limits()
    };
    for item in ["panic", "hog"] {
        let Some(plugin) = load(limits) else {
            return;
        };
        let err = plugin.run_menu_item(item, &document()).unwrap_err();
        assert!(matches!(err, CallError::Trapped(_)), "{item}: {err}");
        assert!(plugin.broken().is_some());
    }
}

/// A call over its time limit switches the plugin off: stopped there
/// natively, and on wcmp, which can't stop it, once it returns.
#[test]
fn a_call_over_its_time_limit_switches_the_plugin_off() {
    let limits = Limits {
        view_time: Duration::ZERO,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let err = plugin.view("filter", &document()).unwrap_err();
    assert!(matches!(err, CallError::Trapped(_)), "{err}");
    let why = plugin.broken().expect("switched off");
    if cfg!(wcmp) {
        assert!(why.starts_with("it ran for "), "{why}");
        assert!(why.ends_with(" ms, over its time limit of 0 ms"), "{why}");
    } else {
        assert!(why.contains("interrupt"), "{why}");
    }
}

/// On wcmp, each call into a plugin is marked while it runs, from what
/// it's asked as it starts, so one that never returns leaves its mark; a
/// call that traps doesn't.
#[cfg(wcmp)]
#[test]
fn calls_are_marked_while_they_run_on_wcmp() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gw_plugin_wasm::CallMarks;

    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    impl CallMarks for Log {
        fn begin(&self, id: &str) {
            self.0.borrow_mut().push(format!("begin {id}"));
        }

        fn end(&self, id: &str) {
            self.0.borrow_mut().push(format!("end {id}"));
        }
    }

    let Some(component) = component() else {
        return;
    };
    let log = Rc::new(Log::default());
    let host = PluginHost::new(limits())
        .unwrap()
        .with_call_marks(log.clone());
    let plugin = host.load(component).unwrap();
    let pairs = ["begin gausswerk.example", "end gausswerk.example"];
    assert_eq!(*log.0.borrow(), pairs, "asked what it adds, in one mark");
    log.0.borrow_mut().clear();
    plugin.run_menu_item("faint", &document()).unwrap();
    assert_eq!(*log.0.borrow(), pairs);
    log.0.borrow_mut().clear();
    plugin.run_menu_item("panic", &document()).unwrap_err();
    assert_eq!(*log.0.borrow(), pairs, "a trap ends its mark");
}

/// `f` with an editor context like the app's, whose actions go to
/// `actions`.
fn with_context<R>(
    doc: &Document,
    actions: &mut Vec<ToolAction>,
    f: impl FnOnce(EditorContext<'_>) -> R,
) -> R {
    with_busy_context(doc, Busy::default(), actions, f)
}

/// As [`with_context`], with `busy` keeping edits from being made, or not.
fn with_busy_context<R>(
    doc: &Document,
    busy: Busy,
    actions: &mut Vec<ToolAction>,
    f: impl FnOnce(EditorContext<'_>) -> R,
) -> R {
    let (mut selection, mut transform) =
        (SelectionSettings::default(), TransformSettings::default());
    let mut view = ViewSettings::default();
    let target = TransformTarget {
        pivot: Vec3::ZERO,
        orientation: Quat::IDENTITY,
        selected: 0,
        faces: 0,
    };
    let camera = CameraFocus {
        target: Vec3::ZERO,
        distance: 1.0,
        up_frame: Quat::IDENTITY,
        eye: Vec3::Z,
        orthographic: false,
        fov_y: 1.0,
    };
    let ctx = EditorContext::new(
        doc,
        &mut selection,
        &mut transform,
        &mut view,
        busy,
        target,
        camera,
        actions,
    );
    f(ctx)
}

/// Runs the menu item labelled `label` the way the app does (then the
/// frame hooks, which make its edits), for the actions it leaves.
fn run_in_app(registry: &mut Registry, label: &str, doc: &Document) -> Option<Vec<ToolAction>> {
    let mut actions = Vec::new();
    let item = registry
        .menu_items_mut()
        .iter_mut()
        .find(|m| m.name() == label)?;
    let ran = with_context(doc, &mut actions, |mut ctx| {
        item.enabled(&ctx).then(|| item.run(&mut ctx)).is_some()
    });
    // The frame that sends its call, and the next, which does its answer.
    for _ in 0..2 {
        with_context(doc, &mut actions, |mut ctx| {
            frame_hooks_alone(registry, &mut ctx)
        });
    }
    ran.then_some(actions)
}

/// Ends a frame as the app does: calls the frame hooks (which do the
/// answers that have come), each the asker of what it asks, then, once the
/// frame's edits would be made, has them send the calls asked for this
/// frame, and waits for those to be answered (on the plugins' threads), so
/// the next frame finds them. `ui` is woken by answers.
fn frame_hooks(registry: &mut Registry, ui: &egui::Context, ctx: &mut EditorContext<'_>) {
    for (i, hook) in registry.frame_hooks_mut().iter_mut().enumerate() {
        ctx.set_asker(Some(Asker::Hook(i)));
        hook.frame(ui, ctx);
    }
    send_calls(registry, ui, Some(ctx.document()));
}

/// Has the frame hooks send the calls asked for since the last time, with
/// `doc` (as the app does at the end of a frame), and waits for their
/// answers.
fn send_calls(registry: &mut Registry, ui: &egui::Context, doc: Option<&Document>) {
    for hook in registry.frame_hooks_mut() {
        hook.after_frame(ui, doc);
    }
    wait_for_calls();
}

/// [`frame_hooks`] outside a UI, which no answer needs to wake.
fn frame_hooks_alone(registry: &mut Registry, ctx: &mut EditorContext<'_>) {
    frame_hooks(registry, &egui::Context::default(), ctx);
}

#[test]
fn the_plugins_menu_items_edit_through_undo_and_are_switched_off_when_it_crashes() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert_eq!(info.name, "WebAssembly Example");
    assert!(info.menu_items.contains(&"Select Faint Splats"));

    let mut doc = document();
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).unwrap();
    let named = actions
        .into_iter()
        .find_map(|a| match a {
            ToolAction::Edit(named) => Some(named),
            _ => None,
        })
        .expect("an edit");
    let mut history = make(named, &mut doc);
    assert_eq!(doc.selected_count(), SPLATS / 3 - 1);
    history.undo(&mut doc);
    assert_eq!(doc.selected_count(), 0);

    let actions = run_in_app(&mut registry, "Panic", &doc).unwrap();
    assert!(matches!(&actions[..], [ToolAction::Say(s)] if s.contains("stopped")));
    assert!(
        run_in_app(&mut registry, "Select Faint Splats", &doc).is_none(),
        "greyed out"
    );
}

/// A menu item's answer is done by the plugin's frame hook, not by the
/// item: it waits for the hook, and in it while edits can't be made.
#[test]
fn a_menu_items_edits_wait_for_the_frame_hook_and_for_edits_to_be_allowed() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let mut actions = Vec::new();
    let item = registry
        .menu_items_mut()
        .iter_mut()
        .find(|m| m.name() == "Select Faint Splats")
        .unwrap();
    with_context(&doc, &mut actions, |mut ctx| item.run(&mut ctx));
    assert!(actions.is_empty(), "nothing done by the item itself");
    // The frame ends, and its call is sent.
    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "its answer comes later");

    let busy = Busy {
        job: Some("Something".into()),
        ..Busy::default()
    };
    with_busy_context(&doc, busy, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "kept while a job runs");

    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    let edits = |actions: &[ToolAction]| {
        let edit = |a: &&ToolAction| matches!(a, ToolAction::Edit(_));
        actions.iter().filter(edit).count()
    };
    assert_eq!(edits(&actions), 1);
    actions.clear();
    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "done once");
}

/// The menu item `label` of the plugin in `registry`.
fn menu_item<'r>(
    registry: &'r mut Registry,
    label: &str,
) -> &'r mut Box<dyn gw_plugin_api::MenuItem> {
    let items = registry.menu_items_mut().iter_mut();
    items.into_iter().find(|m| m.name() == label).unwrap()
}

/// A call runs on the plugin's thread: the UI goes on while it runs, even
/// one that never returns, until the time limit stops it.
#[test]
#[cfg_attr(wcmp, ignore = "calls run on the UI thread on wcmp")]
fn the_ui_doesnt_wait_for_a_plugin_that_runs_long() {
    let limits = Limits {
        time: Duration::from_millis(500),
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let mut actions = Vec::new();
    let ui = egui::Context::default();
    let started = Instant::now();
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Loop Forever").run(&mut ctx);
        for hook in registry.frame_hooks_mut() {
            hook.frame(&ui, &mut ctx);
            hook.after_frame(&ui, Some(&doc));
        }
    });
    // The frame is over (its call sent) long before the plugin is
    // stopped. A call made next waits behind it.
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(250), "{elapsed:?}");
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    assert!(actions.is_empty());

    // Once stopped: the first is answered with why, the second with the
    // plugin switched off, in order.
    for _ in 0..2 {
        with_context(&doc, &mut actions, |mut ctx| {
            frame_hooks(&mut registry, &ui, &mut ctx)
        });
    }
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    let statuses: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::Say(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    let [first, second] = statuses[..] else {
        panic!("{statuses:?}");
    };
    assert!(
        first.starts_with("Loop Forever: the plugin stopped"),
        "{first}"
    );
    assert!(first.contains("interrupt"), "{first}");
    assert!(
        second.starts_with("Select Faint Splats: the plugin stopped"),
        "{second}"
    );
}

/// The plugin's thread wakes the UI once an answer is there, so the frame
/// that uses it comes without input; the frame hook says which UI.
#[test]
fn an_answer_wakes_the_ui() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let ui = egui::Context::default();
    // A frame, so the context's repaints are counted.
    let frame = |ui: &egui::Context, registry: &mut Registry| {
        let mut actions = Vec::new();
        let mut output = ui.run_ui(egui::RawInput::default(), |_| {
            with_context(&doc, &mut actions, |mut ctx| {
                frame_hooks(registry, ui, &mut ctx)
            });
        });
        // The font atlas, which nothing here draws.
        output.textures_delta.clear();
        actions
    };
    frame(&ui, &mut registry);
    // Asks for one more frame when it first hears of the UI (for answers
    // sent before then).
    assert!(ui.has_requested_repaint());
    // Frames until nothing more is asked (the settings it asks for in its
    // first frame are answered, which wakes it once more).
    for _ in 0..5 {
        frame(&ui, &mut registry);
        wait_for_calls();
        if !ui.has_requested_repaint() {
            break;
        }
    }
    assert!(!ui.has_requested_repaint(), "nothing asked");

    let mut actions = Vec::new();
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    // Sent at the end of the frame; nothing else asks for one.
    send_calls(&mut registry, &ui, Some(&doc));
    assert!(ui.has_requested_repaint(), "woken by the answer");
    let actions = frame(&ui, &mut registry);
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

/// An answer made on a document closed since (another file opened) is
/// dropped: its edits would land in another scene.
#[test]
fn an_answer_for_a_closed_document_is_dropped() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let (old, new) = (document(), document());
    let mut actions = Vec::new();
    with_context(&old, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    for _ in 0..2 {
        with_context(&new, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    assert!(actions.is_empty(), "nothing done");
    // The same on the document it was made on.
    with_context(&new, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    for _ in 0..2 {
        with_context(&new, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

/// A plugin's panel in a window of its own, as the app's dock would show
/// it: the state of an egui_kittest harness.
struct App {
    registry: Registry,
    doc: Document,
    /// What the panel asked for, every frame's.
    actions: Vec<ToolAction>,
    /// What the panels drew in the scene last frame.
    scene: SceneGeometry,
    panel: &'static str,
}

impl App {
    fn new(plugin: WasmPlugin, panel: &'static str) -> Self {
        let mut registry = Registry::default();
        registry.register(plugin);
        Self {
            registry,
            doc: document(),
            actions: Vec::new(),
            scene: SceneGeometry::default(),
            panel,
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let panel = self
            .registry
            .panels_mut()
            .iter_mut()
            .find(|p| p.title() == self.panel)
            .expect("the panel is registered");
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            ctx.set_asker(Some(Asker::Panel(0)));
            panel.ui(ui, &mut ctx)
        });
        // Every panel's overlay, open or not, as the viewport does.
        let scene = ScenePainter::new(1.0);
        let view = ViewInfo {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
        };
        let camera = CameraFocus {
            target: Vec3::ZERO,
            distance: 1.0,
            up_frame: Quat::IDENTITY,
            eye: Vec3::Z,
            orthographic: false,
            fov_y: 1.0,
        };
        let rect = ui.max_rect();
        let ctx = OverlayContext::new(&self.doc, ui.painter(), &scene, rect, (view, camera));
        for panel in self.registry.panels_mut() {
            panel.viewport_overlay(&ctx);
        }
        self.scene = scene.take();
        // Last, as in the app. Its wait means what was asked this frame
        // has its answer, and its wake-up, before the harness decides
        // whether to step another frame.
        let registry = &mut self.registry;
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            frame_hooks(registry, ui.ctx(), &mut ctx)
        });
    }

    /// What the plugin's frame hook asked the app for so far, taken.
    fn hook_asked(&mut self) -> Vec<(RequestId, Request)> {
        let mut asked = Vec::new();
        for action in std::mem::take(&mut self.actions) {
            match action {
                ToolAction::Ask {
                    asker: Asker::Hook(0),
                    id,
                    request,
                } => asked.push((id, request)),
                other => self.actions.push(other),
            }
        }
        asked
    }

    /// Hands the plugin's frame hook the answer to its request `id`, as
    /// the app does.
    fn answer_hook(&mut self, id: RequestId, answer: Answer) {
        let hook = &mut self.registry.frame_hooks_mut()[0];
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            ctx.set_asker(Some(Asker::Hook(0)));
            hook.answered(id, answer, &mut ctx);
        });
    }

    /// The edits asked for so far, applied to the document.
    fn apply_edits(&mut self) {
        for action in self.actions.drain(..) {
            if let ToolAction::Edit(named) = action {
                make(named, &mut self.doc);
            }
        }
    }
}

fn harness(app: App) -> Harness<'static, App> {
    Harness::new_ui_state(|ui, app: &mut App| app.draw(ui), app)
}

#[test]
fn a_panel_is_drawn_from_the_widgets_the_plugin_lists() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let panels: Vec<_> = plugin.panels().map(|(_, title)| title.to_owned()).collect();
    assert_eq!(panels[0], "Opacity Filter");
    let mut harness = harness(App::new(plugin, "Opacity Filter"));
    harness.run();
    // Counted in the plugin: every third splat is faint, but splat 0 is
    // hidden.
    harness.get_by_label("49,999 of 149,999 splats below");
    // Where they are, as an image the plugin made.
    harness.get_by_label("Where the splats below are");
    assert_eq!(textures(&harness, "Opacity Filter/map").len(), 1);

    harness.get_by_label("Select").click();
    harness.run();
    let app = harness.state_mut();
    app.apply_edits();
    assert_eq!(app.doc.selected_count(), 49_999);

    harness.get_by_label("Show").click();
    harness.run();
    let colors = harness.state().actions.iter().find_map(|a| match a {
        ToolAction::SetSplatColors { colors, .. } => Some(colors.clone()),
        _ => None,
    });
    let colors = colors.flatten().expect("the preview's colors");
    assert_eq!(colors.params[0][0], 0.1);
}

#[test]
fn a_slider_previews_while_dragged_and_counts_when_let_go() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let drag = |value: f64, done: bool| Event {
        id: "threshold".into(),
        value: Value::Number(value),
        done,
    };
    let count = |plugin: &WasmPlugin| {
        let widgets = plugin.view("filter", &doc).unwrap();
        check(&widgets).unwrap();
        let count = widgets.into_iter().find(|w| w.id == "count").unwrap();
        (count.label, count.enabled)
    };
    assert_eq!(count(&plugin).0, "49,999 of 149,999 splats below");

    let show = Event {
        id: "preview".into(),
        value: Value::Toggled(true),
        done: true,
    };
    plugin.update("filter", &show, &doc).unwrap();
    // Recolored as the slider moves; the count waits (greyed out).
    let actions = plugin.update("filter", &drag(0.001, false), &doc).unwrap();
    assert!(matches!(&actions[..], [Action::SetSplatColors(Some(_))]));
    assert_eq!(
        count(&plugin),
        ("49,999 of 149,999 splats below".into(), false)
    );
    plugin.update("filter", &drag(0.001, true), &doc).unwrap();
    assert_eq!(count(&plugin), ("0 of 149,999 splats below".into(), true));
}

#[test]
fn the_histogram_stays_greyed_out_while_its_count_is_out_of_date() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut doc = document();
    let histogram = |doc: &Document| {
        let widgets = plugin.view("filter", doc).unwrap();
        check(&widgets).unwrap();
        let histogram = widgets.into_iter().find(|w| w.id == "histogram");
        histogram.map(|w| w.enabled)
    };
    assert_eq!(histogram(&doc), Some(true));
    // While the slider is dragged the count waits, and so does the
    // histogram if the document changes meanwhile (as it does for a cloud
    // too large to count in `view`): it's shown greyed out, not dropped.
    let drag = |done| Event {
        id: "threshold".into(),
        value: Value::Number(0.05),
        done,
    };
    plugin.update("filter", &drag(false), &doc).unwrap();
    doc.set_flags(&[1], SplatState::SELECTED, true);
    assert_eq!(histogram(&doc), Some(false));
    plugin.update("filter", &drag(true), &doc).unwrap();
    assert_eq!(histogram(&doc), Some(true));
}

#[test]
fn a_panel_is_asked_for_its_widgets_again_only_after_a_change() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Views"));
    harness.run();
    harness.run_steps(5);
    harness.get_by_label("Viewed 1 times");
    harness.get_by_label("Again").click();
    harness.run();
    harness.get_by_label("Viewed 2 times");
    // An edit, an undo or another file (any change to a layer bumps the
    // revision).
    harness.state_mut().doc.layer_mut(0);
    harness.run();
    harness.get_by_label("Viewed 3 times");
}

#[test]
fn widgets_that_cant_be_drawn_are_turned_away() {
    let widget = |id: &str, kind| Widget {
        id: id.into(),
        label: String::new(),
        hint: None,
        enabled: true,
        kind,
    };
    let (row, end) = (
        || widget("", WidgetKind::Row),
        || widget("", WidgetKind::End),
    );
    let button = |id| widget(id, WidgetKind::Button);
    assert!(check(&[row(), button("a"), end()]).is_ok());
    assert!(check(&[row(), button("a")]).is_err(), "not closed");
    assert!(check(&[button("a"), end()]).is_err(), "nothing to close");
    assert!(
        check(&[button("a"), button("a")]).is_err(),
        "the same id twice"
    );
    let slider = |min, max| {
        widget(
            "s",
            WidgetKind::Slider(gw_plugin_wasm::Slider {
                value: 0.5,
                min,
                max,
                logarithmic: false,
            }),
        )
    };
    assert!(check(&[slider(0.0, 1.0)]).is_ok());
    assert!(check(&[slider(1.0, 0.0)]).is_err());
    assert!(check(&[slider(0.0, f64::NAN)]).is_err());
    let many: Vec<_> = (0..=gw_plugin_wasm::MAX_WIDGETS)
        .map(|_| widget("", WidgetKind::Separator))
        .collect();
    assert!(check(&many).is_err());

    // A plugin's: the panel says why instead.
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Unclosed Row"));
    harness.run();
    harness.get_by_label("a `row` or `collapsing` without an `end`");
}

#[test]
#[cfg_attr(wcmp, ignore = "calls can't be stopped on wcmp")]
fn a_slow_view_switches_the_plugin_off() {
    let Some(plugin) = load(Limits::default()) else {
        return;
    };
    let started = Instant::now();
    let mut harness = harness(App::new(plugin, "Slow View"));
    harness.run();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stopped after 50 ms"
    );
    // "The plugin stopped: … wasm trap: interrupt".
    harness.get_by_label_contains("The plugin stopped");
    harness.get_by_label_contains("interrupt");
    let App { registry, doc, .. } = harness.state_mut();
    assert!(
        run_in_app(registry, "Select Faint Splats", doc).is_none(),
        "its menu items are greyed out too"
    );
}

/// The minimal guest (`plugins/wasm-minimal`) as built for 0.2.0: only
/// `about` and `menus`.
fn minimal() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-0.2.0.wasm")
}

/// What a plugin says about itself (its `gausswerk:manifest` section) is
/// read before it runs, as its rights are. One without a manifest has
/// none; one whose manifest isn't right isn't loaded, with why.
#[test]
fn a_plugins_manifest_is_read_before_it_starts() {
    let Some(component) = component() else {
        return;
    };
    let host = PluginHost::new(limits()).unwrap();
    let prepared = host.prepare(component).expect("it's prepared");
    let manifest = prepared.manifest().expect("a manifest");
    assert_eq!(manifest.id, "gausswerk.example");
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(manifest.name.as_deref(), Some("WebAssembly Example"));
    let reasons: BTreeSet<_> = manifest.reasons.keys().copied().collect();
    assert_eq!(
        reasons,
        BTreeSet::from([Right::Edit, Right::Jobs, Right::Files])
    );
    let plugin = prepared.start().expect("it starts");
    let id = plugin.manifest().map(|m| m.id.as_str());
    assert_eq!(id, Some("gausswerk.example"));
    assert!(host.prepare(&minimal()).unwrap().manifest().is_none());

    // The same component with an id that isn't one in its section (as
    // long, so the rest of the file stays as it was).
    let bytes = std::fs::read(component).unwrap();
    let find = |what: &[u8], from: usize| {
        let found = bytes[from..].windows(what.len()).position(|w| w == what);
        from + found.expect("in the file")
    };
    let (good, bad) = (b"\"gausswerk.example\"", b"\"Gausswerk.example\"");
    let at = find(good, find(b"gausswerk:manifest", 0));
    let mut broken = bytes.clone();
    broken[at..at + bad.len()].copy_from_slice(bad);
    let dir = cache_dir("broken-manifest");
    std::fs::write(dir.join("broken.wasm"), broken).unwrap();
    let Err(e) = host.prepare(&dir.join("broken.wasm")) else {
        panic!("loaded with a broken manifest");
    };
    let why = format!("{e:#}");
    assert!(
        why.contains("its manifest (`gausswerk:manifest`) isn't right"),
        "{why}"
    );
    assert!(why.contains("isn't `author.plugin`"), "{why}");
}

#[test]
fn a_menu_item_can_be_on_the_tools_rail_too() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let items = registry.menu_items_mut();
    let rail = |label: &str| {
        let item = items.iter().find(|m| m.name() == label).expect(label);
        (item.role(), item.icon().to_owned())
    };
    // From `menu-item-roles`.
    assert_eq!(
        rail("Delete Faint Splats"),
        (Some(Role::CleanUp), icons::BROOM.to_owned())
    );
    assert_eq!(
        rail("Select Faint Splats"),
        (None, icons::PUZZLE_PIECE.to_owned())
    );
}

#[test]
fn a_plugin_with_only_menus_has_nothing_else() {
    let host = PluginHost::new(limits()).unwrap();
    let plugin = host.load(&minimal()).expect("it loads");
    assert_eq!(plugin.panels().count(), 0);
    let mut registry = Registry::default();
    registry.register(plugin);
    assert_eq!(registry.menu_items_mut().len(), 1);
    assert!(registry.tools_mut().is_empty());
    assert!(registry.formats().is_empty() && registry.mesh_formats().is_empty());
    // It only reads: the right every plugin has.
    let plugin = host.load(&minimal()).unwrap();
    assert_eq!(plugin.rights(), &BTreeSet::from([Right::Scene]));
    let actions = plugin.run_menu_item("faint", &document()).unwrap();
    let [Action::Status(_), Action::Select((indices, _, _))] = &actions[..] else {
        panic!("a status and a selection, not {actions:?}");
    };
    let expected: Vec<u32> = (3..SPLATS as u32).step_by(3).collect();
    assert_eq!(indices, &expected);
}

#[test]
fn a_plugin_built_for_the_first_contract_is_turned_away_with_why() {
    // The example as built for 0.1.0, which 0.2 hosts don't run.
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/example-0.1.0.wasm");
    let host = PluginHost::new(limits()).unwrap();
    let Err(e) = host.prepare(&fixture) else {
        panic!("a 0.1 plugin is prepared");
    };
    let message = format!("{e:#}");
    // wcmp (the web) says "host error: " first.
    let message = message.strip_prefix("host error: ").unwrap_or(&message);
    assert_eq!(
        message,
        format!(
            "built for version 0.1.0 of the plugin contract, but this app runs plugins built \
             for 0.2 (up to {})",
            gw_plugin_wasm::WIT_VERSION
        )
    );
}

/// A plugin's rights come from what it imports, read before it starts.
#[test]
fn a_plugins_rights_are_read_from_its_imports_before_it_starts() {
    let Some(component) = component() else {
        return;
    };
    let host = PluginHost::new(limits()).unwrap();
    let prepared = host.prepare(component).expect("it's prepared");
    assert_eq!(prepared.file_name(), "gw_wasm_example.wasm");
    // The example edits, runs jobs and reads the files a mesh list names.
    let all = BTreeSet::from(Right::ALL);
    assert_eq!(prepared.rights(), &all);
    let plugin = prepared.start().expect("it starts");
    assert_eq!(plugin.rights(), &all);
    assert!(plugin.run_menu_item("faint", &document()).is_ok());

    // A folder's plugins, prepared in file name order.
    let dir = cache_dir("prepare-dir");
    std::fs::copy(component, dir.join("b.wasm")).unwrap();
    std::fs::copy(minimal(), dir.join("a.wasm")).unwrap();
    std::fs::write(dir.join("notes.txt"), "not a plugin").unwrap();
    let prepared = host.prepare_dir(&dir);
    let found: Vec<_> = prepared
        .iter()
        .map(|(_, p)| {
            let p = p.as_ref().expect("prepared");
            (p.file_name(), p.rights().len())
        })
        .collect();
    assert_eq!(found, [("a.wasm", 1), ("b.wasm", 4)]);
}

#[test]
fn a_panel_leaves_slow_work_for_update() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    // Past what the example counts in `view` (2M splats).
    let n = 2_000_001;
    let mut cloud = SplatCloud::with_capacity(n, 0);
    cloud.positions.resize(n, [0.0; 3]);
    cloud.scales.resize(n, [-3.0; 3]);
    cloud.rotations.resize(n, [1.0, 0.0, 0.0, 0.0]);
    cloud.opacities.resize(n, -5.0);
    cloud.sh_dc.resize(n, [0.0; 3]);
    let doc = Document::new(cloud, "large");
    let ids = |plugin: &WasmPlugin| -> Vec<(String, String)> {
        let widgets = plugin.view("filter", &doc).unwrap();
        widgets.into_iter().map(|w| (w.id, w.label)).collect()
    };
    let before = ids(&plugin);
    assert!(before.contains(&("count".into(), "Not counted".into())));
    assert!(before.iter().any(|(id, _)| id == "recount"));
    let click = Event {
        id: "recount".into(),
        value: Value::Clicked,
        done: true,
    };
    plugin.update("filter", &click, &doc).unwrap();
    let after = ids(&plugin);
    assert!(after.contains(&("count".into(), "2,000,001 of 2,000,001 splats below".into())));
    assert!(!after.iter().any(|(id, _)| id == "recount"));
}

#[test]
fn a_panel_draws_in_the_scene_while_its_plugin_says_so() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Opacity Filter");
    // The layer moved up by 10: overlays are in world space.
    app.doc.layer_mut(0).transform = Trs {
        translation: Vec3::new(0.0, 10.0, 0.0),
        ..Trs::IDENTITY
    };
    let mut harness = harness(app);
    harness.run();
    assert!(harness.state().scene.is_empty(), "nothing until previewing");

    harness.get_by_label("Show").click();
    harness.run();
    let lines = &harness.state().scene.lines;
    // A box around the faint splats: splats 3 to 149,997 along x.
    assert_eq!(lines.len(), 12);
    let xs = lines.iter().flat_map(|l| [l.a.x, l.b.x]);
    let (min, max) = xs.fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
    assert_eq!((min, max), (3.0, 149_997.0));
    assert!(lines.iter().all(|l| l.a.y == 10.0 && l.b.y == 10.0));
    assert_eq!(lines[0].color, [255, 38, 26, 255]);

    harness.get_by_label("Show").click();
    harness.run();
    assert!(harness.state().scene.is_empty());
}

#[test]
fn a_panels_settings_are_kept_between_sessions() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut first = harness(App::new(plugin, "Opacity Filter"));
    first.run();
    first.get_by_label("Show").click();
    first.run();
    let saved = first.state().registry.save_settings();
    let mine = &saved["panel/Opacity Filter"];
    assert!(mine.starts_with("1 0.1 0 1 "), "{mine}");

    // The next session: a new instance of the plugin, with the settings.
    let mut registry = Registry::default();
    registry.register(load(limits()).unwrap());
    registry.load_settings(&saved);
    let mut next = harness(App {
        registry,
        ..App::new(load(limits()).unwrap(), "Opacity Filter")
    });
    next.run();
    assert_eq!(next.state().scene.lines.len(), 12, "previewing again");

    // Settings it doesn't understand are left alone.
    let plugin = load(limits()).unwrap();
    let mut registry = Registry::default();
    registry.register(plugin);
    let garbled = [("panel/Opacity Filter".to_owned(), "9 x".to_owned())].into();
    registry.load_settings(&garbled);
    let mut other = harness(App {
        registry,
        ..App::new(load(limits()).unwrap(), "Opacity Filter")
    });
    other.run();
    assert!(other.state().scene.is_empty());
}

#[test]
fn a_panels_view_and_events_go_by_its_id() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let widgets = plugin.view("views", &doc).unwrap();
    check(&widgets).unwrap();
    assert!(matches!(widgets[1].kind, WidgetKind::Button));
    let again = Event {
        id: "again".into(),
        value: Value::Clicked,
        done: true,
    };
    assert!(plugin.update("views", &again, &doc).unwrap().is_empty());
    // A panel it doesn't have isn't asked about.
    let Err(CallError::Plugin(e)) = plugin.view("nothing", &doc) else {
        panic!("no panel");
    };
    assert_eq!(e, "no panel nothing");
}

/// The ids of the textures named `name` (a panel's title, `/`, an image's
/// id).
fn textures<S>(harness: &Harness<'_, S>, name: &str) -> Vec<egui::TextureId> {
    let manager = harness.ctx.tex_manager();
    let manager = manager.read();
    let named = manager.allocated().filter(|(_, meta)| meta.name == name);
    named.map(|(id, _)| *id).collect()
}

#[test]
fn new_widgets_are_drawn_and_send_events() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    harness.get_by_label("Checkerboard");
    harness.get_by_label("Curve");
    assert_eq!(textures(&harness, "New Widgets/checker").len(), 1);
    // The curve, in its color: one path through its five points.
    let green = egui::Color32::from_rgb(51, 204, 77);
    let curves = harness.output().shapes.iter().filter(|clipped| {
        matches!(&clipped.shape, egui::Shape::Path(path)
            if path.points.len() == 5 && path.stroke.color == egui::epaint::ColorMode::Solid(green))
    });
    assert_eq!(curves.count(), 1);
    let progress = harness.get_by_role(egui::accesskit::Role::ProgressIndicator);
    assert_eq!(progress.accesskit_node().numeric_value(), Some(25.0));

    // A number dragged: events while it moves, a last one when let go.
    let number = harness.get_by_role(egui::accesskit::Role::SpinButton);
    let from = number.rect().center();
    harness.drag_at(from);
    harness.run();
    harness.hover_at(from + egui::vec2(20.0, 0.0));
    harness.run();
    harness.get_by_label_contains(", not done");
    harness.drop_at(from + egui::vec2(20.0, 0.0));
    harness.run();
    harness.get_by_label_contains(", done");
    assert!(
        harness.query_by_label("amount 2.5, done").is_none(),
        "moved"
    );

    // Text typed over several lines: done once the field is left.
    harness
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .focus();
    harness.run();
    harness
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("a\nb");
    harness.run();
    harness.get_by_label("notes \"a\\nb\", not done");
    harness.key_press(egui::Key::Escape);
    harness.run();
    harness.get_by_label("notes \"a\\nb\", done");
}

#[test]
fn an_image_is_uploaded_again_only_when_it_changes() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "New Widgets"));
    harness.run();
    let first = textures(&harness, "New Widgets/checker");
    // Asked for again, with the same pixels: the same texture.
    harness.get_by_label("Again").click();
    harness.run();
    harness.get_by_label("again");
    assert_eq!(textures(&harness, "New Widgets/checker"), first);
    // Other pixels: a new texture, and the old one gone.
    harness.get_by_label("Flip").click();
    harness.run();
    harness.get_by_label("flipped");
    let flipped = textures(&harness, "New Widgets/checker");
    assert_eq!(flipped.len(), 1);
    assert_ne!(flipped, first);
}

#[test]
fn bad_images_and_plots_are_turned_away_with_a_reason() {
    let widget = |kind| Widget {
        id: "w".into(),
        label: String::new(),
        hint: None,
        enabled: true,
        kind,
    };
    let image = |side: u32, bytes: usize| {
        widget(WidgetKind::Image(Image {
            width: side,
            height: side,
            pixels: vec![0; bytes],
            size: (10.0, 10.0),
        }))
    };
    assert!(check(&[image(2, 16)]).is_ok());
    assert_eq!(
        check(&[image(2, 15)]),
        Err("image w: 15 bytes for 2×2 pixels (16 expected)".into())
    );
    let side = gw_plugin_wasm::MAX_IMAGE_SIDE;
    assert!(check(&[image(side + 1, 0)]).is_err(), "too large a side");
    assert!(check(&[image(0, 0)]).is_err(), "no pixels");
    // Each one fits, but not all of them together.
    let large: Vec<_> = (0..5)
        .map(|k| Widget {
            id: k.to_string(),
            ..image(side, (side * side * 4) as usize)
        })
        .collect();
    assert!(check(&large[..4]).is_ok());
    assert!(check(&large).is_err(), "more than 16 MB of images");

    let plot = |points: Vec<(f64, f64)>| {
        widget(WidgetKind::Plot(Plot {
            series: vec![Series {
                name: String::new(),
                color: (1.0, 1.0, 1.0),
                points,
            }],
            x_label: String::new(),
            y_label: String::new(),
            height: 50.0,
        }))
    };
    assert!(check(&[plot(vec![(0.0, 1.0)])]).is_ok());
    assert!(check(&[plot(vec![(0.0, f64::INFINITY)])]).is_err());
    let many = vec![(0.0, 0.0); gw_plugin_wasm::MAX_PLOT_POINTS + 1];
    assert!(check(&[plot(many)]).is_err(), "too many points");

    let number = |min, max, speed| {
        widget(WidgetKind::Number(Number {
            value: 1.0,
            min,
            max,
            speed,
            decimals: None,
            suffix: String::new(),
        }))
    };
    assert!(check(&[number(None, None, 1.0)]).is_ok());
    assert!(check(&[number(Some(0.0), Some(2.0), 0.1)]).is_ok());
    assert!(check(&[number(Some(2.0), Some(0.0), 1.0)]).is_err());
    assert!(check(&[number(Some(f64::NAN), None, 1.0)]).is_err());
    assert!(check(&[number(None, None, 0.0)]).is_err(), "no speed");
    let rows = |rows| {
        widget(WidgetKind::TextArea(TextArea {
            text: String::new(),
            rows,
        }))
    };
    assert!(check(&[rows(3)]).is_ok());
    assert!(check(&[rows(0)]).is_err());
    assert!(check(&[widget(WidgetKind::Progress(f32::NAN))]).is_err());

    // A plugin's: the panel says why instead.
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut bad_image = harness(App::new(plugin, "Bad Image"));
    bad_image.run();
    bad_image.get_by_label("image image: 3 bytes for 4×4 pixels (64 expected)");
    let mut bad_plot = harness(App::new(load(limits()).unwrap(), "Bad Plot"));
    bad_plot.run();
    bad_plot.get_by_label("plot plot: a number that isn't one");
}

#[test]
fn a_plugins_format_writes_and_reads_files_on_another_thread() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert!(info.formats.contains(&"Point list (.xyz)"));
    // On a thread of its own, as the app's loader does, while the plugin's
    // instance stays on this one: each call starts a fresh instance there.
    let formats: Vec<Arc<dyn SplatFormat>> = registry.formats().to_vec();
    let (data, read) = elsewhere(move || {
        let xyz = formats.iter().find(|f| f.name() == "Point list (.xyz)");
        let mut data = Vec::new();
        // With the viewport's anti-aliasing filter on, which it says.
        xyz.unwrap().write(document().splats(), true, &mut data)?;
        let format = format_for(&formats, "points.xyz", &data).expect("found by extension");
        format.read(&data).map(|read| (data, read))
    })
    .expect("written and read");
    let head = b"# x y z r g b\n# antialiased\n0 0 0 128 128 128\n1 0 0 255 255 255\n";
    assert!(data.starts_with(head));

    // Past the plugin's chunks of 65536 splats, positions exactly as they
    // were, base colors to the nearest of 256 levels.
    let doc = document();
    let cloud = doc.splats();
    assert_eq!(read.cloud.positions, cloud.positions);
    assert!(read.antialiased);
    let base = |dc: f32| (0.5 + 0.282_094_8 * dc).clamp(0.0, 1.0);
    for (a, b) in read.cloud.sh_dc.iter().zip(&cloud.sh_dc) {
        assert!((base(a[0]) - base(b[0])).abs() < 0.6 / 255.0, "{a:?} {b:?}");
    }
    assert!(read.cloud.opacities.iter().all(|&o| o == 3.0));
}

#[test]
fn a_format_that_fails_or_misbehaves_stops_only_that_file() {
    let limits = Limits {
        file_time: Duration::from_millis(300),
        host_memory: 64 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let formats = registry.formats().to_vec();
    let read = |name: &str, data: &[u8]| {
        let format = format_for(&formats, name, data).expect("a format");
        format.read(data).err().expect("an error")
    };
    assert_eq!(
        read("a.xyz", b"1 2 3\n4 5\n"),
        "line 2: 2 numbers, not 3 or 6"
    );
    // Found by its first bytes, whatever its name.
    let lists = read("a.txt", b"misbehave:lists");
    assert!(lists.contains("don't agree"), "{lists}");
    let grow = read("a.txt", b"misbehave:grow");
    assert!(grow.contains("64 MB"), "{grow}");
    // On wcmp nothing stops a call while it runs.
    #[cfg(not(wcmp))]
    {
        let started = Instant::now();
        let endless = read("a.txt", b"misbehave:loop");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            endless.contains("stopped") && endless.contains("interrupt"),
            "{endless}"
        );
    }

    // Only that file's instance stopped: the plugin carries on.
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some_and(|a| a.iter().any(|a| matches!(a, ToolAction::Edit(_)))));
}

/// On wcmp a format's call over its time limit can't be stopped, but it
/// fails once it returns, and ends only the plugin's side instance, which is
/// made again: the next file and the plugin's menus carry on.
#[test]
#[cfg(wcmp)]
fn a_format_over_its_time_limit_fails_once_it_returns_on_wcmp() {
    let Some(plugin) = load(Limits {
        file_time: Duration::ZERO,
        ..limits()
    }) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let formats = registry.formats().to_vec();
    let xyz = format_for(
        &formats, "a.xyz", b"1 2 3
",
    )
    .expect("a format");
    for _ in 0..2 {
        let why = xyz
            .read(
                b"1 2 3
",
            )
            .err()
            .expect("over its limit");
        assert!(
            why.contains("the plugin stopped: it ran for")
                && why.ends_with("over its time limit of 0 ms"),
            "{why}"
        );
    }
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some_and(|a| a.iter().any(|a| matches!(a, ToolAction::Edit(_)))));
}

/// The job a menu item or panel asked the app for, if any.
fn take_job(actions: &mut Vec<ToolAction>) -> Option<Job> {
    let k = actions
        .iter()
        .position(|a| matches!(a, ToolAction::RunJob(_)))?;
    match actions.remove(k) {
        ToolAction::RunJob(job) => Some(job),
        _ => unreachable!(),
    }
}

/// Runs `job` on a thread of its own, as the app does, cancelling it after
/// `cancel` if given. On wcmp, on this one, where the plugin started, as
/// the single-threaded web build does: nothing can cancel it there while it
/// runs.
fn run_job(job: Job, cancel: Option<Duration>) -> Result<JobOutput, JobError> {
    let progress = job.handle.progress().clone();
    #[cfg(wcmp)]
    {
        assert!(cancel.is_none(), "jobs can't be cancelled on wcmp");
        (job.work)(&progress)
    }
    #[cfg(not(wcmp))]
    {
        #[expect(
            clippy::disallowed_methods,
            reason = "wasmtime runs on the desktop only"
        )]
        let worker = std::thread::spawn(move || (job.work)(&progress));
        if let Some(after) = cancel {
            std::thread::sleep(after);
            job.handle.cancel();
        }
        worker.join().expect("the job doesn't panic")
    }
}

/// `f`'s result, run on a thread of its own as the app's loader does. On
/// wcmp, on this one, as the single-threaded web build does: the plugin's
/// formats run where it started there (`side.rs`).
#[cfg_attr(
    not(wcmp),
    expect(
        clippy::disallowed_methods,
        reason = "wasmtime runs on the desktop only"
    )
)]
fn elsewhere<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    #[cfg(wcmp)]
    return f();
    #[cfg(not(wcmp))]
    std::thread::spawn(f).join().unwrap()
}

#[test]
fn a_panels_job_hands_back_what_it_found_for_the_gpu_to_measure() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    // The splats are 1 apart, but for splat 10, moved away.
    let distance = Event {
        id: "distance".into(),
        value: Value::Number(1.5),
        done: true,
    };
    plugin
        .update("isolated", &distance, &document())
        .expect("it takes the distance");
    let mut app = App::new(plugin, "Isolated Splats");
    app.doc.edit_splats(&[10]).splats.positions[10] = [10.0, 100.0, 0.0];
    let mut harness = harness(app);
    harness.run();
    harness.get_by_label("Find Isolated").click();
    harness.run();
    harness.get_by_label("Looking...");

    let app = harness.state_mut();
    let job = take_job(&mut app.actions).expect("a job asked for");
    assert_eq!(job.name, "Find Isolated Splats");
    let handle = job.handle.clone();
    // The panel asked to hear its end: the frame hook asks for it.
    let asked = app.hook_asked();
    let [(ended, Request::JobEnded(_))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let Ok(mut output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert_eq!(handle.fraction(), 1.0);
    assert_eq!(output.message, "1 isolated splats found");
    assert!(
        output.edit.is_none(),
        "it finds, and leaves the rest to the panel"
    );
    // What it handed back comes with the word that it ended.
    (output.hand_back.take().expect("a result to hand back"))();
    let done = JobOutcome::Done(output.message.clone());
    app.answer_hook(*ended, Answer::Job(done));
    harness.run();

    // Its `answered` asks the GPU how bright every splat is.
    harness.get_by_label("Found 1. Measuring them...");
    let asked = harness.state_mut().hook_asked();
    let [(measure, Request::Values(shader))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert!(shader.source.contains("fn value"));
    let mut values = vec![0.2; SPLATS];
    values[10] = 0.75;
    let measured = Answer::Values(Ok(values));
    harness.state_mut().answer_hook(*measure, measured);
    harness.run();
    harness.get_by_label("Found 1.");
    harness.get_by_label("Their brightness");

    // Its buttons name the splat by a mask.
    harness.get_by_label("Select Them").click();
    harness.run();
    let app = harness.state_mut();
    app.apply_edits();
    assert_eq!(app.doc.selected_count(), 1);
    assert!(app.doc.states()[10].is_selected());
    harness.get_by_label("Delete Them").click();
    harness.run();
    let app = harness.state_mut();
    app.apply_edits();
    assert!(app.doc.states()[10].is_deleted());
    assert_eq!(app.doc.state_counts().deleted, 1);

    // Cancelled: nothing handed back, and the panel hears it.
    harness.get_by_label("Find Isolated").click();
    harness.run();
    let app = harness.state_mut();
    take_job(&mut app.actions).expect("a job asked for");
    let asked = app.hook_asked();
    let [(ended, _)] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    app.answer_hook(*ended, Answer::Job(JobOutcome::Cancelled));
    harness.run();
    harness.get_by_label("Cancelled.");
    assert!(harness.query_by_label("Select Them").is_none());
}

#[test]
fn a_panel_asks_the_gpu_and_hears_its_answers() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Brightness"));
    harness.run();
    harness.get_by_label("Count").click();
    harness.run();
    // Asked for by the frame hook, after the panel's `update` returned.
    let asked = harness.state_mut().hook_asked();
    let [(count, Request::Hits(filter))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert_eq!(filter.params[0][0], 0.5, "the filter's threshold");
    harness.get_by_label("Working on it...");
    // Splats 1, 2 and 33 kept.
    let mask = vec![0b110, 0b10];
    harness.state_mut().answer_hook(*count, Answer::Hits(mask));
    harness.run();
    harness.get_by_label("3 splats brighter than grey");

    harness.get_by_label("Measure").click();
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let [(measure, Request::Values(shader))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert!(shader.source.contains("fn value"));
    // An answer to the earlier request again is no longer waited for.
    harness
        .state_mut()
        .answer_hook(*count, Answer::Hits(vec![1]));
    let values = vec![0.2, f32::NAN, 0.8, 0.5];
    harness
        .state_mut()
        .answer_hook(*measure, Answer::Values(Ok(values)));
    harness.run();
    harness.get_by_label("Brightness 0.20 to 0.80, median 0.50");

    // A shader that doesn't compile: the panel hears why.
    harness.get_by_label("Measure").click();
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let [(measure, _)] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let failed = Answer::Values(Err("line 2: unknown function".into()));
    harness.state_mut().answer_hook(*measure, failed);
    harness.run();
    let status = harness.state().actions.iter().find_map(|a| match a {
        ToolAction::Say(s) => Some(s.as_str()),
        _ => None,
    });
    assert_eq!(status, Some("Brightness: line 2: unknown function"));
}

/// `document()` with two more layers of two splats each, at x 0 and 10:
/// "b" (splats `SPLATS` and `SPLATS + 1`) with a crop that keeps the
/// first, and "c". Each goes right above the active layer, the first, so
/// b is on top.
fn three_layers() -> Document {
    let mut doc = document();
    for (name, crop) in [("b", true), ("c", false)] {
        let mut cloud = SplatCloud::with_capacity(2, 0);
        for x in [0.0, 10.0] {
            cloud.positions.push([x, 0.0, 0.0]);
            cloud.scales.push([-3.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(2.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let mut layer = gw_plugin_api::gw_core::Layer::new(name);
        if crop {
            let (min, max) = (Vec3::splat(-1.0), Vec3::splat(1.0));
            layer.crop = Some(Crop::around(CropShape::Box, min, max));
        }
        doc.add_layer(layer, cloud, SplatState::default(), 1);
    }
    doc
}

#[test]
fn a_panel_moves_merges_crops_and_removes_layers() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut app = App::new(plugin, "Layers (Example)");
    app.doc = three_layers();
    let mut harness = harness(app);
    harness.run();
    assert_eq!(harness.state().doc.layer_order(), [0, 2, 1]);
    // Top first: b, c, then the first layer. Each click's edit is made,
    // and the view, asked for again after it, shows the new order.
    let click = |harness: &mut Harness<'_, App>, label: &str| {
        harness
            .get_all_by_label(label)
            .next()
            .expect("a button")
            .click();
        harness.run();
        harness.state_mut().apply_edits();
        harness.run();
    };
    click(&mut harness, "Down");
    assert_eq!(harness.state().doc.layer_order(), [0, 1, 2]);
    // Only b's crop is on: its splat outside it is deleted.
    let crops: Vec<_> = harness.get_all_by_label("Apply Crop").collect();
    assert_eq!(crops.len(), 1);
    click(&mut harness, "Apply Crop");
    let states = harness.state().doc.states();
    assert!(states[SPLATS + 1].is_deleted());
    assert!(!states[SPLATS].is_deleted());
    // c, now on top, goes into b below it.
    click(&mut harness, "Merge Down");
    let doc = &harness.state().doc;
    assert!(doc.layers()[2].removed);
    assert_eq!(doc.layer_of()[SPLATS + 2], 1);
    click(&mut harness, "Remove");
    assert!(harness.state().doc.layers()[1].removed);
    // One layer left, which can't go up, down or into another.
    for label in ["Up", "Down", "Merge Down"] {
        let buttons: Vec<_> = harness.get_all_by_label(label).collect();
        assert_eq!(buttons.len(), 1, "{label}");
        assert!(buttons[0].accesskit_node().is_disabled(), "{label}");
    }
}

/// The selection by GPU filter among `actions`: its shader's first
/// parameter and its label.
fn filter_selection(actions: &[ToolAction]) -> Option<(f32, &str)> {
    actions.iter().find_map(|a| match a {
        ToolAction::Select(SelectionStep {
            shape: SelectionShape::Shader(filter),
            label,
            ..
        }) => Some((filter.params[0][0], label.as_deref()?)),
        _ => None,
    })
}

/// Runs what a finished job hands back, as the app does once its edit is
/// made, then the plugin's frame hook, which does its GPU work: what that
/// asks of the app.
fn hand_back(output: &mut JobOutput, registry: &mut Registry, doc: &Document) -> Vec<ToolAction> {
    let hand_back = output.hand_back.take().expect("GPU work to do");
    hand_back();
    let mut actions = Vec::new();
    with_context(doc, &mut actions, |mut ctx| {
        frame_hooks_alone(registry, &mut ctx)
    });
    actions
}

#[test]
fn a_job_can_be_cancelled_and_ask_for_gpu_work_after_its_edit() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let mut job = |label: &str, doc: &Document| {
        let mut actions = run_in_app(&mut registry, label, doc).expect("it runs");
        take_job(&mut actions).expect("a job asked for")
    };

    // It never checks: the host stops it (not on wcmp, where nothing can).
    #[cfg(not(wcmp))]
    {
        let started = Instant::now();
        let endless = run_job(job("Endless Job", &doc), Some(Duration::from_millis(200)));
        assert_eq!(endless.err(), Some(JobError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    // Its edit, then its GPU work in the order asked, then its status.
    let Ok(mut output) = run_job(job("GPU Job", &doc), None) else {
        panic!("the job fails");
    };
    assert_eq!(output.message, "GPU work asked for");
    make_output(&mut output, &mut doc);
    assert!(doc.states()[3].is_deleted());
    let actions = hand_back(&mut output, &mut registry, &doc);
    let [
        ToolAction::SetSplatColors {
            colors: Some(colors),
            ..
        },
        ToolAction::Select(_),
    ] = &actions[..]
    else {
        panic!("colors, then a selection, not {} actions", actions.len());
    };
    assert!(colors.source.contains("splat_opacity"));
    assert_eq!(
        filter_selection(&actions),
        Some((0.5, "Select Brighter than Grey"))
    );

    // Only the jobs' own instances stopped.
    let doc = document();
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).unwrap();
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

#[test]
fn a_job_finds_the_brightest_tenth_and_leaves_the_comparison_to_the_gpu() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    // Splats 1, 11, 21, … white: a tenth of the selectable ones (splat 0
    // is hidden).
    let mut doc = document();
    for (i, dc) in doc
        .edit_splats(Touch::All)
        .splats
        .sh_dc
        .iter_mut()
        .enumerate()
    {
        *dc = [if i % 10 == 1 { 1.8 } else { 0.0 }; 3];
    }
    let mut actions = run_in_app(&mut registry, "Select Brightest 10%", &doc).expect("it runs");
    let job = take_job(&mut actions).expect("a job asked for");
    assert_eq!(job.name, "Select Brightest 10%");
    let Ok(mut output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert!(output.edit.is_none(), "no edit");
    let actions = hand_back(&mut output, &mut registry, &doc);
    // Halfway between grey (0.5) and white (1).
    let (threshold, label) = filter_selection(&actions).expect("a selection by filter");
    assert!((threshold - 0.75).abs() < 1e-5, "{threshold}");
    assert_eq!(label, "Select Brightest 10%");
    assert_eq!(output.message, "Brighter than 0.750");
}

#[test]
fn a_menu_items_gpu_work_is_asked_for_and_answered_through_the_frame_hook() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let label = "Count Brighter than Grey";
    let mut actions = run_in_app(&mut registry, label, &doc).expect("it runs");
    let asked: Vec<_> = (actions.iter())
        .filter_map(|a| match a {
            ToolAction::Ask {
                asker: Asker::Hook(0),
                id,
                request: Request::Hits(filter),
            } => Some((*id, filter.params[0][0])),
            _ => None,
        })
        .collect();
    let [(count, 0.5)] = asked[..] else {
        panic!("asked for {asked:?}");
    };
    actions.clear();
    // Splats 1, 2 and 33.
    with_context(&doc, &mut actions, |mut ctx| {
        ctx.set_asker(Some(Asker::Hook(0)));
        let hook = &mut registry.frame_hooks_mut()[0];
        hook.answered(count, Answer::Hits(vec![0b110, 0b10]), &mut ctx);
    });
    // The frame that sends its call, and the next, which does its answer.
    for _ in 0..2 {
        with_context(&doc, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    let status = actions.iter().find_map(|a| match a {
        ToolAction::Say(s) => Some(s.as_str()),
        _ => None,
    });
    assert_eq!(status, Some("3 splats brighter than grey"));
}

#[test]
fn jobs_and_edits_are_only_asked_for_from_menu_items_events_and_jobs() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let widgets = plugin.view("views", &document()).unwrap();
    let label = |id: &str| &widgets.iter().find(|w| w.id == id).unwrap().label;
    assert_eq!(
        label("job"),
        "jobs can only be started from `run-menu-item`, `update`, `answered` and a tool's \
         `input`, `key`, `picked` or `gizmo-moved`"
    );
    assert_eq!(
        label("edit"),
        "edits can only be made during `run-menu-item`, `update`, `answered`, a tool's `input`, \
         `key`, `picked` or `gizmo-moved`, `hits` and `run-job`"
    );
    assert_eq!(
        label("ended"),
        "no job was started in this call (`start-job` first)"
    );
    assert_eq!(
        label("handed"),
        "results can only be handed back during `run-job`"
    );
}

/// Runs the menu item labelled `label` the way the app does, and makes
/// the edits it asks for on `doc`, in order, as the app would. Returns
/// the history they're in, to be undone, and the status it leaves.
fn edit_in_app(
    registry: &mut Registry,
    label: &str,
    doc: &mut Document,
) -> (History, Option<String>) {
    let actions = run_in_app(registry, label, doc).expect("it runs");
    let (mut history, mut status) = (History::default(), None);
    for action in actions {
        match action {
            ToolAction::Edit(named) => {
                let name = named.name.clone();
                history
                    .apply(doc, named)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            ToolAction::Say(s) => status = Some(s),
            _ => {}
        }
    }
    (history, status)
}

fn undo(mut history: History, doc: &mut Document) {
    while history.undo(doc) {}
}

#[test]
fn a_plugin_deletes_recolors_and_adds_splats_with_undo() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();

    // Every third splat is faint, but the hidden splat 0 is left alone.
    let (done, status) = edit_in_app(&mut registry, "Delete Faint Splats", &mut doc);
    let faint = SPLATS / 3 - 1;
    assert_eq!(status.as_deref(), Some("49,999 faint splats deleted"));
    assert_eq!(doc.state_counts().deleted, faint);
    assert!(doc.states()[3].is_deleted() && !doc.states()[0].is_deleted());
    assert_eq!(done.undo_name(), Some("Delete Faint Splats"));
    undo(done, &mut doc);
    assert_eq!(doc.state_counts().deleted, 0);

    // Splat 1 is white, 2 grey; both selected.
    doc.set_sh_rest_count(9);
    doc.edit_splats(&[1]).splats.sh_rest_of(1).fill(0.5);
    doc.set_flags(&[1, 2], SplatState::SELECTED, true);
    let (done, _) = edit_in_app(&mut registry, "Grey Out Selection", &mut doc);
    assert_eq!(doc.splats().sh_dc[1], [0.0; 3]);
    assert_eq!(doc.splats().sh_rest[9..18], [0.0; 9]);
    assert_eq!(doc.splats().sh_dc[4], [0.0; 3], "the rest as they were");
    undo(done, &mut doc);
    assert_eq!(doc.splats().sh_dc[1], [1.8; 3]);
    assert_eq!(doc.splats().sh_rest[9..18], [0.5; 9]);

    let (done, _) = edit_in_app(&mut registry, "Add Axis Splats", &mut doc);
    assert_eq!(doc.splats().len(), SPLATS + 60);
    assert_eq!(doc.layers().len(), 2);
    assert_eq!(doc.layers()[1].name, "Axes");
    assert_eq!(doc.active_layer(), 1);
    // The red row: along x, with red's coefficient up. Found by position,
    // since `AddLayer` puts the layer's splats in Morton order.
    let red = SPLATS
        + doc.splats().positions[SPLATS..]
            .iter()
            .position(|&p| p == [0.1, 0.0, 0.0])
            .expect("a splat at x = 0.1");
    assert!(doc.splats().sh_dc[red][0] > 0.0 && doc.splats().sh_dc[red][1] < 0.0);
    undo(done, &mut doc);
    assert_eq!(doc.splats().len(), SPLATS);
}

#[test]
fn edits_are_made_in_order_and_checked_first() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();

    // The selection is worked out after the delete.
    let (done, _) = edit_in_app(&mut registry, "Delete and Select", &mut doc);
    assert!(doc.states()[3].is_deleted() && doc.states()[4].is_deleted());
    assert_eq!(doc.selected_indices(), [5]);
    undo(done, &mut doc);
    assert_eq!(doc.state_counts().deleted, 0);
    assert_eq!(doc.selected_count(), 0);

    let (done, status) = edit_in_app(&mut registry, "Bad Edit", &mut doc);
    assert_eq!(done.done_names().count(), 0);
    let status = status.unwrap();
    assert!(
        status.contains("2 values in `opacities` for 3 splats"),
        "{status}"
    );
}

#[test]
fn a_plugin_edits_layers_and_the_scene_with_undo() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let (done, status) = edit_in_app(&mut registry, "Edit Layers", &mut doc);
    assert_eq!(status.as_deref(), Some("no layer 99"));
    let names: Vec<&str> = doc.layers().iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Renamed", "Renamed copy"], "copied once renamed");
    for layer in doc.layers() {
        assert_eq!(layer.transform.translation, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(layer.transform.scale, Vec3::splat(2.0));
        assert!(layer.relit);
    }
    assert_eq!(doc.units_per_meter(), Some(1.0));
    assert_eq!(done.done_names().count(), 6, "the SH were none already");
    undo(done, &mut doc);
    let fresh = document();
    assert_eq!(doc.layers(), fresh.layers());
    assert_eq!(doc.units_per_meter(), None);
}

/// Edits asked for in a step are one undo step; a cancelled step's are
/// gone. Steps don't nest, and a closed one can't be cancelled.
#[test]
fn a_plugin_groups_edits_in_steps() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let before = doc.state_counts();
    let (done, status) = edit_in_app(&mut registry, "Edits in Steps", &mut doc);
    assert_eq!(
        status.as_deref(),
        Some("a step is open already: steps don't nest; the step is closed")
    );
    assert_eq!(done.done_names().collect::<Vec<_>>(), ["Hide and Lock"]);
    let states = doc.states();
    assert!(states[1].is_hidden() && states[2].is_locked());
    assert!(!states[3].is_deleted(), "cancelled");
    undo(done, &mut doc);
    assert_eq!(doc.state_counts(), before);
}

/// Scale to Meters moves the scene and sets its units as one undo step.
#[test]
fn a_plugin_scales_the_scene_to_meters_in_one_step() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    doc.set_units_per_meter(Some(2.0));
    let (done, status) = edit_in_app(&mut registry, "Scale to Meters", &mut doc);
    assert_eq!(status, None);
    assert_eq!(done.done_names().collect::<Vec<_>>(), ["Scale to Meters"]);
    assert_eq!(doc.units_per_meter(), Some(1.0));
    assert_eq!(doc.layers()[0].transform.scale, Vec3::splat(0.5));
    undo(done, &mut doc);
    assert_eq!(doc.units_per_meter(), Some(2.0));
    assert_eq!(doc.layers()[0].transform.scale, Vec3::ONE);
}

/// Golden Hour sets four of the lighting's settings by name, as one undo
/// step.
#[test]
fn a_plugin_sets_the_lighting_by_name() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let (done, status) = edit_in_app(&mut registry, "Golden Hour", &mut doc);
    assert_eq!(status, None);
    assert_eq!(done.done_names().collect::<Vec<_>>(), ["Golden Hour"]);
    let lighting = doc.lighting();
    assert!(lighting.sun && lighting.shadows);
    assert_eq!(lighting.sun_elevation, 8.0);
    assert_eq!(lighting.sun_color, [1.0, 0.55, 0.25]);
    undo(done, &mut doc);
    assert_eq!(*doc.lighting(), LightingSettings::default());
}

/// A plugin reads a setting and the measurements, keeps measurements,
/// changes and removes them, each its own undo step; a setting the app
/// hasn't fails.
#[test]
fn a_plugin_keeps_measurements_and_reads_settings() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let (done, status) = edit_in_app(&mut registry, "Light and Measure", &mut doc);
    assert_eq!(
        status.as_deref(),
        Some("exposure 0, 0 kept; no setting lighting.fog")
    );
    assert_eq!(done.done_names().count(), 5);
    let [line] = doc.measurements() else {
        panic!("one measurement, not {:?}", doc.measurements());
    };
    assert_eq!(line.name, "Renamed");
    let ends = vec![Vec3::ZERO, Vec3::X];
    assert_eq!(line.kind, MeasureKind::Distance { points: ends });
    assert_eq!(doc.lighting().exposure, 1.0);
    undo(done, &mut doc);
    assert!(doc.measurements().is_empty());
    assert_eq!(doc.lighting().exposure, 0.0);
}

#[test]
fn a_plugin_merges_splats() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let before = doc.splats().positions[1..3].to_vec();
    let (done, _) = edit_in_app(&mut registry, "Merge Two", &mut doc);
    let mid = (Vec3::from(before[0]) + Vec3::from(before[1])) / 2.0;
    assert_eq!(Vec3::from(doc.splats().positions[1]), mid);
    assert!(doc.states()[2].is_deleted());
    undo(done, &mut doc);
    assert_eq!(&doc.splats().positions[1..3], &before[..]);
    assert!(!doc.states()[2].is_deleted());
}

#[test]
fn a_plugin_paints_bends_and_edits_sets_of_splats() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let before = doc.splats().clone();
    let (done, status) = edit_in_app(&mut registry, "Paint and Bend", &mut doc);
    assert_eq!(status.as_deref(), Some("no paint mode `smudge`"));
    assert_eq!(done.done_names().count(), 5);
    let splats = doc.splats();
    for i in [1, 2] {
        let [r, g, b] = splats.sh_dc[i];
        assert!(
            r > g && g == b,
            "splat {i} painted red: {:?}",
            splats.sh_dc[i]
        );
    }
    assert_eq!(splats.sh_dc[3], before.sh_dc[3]);
    // The hidden splat 0 wasn't selected, so stayed; the others were lifted.
    assert_eq!(splats.positions[0], before.positions[0]);
    for i in 1..SPLATS {
        let lifted = Vec3::from(before.positions[i]) + Vec3::Y;
        let at = Vec3::from(splats.positions[i]);
        // As near as f32 holds coordinates that big.
        let near = 1e-6 * lifted.length() + 1e-4;
        assert!(
            at.abs_diff_eq(lifted, near),
            "splat {i} at {at}, not {lifted}"
        );
    }
    let states = doc.states();
    assert!(states[1].is_locked() && !states[1].is_selected());
    assert!(states[2].is_selected() && !states[2].is_locked());
    assert!(!states[0].is_locked(), "hidden, so not unselected");
    undo(done, &mut doc);
    assert_eq!(doc.splats(), &before);
    assert_eq!(doc.states(), document().states());
}

/// [`document`] with 9 higher SH coefficients per splat, each a different
/// number (so a mix-up of their order shows), and splats 4, 5 and 9
/// selected.
fn document_with_sh() -> Document {
    let mut doc = document();
    doc.set_sh_rest_count(9);
    for (k, v) in doc
        .edit_splats(Touch::All)
        .splats
        .sh_rest
        .iter_mut()
        .enumerate()
    {
        *v = k as f32;
    }
    doc.set_flags(&[4, 5, 9], SplatState::SELECTED, true);
    doc
}

/// `sh_rest` of [`document_with_sh`] with the selected splats' halved.
fn softened(sh_rest: &[f32]) -> Vec<f32> {
    let mut out = sh_rest.to_vec();
    for i in [4, 5, 9] {
        out[i * 9..(i + 1) * 9].iter_mut().for_each(|v| *v *= 0.5);
    }
    out
}

#[test]
fn a_plugin_reads_the_higher_sh_and_sets_them_back() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document_with_sh();
    let before = doc.splats().sh_rest.clone();

    let (done, status) = edit_in_app(&mut registry, "Soften Here", &mut doc);
    assert_eq!(status.as_deref(), Some("3 splats softened"));
    // Read and set in the same order: each value back in its place, halved.
    assert_eq!(doc.splats().sh_rest, softened(&before));
    undo(done, &mut doc);
    assert_eq!(doc.splats().sh_rest, before);
}

#[test]
fn a_job_reads_the_higher_sh_only_if_it_asks_for_them() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document_with_sh();
    let before = doc.splats().sh_rest.clone();
    let mut job = |label: &str, doc: &Document| {
        let mut actions = run_in_app(&mut registry, label, doc).expect("it runs");
        take_job(&mut actions).expect("a job asked for")
    };

    // `start-job`, asking for them.
    let mut output = run_job(job("Soften View-Dependent Color", &doc), None)
        .unwrap_or_else(|e| panic!("the job fails: {e:?}"));
    assert_eq!(output.message, "3 splats softened");
    let mut history = make_output(&mut output, &mut doc);
    assert_eq!(doc.splats().sh_rest, softened(&before));
    history.undo(&mut doc);
    assert_eq!(doc.splats().sh_rest, before);

    // Without asking: the copy has their count but no values.
    let without = run_job(job("Soften Without SH", &doc), None).err();
    assert!(
        matches!(&without, Some(JobError::Failed(m)) if m.contains("weren't copied")),
        "{without:?}"
    );
}

/// A plugin's tool, active in a viewport of its own under its options, as
/// the app would show it: the state of an egui_kittest harness.
struct ToolApp {
    registry: Registry,
    doc: Document,
    /// What the tool asked for, every frame's.
    actions: Vec<ToolAction>,
    /// What it drew in the scene last frame.
    scene: SceneGeometry,
    tool: &'static str,
    /// How the viewport sees the scene: identity matrices unless a test
    /// says otherwise.
    view: ViewInfo,
    /// The viewport, in points.
    viewport: egui::Rect,
    /// The keys pressed that the tool left for the app, every frame's.
    unclaimed: Vec<egui::Key>,
    /// A text field above the options, to take the keyboard.
    text: String,
    /// Deactivates the tool at the end of the next frame Enter is pressed
    /// in, after its call is sent, before its answer is taken.
    deactivate_after_enter: bool,
}

impl ToolApp {
    fn new(registry: Registry, tool: &'static str) -> Self {
        Self {
            registry,
            doc: document(),
            actions: Vec::new(),
            scene: SceneGeometry::default(),
            tool,
            view: ViewInfo {
                view: Mat4::IDENTITY,
                proj: Mat4::IDENTITY,
            },
            viewport: egui::Rect::NOTHING,
            unclaimed: Vec::new(),
            text: String::new(),
            deactivate_after_enter: false,
        }
    }

    fn tool(&mut self) -> &mut Box<dyn Tool> {
        let name = self.tool;
        self.registry
            .tools_mut()
            .iter_mut()
            .find(|t| t.name() == name)
            .expect("the tool is registered")
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let name = self.tool;
        let tool = self
            .registry
            .tools_mut()
            .iter_mut()
            .find(|t| t.name() == name)
            .expect("the tool is registered");
        // As the app does before its shortcuts: the tool takes its keys
        // first, unless a widget has the keyboard. What's left is the app's.
        let ctx = ui.ctx().clone();
        // Before the tool claims it.
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if !ctx.egui_wants_keyboard_input() {
            tool.claim_keys(&ctx);
        }
        ctx.input(|i| {
            let pressed = i.events.iter().filter_map(|e| match e {
                egui::Event::Key {
                    key, pressed: true, ..
                } => Some(*key),
                _ => None,
            });
            self.unclaimed.extend(pressed);
        });
        ui.text_edit_singleline(&mut self.text);
        with_context(&self.doc, &mut self.actions, |mut editor| {
            ui.horizontal_wrapped(|ui| tool.options_ui(ui, &mut editor));
        });
        let sense = egui::Sense::click_and_drag();
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), sense);
        self.viewport = rect;
        let painter = ui.painter_at(rect);
        let scene = ScenePainter::new(1.0);
        let view = self.view;
        with_context(&self.doc, &mut self.actions, |mut editor| {
            editor.set_asker(Some(Asker::Tool(0)));
            let mut ctx = ToolContext::new(ui, &response, &painter, &scene, view, editor);
            tool.update(&mut ctx);
        });
        // As the app does at the end of the frame.
        let registry = &mut self.registry;
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            frame_hooks(registry, ui.ctx(), &mut ctx)
        });
        self.scene = scene.take();
        if self.deactivate_after_enter && enter {
            self.deactivate_after_enter = false;
            self.tool().deactivate();
        }
    }

    /// A position in the viewport, from viewport pixels (a point each, in
    /// these tests).
    fn at(&self, x: f32, y: f32) -> egui::Pos2 {
        self.viewport.min + egui::vec2(x, y)
    }

    /// The selection step asked for since the last call, if any.
    fn step(&mut self) -> Option<SelectionStep> {
        let k = self
            .actions
            .iter()
            .position(|a| matches!(a, ToolAction::Select(_)))?;
        match self.actions.remove(k) {
            ToolAction::Select(step) => Some(step),
            _ => unreachable!(),
        }
    }

    /// The filters whose hits the plugin's frame hook asked for since the
    /// last call, and their ids, to answer as the GPU would
    /// ([`Self::answer_hook`]).
    fn hook_hits(&mut self) -> Vec<(RequestId, f32)> {
        let mut asked = Vec::new();
        self.actions.retain(|a| match a {
            ToolAction::Ask {
                asker: Asker::Hook(0),
                id,
                request: Request::Hits(filter),
            } => {
                asked.push((*id, filter.params[0][0]));
                false
            }
            _ => true,
        });
        asked
    }

    /// Hands the plugin's frame hook the answer to its request `id`, as
    /// the app does.
    fn answer_hook(&mut self, id: RequestId, answer: Answer) {
        let hook = &mut self.registry.frame_hooks_mut()[0];
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            ctx.set_asker(Some(Asker::Hook(0)));
            hook.answered(id, answer, &mut ctx);
        });
    }

    /// The surface points asked for since the last call, and their ids,
    /// to answer as the GPU would ([`Self::answer_pick`]).
    fn picks(&mut self) -> Vec<([f32; 2], RequestId)> {
        let mut picks = Vec::new();
        self.actions.retain(|a| match a {
            ToolAction::Ask {
                id,
                request: Request::Pick { at },
                ..
            } => {
                picks.push((*at, *id));
                false
            }
            _ => true,
        });
        picks
    }

    /// Hands the tool the point the GPU found for its pick `id`, as the
    /// app does.
    fn answer_pick(&mut self, id: RequestId, point: Option<Vec3>) {
        // The registry and the document borrowed apart.
        let name = self.tool;
        let mut tools = self.registry.tools_mut().iter_mut();
        let tool = tools.find(|t| t.name() == name).expect("the tool");
        with_context(&self.doc, &mut self.actions, |mut ctx| {
            tool.answered(id, Answer::Pick(point), &mut ctx);
        });
    }

    /// The last status message asked for since the last call; drops the
    /// rest of what was asked for.
    fn status(&mut self) -> Option<String> {
        self.actions
            .drain(..)
            .filter_map(|a| match a {
                ToolAction::Say(s) => Some(s),
                _ => None,
            })
            .next_back()
    }

    /// What the tool makes of a stroke that hit `splats`, as the app hands
    /// them over (bit `i % 32` of word `i / 32` for splat `i`): the edit
    /// its plugin's frame hook makes then, as the app's would later in the
    /// frame. What else the plugin asks for stays in `actions`.
    fn hits(&mut self, splats: &[usize]) -> Option<Named> {
        let mut bits = vec![0u32; SPLATS.div_ceil(32)];
        for &i in splats {
            bits[i / 32] |= 1 << (i % 32);
        }
        // The registry and the document borrowed apart (`self.tool()`
        // would borrow all of `self`).
        let name = self.tool;
        let tools = self.registry.tools_mut().iter_mut();
        let tool = tools.into_iter().find(|t| t.name() == name)?;
        let edit = tool.receive_hits(&bits, &FaceHits::default(), &self.doc);
        assert!(edit.is_none(), "made by the frame hook");
        // The frame that sends the call, and the next, which does its
        // answer.
        let registry = &mut self.registry;
        for _ in 0..2 {
            with_context(&self.doc, &mut self.actions, |mut ctx| {
                frame_hooks_alone(registry, &mut ctx)
            });
        }
        let k = self
            .actions
            .iter()
            .position(|a| matches!(a, ToolAction::Edit(_)))?;
        match self.actions.remove(k) {
            ToolAction::Edit(named) => Some(named),
            _ => unreachable!(),
        }
    }
}

fn tool_harness(app: ToolApp) -> Harness<'static, ToolApp> {
    Harness::new_ui_state(|ui, app: &mut ToolApp| app.draw(ui), app)
}

/// Steps a frame, then the next, which does the answers to what the first
/// asked of the plugin (they're there once a frame ends: see
/// [`ToolApp::draw`]). For tests that step frames one by one, as `run`
/// never settles while a pick is out.
fn step_answered<S>(harness: &mut Harness<'_, S>) {
    harness.step();
    harness.step();
}

/// Presses and lets go of `key` with `modifiers`, in one frame, after
/// forgetting the keys left for the app so far.
fn press_key(harness: &mut Harness<'_, ToolApp>, modifiers: egui::Modifiers, key: egui::Key) {
    harness.state_mut().unclaimed.clear();
    for pressed in [true, false] {
        harness.event(egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        });
    }
    harness.run();
}

/// The circles drawn last frame in the example's yellow: centers and
/// radii.
fn yellow_circles<S>(harness: &Harness<'_, S>) -> Vec<(egui::Pos2, f32)> {
    let yellow = egui::Color32::from_rgb(255, 204, 26);
    let shapes = &harness.output().shapes;
    shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Circle(c) if c.stroke.color == yellow => Some((c.center, c.radius)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_tool_brushes_strokes_and_erases_the_splats_they_hit() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Erase Brush"));
    harness.run();
    let tool = harness.state_mut().tool();
    assert_eq!(tool.icon(), icons::ERASER);
    assert_eq!(tool.shortcut(), Some(egui::Key::X));
    // From `roles`: its group, paint, would make it Color.
    assert_eq!(tool.role(), Role::CleanUp);
    assert_eq!(tool.shared_options(), SharedOptions::NONE);

    let (a, b) = (
        harness.state().at(100.0, 100.0),
        harness.state().at(150.0, 100.0),
    );
    harness.hover_at(a);
    harness.run();
    // A circle of the brush's size (20 points) follows the pointer.
    assert_eq!(yellow_circles(&harness), [(a, 20.0)]);
    assert!(harness.state_mut().step().is_none());

    // A capsule per move, its hits handed to the tool.
    let capsule = |step: SelectionStep| match step.shape {
        SelectionShape::Capsule { a, b, radius } => {
            assert!(matches!(step.purpose, StrokeUse::Tool { .. }));
            (a, b, radius, step.begin, step.finish)
        }
        shape => panic!("not a capsule: {shape:?}"),
    };
    harness.drag_at(a);
    harness.run();
    let step = harness.state_mut().step().expect("a stroke begins");
    // Its hits are shown red until it's let go (the app keeps the first
    // step's paint for the stroke).
    let StrokeUse::Tool {
        preview: Some(preview),
        ..
    } = step.purpose
    else {
        panic!("a preview, not {:?}", step.purpose);
    };
    assert!(preview.paint.recolor && !preview.paint.set_opacity);
    assert_eq!(preview.paint.color, Vec3::new(1.0, 0.15, 0.1));
    assert_eq!(capsule(step), ([100.0; 2], [100.0; 2], 20.0, true, false));
    harness.hover_at(b);
    harness.run();
    let step = harness.state_mut().step().expect("it goes on");
    assert_eq!(
        capsule(step),
        ([100.0; 2], [150.0, 100.0], 20.0, false, false)
    );
    assert_eq!(yellow_circles(&harness), [(b, 20.0)]);
    harness.drop_at(b);
    harness.run();
    let step = harness.state_mut().step().expect("it ends");
    assert_eq!(
        capsule(step),
        ([150.0, 100.0], [150.0, 100.0], 20.0, false, true)
    );
    assert!(yellow_circles(&harness).is_empty(), "gone with the pointer");

    // The GPU found splats 5 and 6.
    let app = harness.state_mut();
    let named = app.hits(&[5, 6]).expect("an edit");
    // One edit keeps its label; several would be named after the tool.
    assert_eq!(named.name, "Erase");
    let mut history = make(named, &mut app.doc);
    assert!(app.doc.states()[5].is_deleted() && app.doc.states()[6].is_deleted());
    assert_eq!(app.doc.state_counts().deleted, 2);
    history.undo(&mut app.doc);
    harness.run();
    let status = harness.state_mut().status();
    assert_eq!(status.as_deref(), Some("2 splats erased"));

    // Its options.
    harness.get_by_label("Hide instead").click();
    harness.run();
    let app = harness.state_mut();
    make(app.hits(&[7]).expect("an edit"), &mut app.doc);
    assert_eq!(app.doc.states()[7], SplatState::new(SplatState::HIDDEN));
}

#[test]
fn a_tool_selects_with_a_box_in_the_mode_the_keys_pick() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Band Select"));
    harness.run();
    assert!(harness.state_mut().tool().shared_options().selection_mode);
    let width = harness.state().viewport.width();

    let (a, b) = (
        harness.state().at(10.0, 50.0),
        harness.state().at(30.0, 80.0),
    );
    harness.hover_at(a);
    harness.run();
    harness.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    harness.drag_at(a);
    harness.run();
    assert!(harness.state_mut().step().is_none(), "no band yet");
    harness.hover_at(b);
    harness.run();
    let step = harness.state_mut().step().expect("a box");
    let band = SelectionShape::Rect {
        min: [0.0, 50.0],
        max: [width, 80.0],
    };
    assert_eq!(step.shape, band);
    assert_eq!(step.mode, SelectionMode::Add, "Shift adds");
    assert!(step.begin && !step.finish && step.purpose == StrokeUse::Select);
    harness.drop_at(b);
    harness.run();
    let step = harness.state_mut().step().expect("the last box");
    assert_eq!(step.shape, band);
    assert!(step.begin && step.finish);
}

#[test]
fn a_tool_hears_the_keys_it_asks_for_and_no_others() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Erase Brush"));
    harness.run();
    let a = harness.state().at(100.0, 100.0);
    harness.hover_at(a);
    harness.run();
    assert_eq!(yellow_circles(&harness), [(a, 20.0)]);
    let size = |harness: &mut Harness<'_, ToolApp>| harness.state_mut().tool().save_settings();

    // ] grows the brush, its circle at once and its options with it; the
    // app doesn't see the key.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::CloseBracket);
    assert_eq!(yellow_circles(&harness), [(a, 25.0)]);
    assert!(harness.state().unclaimed.is_empty());
    assert_eq!(size(&mut harness).as_deref(), Some("1 25 0"));
    harness.run();
    let value = harness.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Size");
    assert_eq!(value.accesskit_node().numeric_value(), Some(25.0));
    press_key(&mut harness, egui::Modifiers::SHIFT, egui::Key::OpenBracket);
    assert_eq!(
        size(&mut harness).as_deref(),
        Some("1 20 0"),
        "with Shift too"
    );

    // Keys it didn't ask for, and its own with Ctrl, are the app's.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Delete);
    assert_eq!(harness.state().unclaimed, [egui::Key::Delete]);
    press_key(
        &mut harness,
        egui::Modifiers::COMMAND,
        egui::Key::CloseBracket,
    );
    assert_eq!(harness.state().unclaimed, [egui::Key::CloseBracket]);
    assert_eq!(size(&mut harness).as_deref(), Some("1 20 0"));

    // Nor does it hear them while a text field has the keyboard.
    harness
        .get_by_role(egui::accesskit::Role::TextInput)
        .focus();
    harness.run();
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::CloseBracket);
    assert_eq!(size(&mut harness).as_deref(), Some("1 20 0"));
}

#[test]
fn a_tool_takes_the_apps_keys_it_asks_for_and_edits_with_them() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Mark Test"));
    harness.run();
    harness.state_mut().actions.clear();

    // Delete is the app's (it deletes the selection), but the tool asked
    // for it: it gets the press and the release, and its edit is made.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Delete);
    assert!(harness.state().unclaimed.is_empty());
    let app = harness.state_mut();
    let edits: Vec<_> = app
        .actions
        .drain(..)
        .filter_map(|a| match a {
            ToolAction::Edit(named) => Some(named),
            ToolAction::Say(s) => {
                assert!(s == "delete down" || s == "delete up", "{s}");
                None
            }
            _ => None,
        })
        .collect();
    assert_eq!(edits.len(), 1);
    for named in edits {
        make(named, &mut app.doc);
    }
    assert!(app.doc.states()[2].is_deleted());

    // Its letter, with Alt (Alt+H unhides in the app) as without.
    press_key(&mut harness, egui::Modifiers::ALT, egui::Key::H);
    assert!(harness.state().unclaimed.is_empty());
    assert_eq!(harness.state_mut().status().as_deref(), Some("h up"));

    // Escape (the app's, to leave the tool) and D (the app's, held) can't
    // be asked for, nor the F keys.
    for key in [egui::Key::Escape, egui::Key::D, egui::Key::F5] {
        press_key(&mut harness, egui::Modifiers::NONE, key);
        assert_eq!(harness.state().unclaimed, [key]);
        assert_eq!(harness.state_mut().status(), None);
    }
}

/// A tool of the app's that has Q, as Box Select does.
struct BoxSelect;

impl Tool for BoxSelect {
    fn name(&self) -> &str {
        "Box Select"
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::Q)
    }

    fn update(&mut self, _ctx: &mut ToolContext<'_>) {}
}

#[test]
fn a_tools_bad_answers_are_turned_away_with_what_they_asked_for() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register_tool(BoxSelect);
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Mark Test"));
    harness.run();
    let tool = harness.state_mut().tool();
    assert_eq!(tool.shortcut(), None, "Box Select has Q");
    assert_eq!(tool.icon(), icons::PUZZLE_PIECE);

    let (a, b) = (
        harness.state().at(100.0, 100.0),
        harness.state().at(150.0, 100.0),
    );
    harness.hover_at(a);
    harness.run();
    let status = harness.state_mut().status().unwrap();
    assert!(status.contains("Hover"), "{status}");
    // It asked for a paint that isn't a number, which was refused.
    assert!(
        status.contains("a paint with a number that isn't one"),
        "{status}"
    );
    // So were gizmos that can't be shown, each with its reason.
    for why in [
        "a gizmo with a number that isn't one",
        "a gizmo with a zero rotation",
        "a gizmo scaled to zero",
        "a gizmo with no modes",
    ] {
        assert!(status.contains(why), "{why} in {status}");
    }
    assert_eq!(gizmo_bounds(&harness), None);
    harness.drag_at(a);
    harness.run();
    let status = harness.state_mut().status().unwrap();
    assert!(status.contains("Press"), "{status}");
    let scene = &harness.state().scene;
    assert_eq!((scene.lines.len(), scene.markers.len()), (1, 1));
    assert_eq!(yellow_circles(&harness), [(a, 5.0)]);

    // A mark that isn't a number: nothing it asked for is done, not even
    // the edit it asked for first.
    harness.hover_at(b);
    harness.run();
    let app = harness.state_mut();
    let edits = app.actions.iter();
    assert!(!edits.clone().any(|a| matches!(a, ToolAction::Edit(_))));
    let status = app.status().unwrap();
    assert!(status.contains("isn't a number"), "{status}");
    assert!(harness.state().scene.is_empty() && yellow_circles(&harness).is_empty());

    // Let go, but still over the viewport.
    harness.event(egui::Event::PointerButton {
        pos: b,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run();
    let status = harness.state_mut().status();
    assert_eq!(status.as_deref(), Some("Mark Test: released"));
}

#[test]
fn a_tools_hits_can_ask_for_gpu_work_done_after_their_edit() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Mark Test"));
    harness.run();
    let app = harness.state_mut();
    app.actions.clear();
    assert!(app.hits(&[5, 6]).is_none(), "no edit");
    let actions = &harness.state().actions;
    assert!(matches!(
        &actions[..],
        [
            ToolAction::Say(_),
            ToolAction::SetSplatColors { colors: None, .. },
            ToolAction::Select(_)
        ]
    ));
    assert_eq!(
        filter_selection(actions),
        Some((0.5, "Select Brighter than Grey"))
    );
    let status = harness.state_mut().status().unwrap();
    // It asked for a pick too, which `hits` can't.
    assert_eq!(
        status,
        "2 hits (picks, previews and gizmos can only be asked for during a tool's `input`, \
         `key`, `picked` or `gizmo-moved`)"
    );
}

#[test]
fn a_tool_picks_the_surface_under_the_pointer_and_measures_between_clicks() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Tape Measure"));
    harness.run();
    assert_eq!(harness.state_mut().tool().icon(), icons::RULER);
    let (a, b) = (
        harness.state().at(100.0, 100.0),
        harness.state().at(150.0, 120.0),
    );
    // `step`, not `run`: a frame with a pick out asks for the next, to
    // read the answer, so `run` would never see the frames settle.
    harness.hover_at(a);
    step_answered(&mut harness);
    let picks = harness.state_mut().picks();
    let [([100.0, 100.0], hover)] = &picks[..] else {
        panic!("a pick at the pointer, not {picks:?}");
    };

    // A move while it's out: asked for, but it waits for the answer.
    harness.hover_at(b);
    step_answered(&mut harness);
    assert!(harness.state_mut().picks().is_empty());
    // The GPU answers: the tool shows the surface, and the waiting pick
    // starts.
    harness
        .state_mut()
        .answer_pick(*hover, Some(Vec3::new(1.0, 0.0, 0.0)));
    step_answered(&mut harness);
    assert_eq!(harness.state().scene.markers.len(), 1);
    let picks = harness.state_mut().picks();
    let [([150.0, 120.0], hover)] = &picks[..] else {
        panic!("the waiting pick, not {picks:?}");
    };
    harness.state_mut().answer_pick(*hover, None);
    step_answered(&mut harness);
    assert!(harness.state().scene.is_empty(), "nothing solid there");

    // A click at each end: the press picks, and the answers become the
    // tape's ends.
    let click = |harness: &mut Harness<'_, ToolApp>, pos, point: Option<Vec3>| {
        harness.drag_at(pos);
        step_answered(harness);
        harness.drop_at(pos);
        step_answered(harness);
        let picks = harness.state_mut().picks();
        let [(_, click)] = &picks[..] else {
            panic!("a pick for the press, not {picks:?}");
        };
        harness.state_mut().answer_pick(*click, point);
        step_answered(harness);
        harness.state_mut().status()
    };
    let status = click(&mut harness, a, None);
    assert_eq!(status.as_deref(), Some("Nothing solid there"));
    assert_eq!(click(&mut harness, a, Some(Vec3::X)), None);
    assert_eq!(harness.state().scene.markers.len(), 1);
    let status = click(&mut harness, b, Some(Vec3::new(4.0, 0.0, 0.0)));
    assert_eq!(status.as_deref(), Some("Distance: 3.000"));
    let scene = &harness.state().scene;
    assert_eq!((scene.lines.len(), scene.markers.len()), (1, 2));

    // Enter keeps the tape in the scene: one undoable edit.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Enter);
    let state = harness.state_mut();
    let kept = state.actions.drain(..).find_map(|a| match a {
        ToolAction::Edit(named) => Some(named),
        _ => None,
    });
    let applied = History::default().apply(&mut state.doc, kept.expect("an edit"));
    assert_eq!(applied, Ok(true));
    let [kept] = state.doc.measurements() else {
        panic!("one measurement, not {:?}", state.doc.measurements());
    };
    assert_eq!(kept.name, "Tape 3.000");
    let ends = vec![Vec3::X, Vec3::new(4.0, 0.0, 0.0)];
    assert_eq!(kept.kind, MeasureKind::Distance { points: ends });

    // Another tool picked: a pick still out is dropped with it.
    harness.hover_at(a);
    step_answered(&mut harness);
    assert_eq!(harness.state_mut().picks().len(), 1);
    harness.state_mut().tool().deactivate();
    step_answered(&mut harness);
    assert!(harness.state().scene.is_empty());
}

/// Where the gizmo was drawn last frame: the bounds of the triangles drawn
/// over the viewport (marks and widgets are lines, circles and text).
fn gizmo_bounds<S>(harness: &Harness<'_, S>) -> Option<egui::Rect> {
    let mut bounds: Option<egui::Rect> = None;
    for clipped in &harness.output().shapes {
        if let egui::Shape::Mesh(mesh) = &clipped.shape {
            for v in &mesh.vertices {
                let b = bounds.get_or_insert(egui::Rect::from_min_max(v.pos, v.pos));
                b.extend_with(v.pos);
            }
        }
    }
    bounds
}

/// The text drawn over the viewport last frame, a string per mark.
fn texts<S>(harness: &Harness<'_, S>) -> Vec<String> {
    let shapes = &harness.output().shapes;
    shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

/// The middle of the lines drawn in the scene last frame.
fn lines_center(app: &ToolApp) -> Vec3 {
    let lines = &app.scene.lines;
    let sum: Vec3 = lines.iter().map(|l| l.a + l.b).sum();
    sum / (2 * lines.len()) as f32
}

#[test]
fn a_tool_shows_a_gizmo_and_hears_where_its_drags_take_it() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut app = ToolApp::new(registry, "Box Select 3D");
    // Seen from 5 along z, so the gizmo has a perspective to work in.
    app.view = ViewInfo {
        view: look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y),
        proj: perspective(0.8, 1.0, 0.1, 100.0),
    };
    let mut harness = tool_harness(app);
    harness.run();
    assert_eq!(harness.state_mut().tool().icon(), icons::CUBE);
    assert_eq!(gizmo_bounds(&harness), None);

    // A click asks for the surface under it, and the box goes there, with
    // its gizmo.
    let center = harness.state().viewport.center();
    let click = |harness: &mut Harness<'_, ToolApp>, pos| {
        harness.drag_at(pos);
        step_answered(harness);
        harness.drop_at(pos);
        step_answered(harness);
        harness.state_mut().picks()
    };
    let picks = click(&mut harness, center);
    let [(_, place)] = &picks[..] else {
        panic!("a pick for the click, not {picks:?}");
    };
    harness.state_mut().answer_pick(*place, Some(Vec3::ZERO));
    step_answered(&mut harness);
    assert_eq!(harness.state().scene.lines.len(), 12);
    // A tenth of the distance from the camera across.
    let corner = harness.state().scene.lines[0].a;
    assert!(
        corner.abs().abs_diff_eq(Vec3::splat(0.25), 1e-5),
        "{corner}"
    );
    let bounds = gizmo_bounds(&harness).expect("the gizmo is drawn");
    assert!(bounds.contains(center), "{bounds:?} around {center:?}");

    // Its X arrow dragged to the right: the press and the moves are the
    // gizmo's, so the tool asks for no pick; the box follows each move.
    let grab = center + egui::vec2(60.0, 0.0);
    harness.hover_at(grab);
    step_answered(&mut harness);
    harness.state_mut().actions.clear();
    harness.drag_at(grab);
    step_answered(&mut harness);
    harness.hover_at(grab + egui::vec2(40.0, 0.0));
    step_answered(&mut harness);
    let app = harness.state_mut();
    assert!(app.picks().is_empty(), "the press didn't reach `input`");
    assert_eq!(app.status(), None, "not done");
    let moved = lines_center(harness.state());
    assert!(moved.x > 0.1 && moved.y.abs() < 1e-4, "{moved}");
    // Let go: done, and the box stays there, with the gizmo.
    harness.drop_at(grab + egui::vec2(40.0, 0.0));
    step_answered(&mut harness);
    let status = harness.state_mut().status().expect("done");
    let x = moved.x;
    assert_eq!(
        status,
        format!("Box at ({x:.2}, 0.00, 0.00), 0.50 × 0.50 × 0.50")
    );
    let bounds = gizmo_bounds(&harness).unwrap();
    assert!(!bounds.contains(center), "the gizmo moved with it");
    // The next press, off the gizmo, is the tool's again.
    let picks = click(&mut harness, center + egui::vec2(-150.0, 0.0));
    let [(_, place)] = &picks[..] else {
        panic!("a pick for the click, not {picks:?}");
    };
    harness.state_mut().answer_pick(*place, None);
    step_answered(&mut harness);
    let status = harness.state_mut().status();
    assert_eq!(status.as_deref(), Some("Nothing solid there"));

    // Enter selects what's inside, on the GPU: the box's inverse is the
    // filter's parameters (1 / its half size along x first).
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Enter);
    let selection = filter_selection(&harness.state().actions);
    assert_eq!(selection, Some((4.0, "Box Select 3D")));

    // Delete hides the gizmo and takes the box away.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Delete);
    assert_eq!(gizmo_bounds(&harness), None);
    assert!(harness.state().scene.is_empty());

    // Another tool picked: the gizmo goes with the box.
    let picks = click(&mut harness, center);
    harness
        .state_mut()
        .answer_pick(picks[0].1, Some(Vec3::ZERO));
    step_answered(&mut harness);
    assert!(gizmo_bounds(&harness).is_some());
    // C counts what's inside with the same filter, asked for by the frame
    // hook. Once the plugin has heard the answer, the tool's marks are
    // asked for again (`tool-marks`): the count shows by the box without a
    // call of the tool's.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::C);
    let asked = harness.state_mut().hook_hits();
    let [(count, 4.0)] = asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert!(!texts(&harness).contains(&"3 splats".into()));
    // Splats 1, 2 and 33.
    let mask = vec![0b110, 0b10];
    harness.state_mut().answer_hook(count, Answer::Hits(mask));
    step_answered(&mut harness);
    assert!(
        texts(&harness).contains(&"3 splats".into()),
        "{:?}",
        texts(&harness)
    );
    assert_eq!(harness.state().scene.lines.len(), 12, "the box still");
    // Asked again, whose answer the plugin hears even once the tool is left.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::C);
    let asked = harness.state_mut().hook_hits();
    let [(count, 4.0)] = asked[..] else {
        panic!("asked for {asked:?}");
    };
    harness.state_mut().tool().deactivate();
    step_answered(&mut harness);
    assert_eq!(gizmo_bounds(&harness), None);
    // Splats 1, 2 and 33.
    let mask = vec![0b110, 0b10];
    harness.state_mut().answer_hook(count, Answer::Hits(mask));
    step_answered(&mut harness);
    let status = harness.state_mut().status();
    assert_eq!(status.as_deref(), Some("3 splats in the box"));
}

#[test]
fn a_tools_arrow_keys_nudge_the_selection_and_its_box() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut app = ToolApp::new(registry, "Box Select 3D");
    app.view = ViewInfo {
        view: look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y),
        proj: perspective(0.8, 1.0, 0.1, 100.0),
    };
    let mut harness = tool_harness(app);
    harness.run();
    // A box at the origin, sized from the camera 5 away: half a size of
    // 0.25, so a nudge is 0.05.
    let center = harness.state().viewport.center();
    harness.drag_at(center);
    step_answered(&mut harness);
    harness.drop_at(center);
    step_answered(&mut harness);
    let picks = harness.state_mut().picks();
    harness
        .state_mut()
        .answer_pick(picks[0].1, Some(Vec3::ZERO));
    step_answered(&mut harness);

    // Nothing selected: the whole layer would move, so nothing does.
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::ArrowRight);
    let status = harness.state_mut().status();
    assert_eq!(status.as_deref(), Some("Select something to nudge first"));

    // Splats 1 and 2 move along the box's x, and the box with them.
    let app = harness.state_mut();
    app.doc.set_flags(&[1, 2], SplatState::SELECTED, true);
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::ArrowRight);
    let app = harness.state_mut();
    make_edits(&mut app.actions, &mut app.doc);
    let moved = app.doc.splats().positions[1];
    assert!(
        (Vec3::from(moved) - Vec3::new(1.05, 0.0, 0.0)).length() < 1e-5,
        "{moved:?}"
    );
    assert_eq!(app.doc.splats().positions[3], [3.0, 0.0, 0.0]);
    step_answered(&mut harness);
    let middle = lines_center(harness.state());
    assert!(
        (middle - Vec3::new(0.05, 0.0, 0.0)).length() < 1e-5,
        "{middle:?}"
    );

    // With Shift, what's near the selection follows, less the farther it
    // is: splat 3, a whole unit from splat 2, is out of reach of a box
    // half as wide.
    press_key(&mut harness, egui::Modifiers::SHIFT, egui::Key::ArrowUp);
    let app = harness.state_mut();
    let soft = app.actions.iter().find_map(|a| match a {
        ToolAction::Edit(named) => Some(named.name.clone()),
        _ => None,
    });
    assert_eq!(soft.as_deref(), Some("Nudge Softly"));
    make_edits(&mut app.actions, &mut app.doc);
    assert!((app.doc.splats().positions[2][1] - 0.05).abs() < 1e-5);
    assert_eq!(app.doc.splats().positions[3], [3.0, 0.0, 0.0]);
}

#[test]
fn a_tool_deactivated_before_its_answer_comes_still_has_its_edits_made() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut app = ToolApp::new(registry, "Box Select 3D");
    app.view = ViewInfo {
        view: look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y),
        proj: perspective(0.8, 1.0, 0.1, 100.0),
    };
    let mut harness = tool_harness(app);
    harness.run();
    // A box placed where a click finds the surface.
    let center = harness.state().viewport.center();
    harness.drag_at(center);
    step_answered(&mut harness);
    harness.drop_at(center);
    step_answered(&mut harness);
    let picks = harness.state_mut().picks();
    harness
        .state_mut()
        .answer_pick(picks[0].1, Some(Vec3::ZERO));
    step_answered(&mut harness);
    assert_eq!(harness.state().scene.lines.len(), 12, "the box");
    harness.state_mut().actions.clear();

    // Enter: the call is sent as the frame ends, and its answer (select
    // what's inside, with the box's marks) is for the tool to take in the
    // next. Deactivated in between, the tool leaves it to the frame hook,
    // which makes its edit (the selection), once; its marks are the active
    // tool's, and dropped.
    harness.state_mut().deactivate_after_enter = true;
    press_key(&mut harness, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(!harness.state().deactivate_after_enter, "deactivated");
    let selection = filter_selection(&harness.state().actions);
    assert_eq!(selection, Some((4.0, "Box Select 3D")));
    assert!(harness.state().scene.is_empty(), "no marks");
    harness.state_mut().actions.clear();
    step_answered(&mut harness);
    assert_eq!(filter_selection(&harness.state().actions), None, "once");
}

#[test]
fn a_gizmo_cant_be_shown_again_or_hidden_while_its_dragged() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut app = ToolApp::new(registry, "Mark Test");
    app.view = ViewInfo {
        view: look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y),
        proj: perspective(0.8, 1.0, 0.1, 100.0),
    };
    let mut harness = tool_harness(app);
    step_answered(&mut harness);
    // Let go, but still over the viewport: `drop_at` also takes the
    // pointer away, which the Mark Test would answer. The statuses asked
    // for, in order.
    let release = |harness: &mut Harness<'_, ToolApp>, pos| {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        step_answered(harness);
        // And one more: a move made while an answer is to come (the end
        // of a drag's) is held back until it's there, then sent.
        harness.step();
        let actions = std::mem::take(&mut harness.state_mut().actions);
        let statuses = actions.into_iter().filter_map(|a| match a {
            ToolAction::Say(s) => Some(s),
            _ => None,
        });
        statuses.collect::<Vec<_>>()
    };
    // A click away from the origin shows a gizmo there (its release
    // fails, which the gizmo stays through).
    let center = harness.state().viewport.center();
    let away = center + egui::vec2(-150.0, -100.0);
    harness.drag_at(away);
    step_answered(&mut harness);
    let statuses = release(&mut harness, away);
    assert_eq!(statuses.last().unwrap(), "Mark Test: released");
    assert!(gizmo_bounds(&harness).is_some_and(|b| b.contains(center)));

    // Dragged: both are refused, with why.
    let grab = center + egui::vec2(60.0, 0.0);
    harness.hover_at(grab);
    step_answered(&mut harness);
    harness.drag_at(grab);
    step_answered(&mut harness);
    harness.hover_at(grab + egui::vec2(30.0, 0.0));
    step_answered(&mut harness);
    let status = harness.state_mut().status().unwrap();
    let why = "not while the gizmo is dragged: it follows the pointer until it's let go";
    assert_eq!(status, format!("dragged; {why}; {why}"));
    assert!(gizmo_bounds(&harness).is_some());
    // Let go, it hides it, and the tool hears the pointer again.
    let statuses = release(&mut harness, grab + egui::vec2(30.0, 0.0));
    assert_eq!(statuses[0], "let go");
    assert!(
        statuses[1].starts_with("PointerKind::Hover"),
        "{statuses:?}"
    );
    assert_eq!(gizmo_bounds(&harness), None);
}

#[test]
fn a_tools_settings_are_kept_between_sessions() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut first = tool_harness(ToolApp::new(registry, "Erase Brush"));
    first.run();
    first.get_by_label("Hide instead").click();
    first.run();
    let mut saved = first.state().registry.save_settings();
    assert_eq!(saved["tool/Erase Brush"], "1 20 1");
    assert!(!saved.contains_key("tool/Mark Test"), "too large to keep");

    // The next session: a new instance of the plugin, with the settings
    // (and a larger brush).
    saved.insert("tool/Erase Brush".into(), "1 50 1".into());
    let mut registry = Registry::default();
    registry.register(load(limits()).unwrap());
    registry.load_settings(&saved);
    let mut next = tool_harness(ToolApp::new(registry, "Erase Brush"));
    next.run();
    let a = next.state().at(100.0, 100.0);
    next.hover_at(a);
    next.run();
    assert_eq!(yellow_circles(&next), [(a, 50.0)]);
    let app = next.state_mut();
    make(app.hits(&[7]).expect("an edit"), &mut app.doc);
    assert_eq!(app.doc.states()[7], SplatState::new(SplatState::HIDDEN));

    // Loaded while its options are shown (and kept from the last frame):
    // they're asked for again, so the checkbox (off now) turns Hide back
    // on rather than off.
    next.run();
    next.state_mut().tool().load_settings("1 20 0");
    next.run();
    next.get_by_label("Hide instead").click();
    next.run();
    let app = next.state_mut();
    make(app.hits(&[8]).expect("an edit"), &mut app.doc);
    assert_eq!(app.doc.states()[8], SplatState::new(SplatState::HIDDEN));

    // Settings it doesn't understand are left alone; ones it crashes on
    // switch it off.
    let mut registry = Registry::default();
    registry.register(load(limits()).unwrap());
    let garbled = [("tool/Erase Brush".to_owned(), "9 x".to_owned())].into();
    registry.load_settings(&garbled);
    // Asked for, then read once answered (no frame hook runs here).
    let brush = |registry: &mut Registry| -> Option<String> {
        let tools = registry.tools_mut();
        let brush = tools.iter().find(|t| t.name() == "Erase Brush").unwrap();
        brush.save_settings();
        send_calls(registry, &egui::Context::default(), None);
        let tools = registry.tools_mut();
        let brush = tools.iter().find(|t| t.name() == "Erase Brush").unwrap();
        brush.save_settings()
    };
    assert_eq!(brush(&mut registry).as_deref(), Some("1 20 0"));
    let crashing = [("tool/Mark Test".to_owned(), String::new())].into();
    registry.load_settings(&crashing);
    send_calls(&mut registry, &egui::Context::default(), None);
    let tools = registry.tools_mut();
    let marks = tools.iter().find(|t| t.name() == "Mark Test").unwrap();
    let hint = marks.hint().unwrap_or_default();
    assert!(hint.starts_with("The plugin stopped"), "{hint}");
    assert_eq!(brush(&mut registry), None);
}

/// An empty folder of its own for a test's cache, `name`d after it.
fn cache_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plugin-cache-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The cache files in `dir`.
fn cached_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn compiled_plugins_are_cached_between_runs() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("kept");
    let host = || PluginHost::new(limits()).unwrap().with_cache(&dir);
    let first = host().load(component).expect("it loads");
    assert!(!first.cached(), "compiled the first time");
    let [file] = &cached_files(&dir)[..] else {
        panic!("one cache file, not {:?}", cached_files(&dir));
    };
    let name = file.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("gw_wasm_example-") && name.ends_with(".cwasm"));
    let written = std::fs::metadata(file).unwrap().modified().unwrap();

    // A new host, as in the app's next run: the code comes from the file,
    // which is left as it was, and runs the same.
    let second = host().load(component).expect("it loads");
    assert!(second.cached(), "taken from the cache the second time");
    // The cached code still says what the plugin imports.
    assert_eq!(second.rights(), first.rights());
    assert_eq!(cached_files(&dir), std::slice::from_ref(file));
    assert_eq!(
        std::fs::metadata(file).unwrap().modified().unwrap(),
        written
    );
    let doc = document();
    let selected = |plugin: &WasmPlugin| match &plugin.run_menu_item("faint", &doc).unwrap()[..] {
        [_, Action::Select((indices, _, _))] => indices.len(),
        actions => panic!("a status and a selection, not {actions:?}"),
    };
    assert_eq!(selected(&second), selected(&first));
    // Without a cache, it's compiled each time.
    let host = PluginHost::new(limits()).unwrap();
    assert!(!host.load(component).unwrap().cached());
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn a_broken_cache_file_is_compiled_again_and_replaced() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("broken");
    let host = PluginHost::new(limits()).unwrap().with_cache(&dir);
    drop(host.load(component).expect("it loads"));
    let [file] = &cached_files(&dir)[..] else {
        panic!("one cache file");
    };
    let good = std::fs::read(file).unwrap();
    // A byte of the code changed, header and length left as they were: only
    // the checksum at the end can tell.
    let mut flipped = good.clone();
    flipped[(good.len() - 32) / 2] ^= 0x40;
    // Shorter than a checksum (empty, and not wasmtime's output at all), the
    // right header with the rest cut off, the checksum changed, then the
    // code changed.
    for broken in [
        Vec::new(),
        b"not compiled code".to_vec(),
        good[..good.len() / 2].to_vec(),
        [&good[..good.len() - 1], &[!good[good.len() - 1]]].concat(),
        flipped,
    ] {
        std::fs::write(file, &broken).unwrap();
        let plugin = host.load(component).expect("it still loads");
        assert!(!plugin.cached(), "compiled again");
        assert!(plugin.run_menu_item("faint", &document()).is_ok());
        assert_eq!(std::fs::read(file).unwrap(), good, "and the file replaced");
        assert!(host.load(component).unwrap().cached());
    }
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn a_changed_plugin_gets_a_new_cache_file_and_the_old_one_goes() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("changed");
    let plugins = dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let path = plugins.join("example.wasm");
    let cache = dir.join("cache");
    let host = PluginHost::new(limits()).unwrap().with_cache(&cache);
    std::fs::copy(component, &path).unwrap();
    host.load(&path).unwrap();
    // Another plugin whose name starts the same is left alone.
    let fixture = minimal();
    let other = plugins.join("example-old.wasm");
    std::fs::copy(&fixture, &other).unwrap();
    host.load(&other).unwrap();
    let before = cached_files(&cache);
    assert_eq!(before.len(), 2);

    // The plugin rebuilt (here: the minimal guest under its name).
    std::fs::copy(&fixture, &path).unwrap();
    let plugin = host.load(&path).unwrap();
    assert!(!plugin.cached(), "the new build is compiled");
    assert_eq!(plugin.panels().count(), 0, "and is the new build");
    let after = cached_files(&cache);
    assert_eq!(after.len(), 2, "{after:?}");
    let new = after
        .iter()
        .find(|f| !before.contains(f))
        .expect("a new file");
    let name = new.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("example-") && !name.starts_with("example-old-"));
    assert!(after.iter().any(|f| {
        f.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("example-old-")
    }));
    assert!(host.load(&path).unwrap().cached());

    // Removed: its code goes, the other's (whose name starts the same) stays.
    host.forget(&path);
    let left = cached_files(&cache);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(
        left[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("example-old-")
    );
}

/// The plugin's mesh format named `name`.
fn mesh_format(registry: &Registry, name: &str) -> Arc<dyn MeshFormat> {
    let found = registry.mesh_formats().iter().find(|f| f.name() == name);
    Arc::clone(found.unwrap_or_else(|| panic!("no mesh format {name}")))
}

/// A folder of its own for a test's files, emptied.
fn files_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mesh-files-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A triangle in an ASCII STL.
const TRIANGLE_STL: &str = "solid tri
facet normal 0 0 1
outer loop
vertex 0 0 0
vertex 1 0 0
vertex 0 1 0
endloop
endfacet
endsolid tri
";

#[test]
fn a_plugins_mesh_format_writes_and_reads_files_on_another_thread() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert!(info.formats.contains(&"STL (ASCII)"));
    let stl = mesh_format(&registry, "STL (ASCII)");
    assert!(stl.can_read() && stl.can_write() && stl.writes_y_up());

    // A triangle shown by two nodes, the second one moved, under the first.
    let material = Material {
        name: "red part".into(),
        ..Material::default()
    };
    let triangle = Arc::new(Mesh::new(
        "tri",
        vec![Primitive::new(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            Arc::new(material),
        )],
    ));
    let mut scene = MeshScene::default();
    for (parent, x) in [(None, 0.0), (Some(0), 5.0)] {
        let mut node = MeshNode::new("n", parent, Mat4::from_translation(Vec3::X * x));
        node.mesh = Some(Arc::clone(&triangle));
        scene.nodes.push(node);
    }
    // On a thread of its own, as the app's saver and loader do.
    let (text, read) = elsewhere(move || {
        let mut data = Vec::new();
        stl.write(&scene, &mut data)?;
        let read = stl.read(&data, &|_| None)?.scene;
        Ok::<_, String>((String::from_utf8(data).unwrap(), read))
    })
    .expect("written and read");
    // A solid per node's primitive, named after its material.
    assert!(
        text.starts_with("solid red_part\nfacet normal 0 0 1\n"),
        "{text}"
    );
    assert_eq!(text.matches("endsolid red_part\n").count(), 2, "{text}");
    assert!(text.contains("vertex 6 0 0"), "the second node's: {text}");
    assert_eq!(read.stats().triangles, 2);
    // An STL has no nodes: one at the top for its one mesh.
    assert_eq!(read.nodes.len(), 1);
    let positions = &read.nodes[0].mesh.as_ref().unwrap().primitives[0].positions;
    assert_eq!(positions[4], [6.0, 0.0, 0.0]);

    let binary = [b"solid".as_slice(), &[0xff; 80]].concat();
    let error = mesh_format(&registry, "STL (ASCII)")
        .read(&binary, &|_| None)
        .unwrap_err();
    assert!(error.contains("binary STL"), "{error}");
}

#[test]
fn a_mesh_list_fetches_the_files_it_names_from_its_folder() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let dir = files_dir("list");
    std::fs::create_dir_all(dir.join("parts")).unwrap();
    std::fs::write(dir.join("parts/tri.stl"), TRIANGLE_STL).unwrap();
    // 2 by 1 pixels: red, blue.
    std::fs::write(dir.join("look.ppm"), "P3 2 1 255\n255 0 0 0 0 255\n").unwrap();
    let list = "gwlist
color 255 128 0
stl parts/tri.stl
stl parts\\tri.stl 2 0 0  # Windows' separator
texture look.ppm
stl ./parts/tri.stl 0 0 3
";
    let path = dir.join("scene.gwlist");
    std::fs::write(&path, list).unwrap();
    // Found by its first bytes, whatever its name.
    let formats = FileFormats::of(&registry);
    let Some(Reader::Mesh(format)) = formats.reader_for("scene.txt", list.as_bytes()) else {
        panic!("not read as a mesh");
    };
    let scene = format
        .read_from(Some(&path), Arc::new(list.as_bytes().to_vec()), &|_| None)
        .expect("read")
        .scene;
    assert_eq!(scene.nodes.len(), 3);
    let meshes: Vec<_> = scene
        .nodes
        .iter()
        .map(|n| n.mesh.clone().unwrap())
        .collect();
    // Keyed by the path as written: `parts\tri.stl` is another mesh.
    assert!(!Arc::ptr_eq(&meshes[0], &meshes[2]));
    assert_eq!(scene.nodes[1].local, Mat4::from_translation(Vec3::X * 2.0));
    let colored = &meshes[0].primitives[0];
    let [r, g, b, a] = colored.material.base_color;
    assert_eq!((r, b, a), (1.0, 0.0, 1.0));
    assert!((g - 0.2158).abs() < 1e-3, "sRGB 128 as linear: {g}");
    assert!(colored.material.base_color_texture.is_none() && colored.uvs[0].is_none());
    let textured = &meshes[2].primitives[0];
    let texture = &textured
        .material
        .base_color_texture
        .as_ref()
        .unwrap()
        .texture;
    assert_eq!((texture.width, texture.height), (2, 1));
    assert_eq!(texture.pixels, [255, 0, 0, 255, 0, 0, 255, 255]);
    assert_eq!(textured.uvs[0].as_ref().unwrap().len(), 3);

    // Listed twice: one mesh, two nodes.
    let twice = "gwlist\nstl parts/tri.stl\nstl parts/tri.stl 1 0 0\n";
    let scene = format
        .read_from(Some(&path), Arc::new(twice.as_bytes().to_vec()), &|_| None)
        .unwrap()
        .scene;
    let [a, b] = [0, 1].map(|n| scene.nodes[n].mesh.clone().unwrap());
    assert!(Arc::ptr_eq(&a, &b));

    // Without the file's folder there's nothing to fetch.
    let error = format.read(list.as_bytes(), &|_| None).unwrap_err();
    assert!(error.contains("isn't in a folder"), "{error}");
    let missing = "gwlist\nstl parts/gone.stl\n";
    let error = format
        .read_from(Some(&path), Arc::new(missing.as_bytes().to_vec()), &|_| {
            None
        })
        .unwrap_err();
    assert_eq!(error, "line 2: parts/gone.stl: not found");
}

#[test]
fn the_resolver_keeps_to_the_files_folder() {
    let limits = Limits {
        host_memory: 1 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let format = mesh_format(&registry, "Misbehaving mesh");
    let root = files_dir("resolver");
    let dir = root.join("model");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(root.join("secret.txt"), "secret").unwrap();
    std::fs::write(dir.join("sub/near.txt"), "near").unwrap();
    std::fs::write(dir.join("big.bin"), vec![0u8; 2 << 20]).unwrap();
    let path = dir.join("model.misbehave-mesh");
    // What the resolver said, as the plugin reports it.
    let say = |what: &str| {
        let data = format!("misbehave-mesh:{what}");
        format
            .read_from(Some(&path), Arc::new(data.as_bytes().to_vec()), &|_| None)
            .unwrap_err()
    };
    assert_eq!(say("resolve sub/near.txt"), "read 4 bytes");
    assert_eq!(say("resolve sub\\near.txt"), "read 4 bytes");
    let secret = root.join("secret.txt").display().to_string();
    let absolute = if cfg!(windows) { "drive" } else { "absolute" };
    for (path, why) in [
        ("../secret.txt", "`..`"),
        ("sub/../../secret.txt", "`..`"),
        ("/etc/passwd", "absolute"),
        ("\\\\server\\share\\a.txt", "absolute"),
        ("C:/Windows/win.ini", "drive"),
        (secret.as_str(), absolute),
        ("sub/near.txt:stream", "stream"),
        ("nul", "device"),
        ("sub/con.txt", "device"),
        ("sub/gone.txt", "not found"),
        ("sub", "not a file"),
        ("big.bin", "larger than the 1 MB"),
    ] {
        let said = say(&format!("resolve {path}"));
        assert!(said.contains(why), "{path}: {said}");
    }
    let many = say("many sub/near.txt");
    assert!(
        many.starts_with(&format!("after {MAX_FILES}: ")) && many.contains("more than"),
        "{many}"
    );

    // A link inside the folder that leads out of it. Making one may need
    // rights the test doesn't have (Windows without developer mode).
    let link = dir.join("link.txt");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(root.join("secret.txt"), &link);
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(root.join("secret.txt"), &link);
    match made {
        Ok(()) => {
            let said = say("resolve link.txt");
            assert!(said.contains("leads out of the file's folder"), "{said}");
        }
        Err(e) => eprintln!("no link made ({e}): not checked"),
    }
    // A directory junction needs no such rights: a folder inside that is
    // another one outside.
    #[cfg(windows)]
    {
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(root.join("outside/far.txt"), "far").unwrap();
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.join("junction"))
            .arg(root.join("outside"))
            .output()
            .is_ok_and(|out| out.status.success());
        if made {
            let said = say("resolve junction/far.txt");
            assert!(said.contains("leads out of the file's folder"), "{said}");
        } else {
            eprintln!("no junction made: not checked");
        }
    }
}

#[test]
fn meshes_that_dont_add_up_are_turned_away_with_a_reason() {
    let limits = Limits {
        host_memory: 64 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let format = mesh_format(&registry, "Misbehaving mesh");
    let read = |how: &str| {
        let data = format!("misbehave-mesh:{how}");
        format.read(data.as_bytes(), &|_| None).unwrap_err()
    };
    assert_eq!(read("indices"), "vertex 3 of a primitive with 3");
    assert!(read("lists").contains("don't agree"));
    assert!(read("nan").contains("isn't a number"));
    assert_eq!(
        read("texture"),
        "texture bad: 3 bytes for 2×2 pixels (16 expected)"
    );
    assert!(read("node").contains("no node 5 before it"));
    let grow = read("grow");
    assert!(grow.contains("64 MB"), "{grow}");

    // Only those files' instances stopped: the plugin carries on.
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some());
}
