//! Runs the example component (`plugins/wasm-example`, built here with its
//! `misbehave` items) in the host. Skipped when the `wasm32-wasip2` target
//! isn't installed (`rustup target add wasm32-wasip2`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gw_plugin_api::glam::{Quat, Vec3};
use gw_plugin_api::gw_core::{Document, SelectionMode, SplatCloud, SplatState};
use gw_plugin_api::{
    CameraFocus, EditorContext, LightingSettings, Registry, SelectionSettings, ToolAction,
    TransformSettings, TransformTarget, ViewSettings,
};
use gw_plugin_wasm::{Action, CallError, Limits, PluginHost, WasmPlugin, selection_change};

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
    doc.state[0].set(SplatState::HIDDEN, true);
    doc
}

#[test]
fn a_plugin_reads_the_document_in_chunks_and_asks_for_a_selection() {
    let Some(plugin) = load(Limits::default()) else {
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
    let change = selection_change(&doc, indices, SelectionMode::Set, label.clone());
    assert_eq!(change.map(|c| c.len()), Some(expected.len()));
}

#[test]
fn a_plugin_can_hand_work_to_the_gpu_and_keep_state() {
    let Some(plugin) = load(Limits::default()) else {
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
fn selections_combine_with_the_current_one_and_ignore_bad_indices() {
    let mut doc = document();
    doc.state[4].set(SplatState::SELECTED, true);
    let change = selection_change(&doc, &[4, 5, u32::MAX], SelectionMode::Subtract, "x".into());
    // Only splat 4 flips back.
    assert_eq!(change.map(|c| c.len()), Some(1));
    assert!(selection_change(&doc, &[0], SelectionMode::Add, "x".into()).is_none());
}

#[test]
fn errors_go_back_as_messages() {
    let Some(plugin) = load(Limits::default()) else {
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
fn a_plugin_that_runs_too_long_is_stopped_and_switched_off() {
    let limits = Limits {
        time: Duration::from_millis(200),
        ..Limits::default()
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

#[test]
fn a_plugin_that_panics_or_grabs_too_much_memory_is_switched_off() {
    let limits = Limits {
        memory: 256 << 20,
        ..Limits::default()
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

/// Runs the menu item labelled `label` the way the app does, for the
/// actions it leaves.
fn run_in_app(registry: &mut Registry, label: &str, doc: &Document) -> Option<Vec<ToolAction>> {
    let (mut selection, mut transform) =
        (SelectionSettings::default(), TransformSettings::default());
    let (mut lighting, mut view) = (LightingSettings::default(), ViewSettings::default());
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
    };
    let mut actions = Vec::new();
    let mut ctx = EditorContext::new(
        doc,
        &mut selection,
        &mut transform,
        &mut lighting,
        &mut view,
        None,
        false,
        None,
        target,
        camera,
        None,
        None,
        &mut actions,
    );
    let item = registry
        .menu_items_mut()
        .iter_mut()
        .find(|m| m.name() == label)?;
    if !item.enabled(&ctx) {
        return None;
    }
    item.run(&mut ctx);
    Some(actions)
}

#[test]
fn the_plugins_menu_items_edit_through_undo_and_are_switched_off_when_it_crashes() {
    let Some(plugin) = load(Limits::default()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert_eq!(info.name, "WebAssembly Example");
    assert!(info.menu_items.contains(&"Select Faint Splats"));

    let mut doc = document();
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).unwrap();
    let mut command = actions
        .into_iter()
        .find_map(|a| match a {
            ToolAction::Execute(command) => Some(command),
            _ => None,
        })
        .expect("an edit");
    command.apply(&mut doc);
    assert_eq!(doc.selected_count(), SPLATS / 3 - 1);
    command.revert(&mut doc);
    assert_eq!(doc.selected_count(), 0);

    let actions = run_in_app(&mut registry, "Panic", &doc).unwrap();
    assert!(matches!(&actions[..], [ToolAction::Status(s)] if s.contains("stopped")));
    assert!(
        run_in_app(&mut registry, "Select Faint Splats", &doc).is_none(),
        "greyed out"
    );
}
