//! The Go example (`plugins/wasm-go`), built by its `build.sh` and kept as
//! `tests/fixtures/go-0.3.0.wasm`, so the host's tests cover a plugin from
//! another language's toolchain without needing Go. Its runtime imports more
//! of WASI than Rust's std does (the filesystem, and secure random numbers as
//! it starts), and its bindings give what the host lends back by hand.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gw_plugin_api::gw_core::{Document, Edit, SelectionMode, SplatCloud, SplatState, Splats};
use gw_plugin_wasm::{
    Action, CallError, Event, Limits, PluginHost, Right, Value, WasmPlugin, WidgetKind,
};

const SPLATS: usize = 3000;

/// Rebuilt only when the example starts using a newer contract: a plugin
/// built for 0.3.0 loads in every later 0.3.
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/go-0.3.0.wasm")
}

/// The splats `edits` select: one selection, by its indices.
fn selected(edits: &[(String, Edit)]) -> Vec<u32> {
    match edits {
        [
            (
                _,
                Edit::Select {
                    splats: Splats::Indices(indices),
                    mode: SelectionMode::Set,
                },
            ),
        ] => indices.to_vec(),
        _ => panic!("one selection, not {} edits", edits.len()),
    }
}

fn load() -> WasmPlugin {
    let host = PluginHost::new(Limits::default()).unwrap();
    host.load(&fixture()).expect("the Go example loads")
}

/// Every third splat faint (below 10% opaque), the first of them hidden.
fn document() -> Document {
    let mut cloud = SplatCloud::with_capacity(SPLATS, 0);
    for i in 0..SPLATS {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push([-3.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(if i % 3 == 0 { -5.0 } else { 2.0 });
        cloud.sh_dc.push([0.0; 3]);
    }
    let mut doc = Document::new(cloud, "test");
    doc.set_flags(&[0], SplatState::HIDDEN, true);
    doc
}

/// The faint splats that can be selected: all but the hidden first.
fn faint() -> Vec<u32> {
    (3..SPLATS as u32).step_by(3).collect()
}

#[test]
fn a_go_plugin_loads_with_its_manifest_and_only_reads() {
    let host = PluginHost::new(Limits::default()).unwrap();
    let prepared = host.prepare(&fixture()).unwrap();
    let manifest = prepared
        .manifest()
        .expect("a manifest, added after the build");
    assert_eq!(manifest.id, "gausswerk.go-example");
    assert_eq!(manifest.name.as_deref(), Some("Go Example"));
    // Starting runs Go's runtime, which asks for secure random numbers.
    let plugin = prepared.start().expect("it starts");
    assert_eq!(plugin.rights(), &BTreeSet::from([Right::Scene]));
}

#[test]
fn a_go_plugins_menu_item_selects_the_faint_splats() {
    let plugin = load();
    let ran = plugin.run_menu_item("faint", &document()).unwrap();
    let [Action::Status(status)] = &ran.actions[..] else {
        panic!("a status, not {:?}", ran.actions);
    };
    assert_eq!(status, &format!("{} faint splats", faint().len()));
    assert_eq!(selected(&ran.edits), faint());
    // An error comes back as one, and the plugin carries on.
    let Err(CallError::Plugin(why)) = plugin.run_menu_item("nope", &document()) else {
        panic!("an error from the plugin");
    };
    assert_eq!(why, "no menu item nope");
    assert!(plugin.run_menu_item("faint", &document()).is_ok());
}

#[test]
fn a_go_plugins_panel_counts_and_greys_its_count_out_after_an_edit() {
    let plugin = load();
    assert_eq!(
        plugin.panels().collect::<Vec<_>>(),
        [("faint", "Faint Splats (Go)")]
    );
    let mut doc = document();
    let count = |doc: &Document| {
        let widgets = plugin.view("faint", doc).unwrap();
        // The panel's one text, which has no id.
        let count = widgets
            .into_iter()
            .find(|w| matches!(w.kind, WidgetKind::Text))
            .unwrap();
        (count.label, count.enabled)
    };
    assert_eq!(count(&doc), ("Not counted yet".into(), false));
    let click = |id: &str| Event {
        id: id.into(),
        value: Value::Clicked,
        done: true,
    };
    plugin.update("faint", &click("recount"), &doc).unwrap();
    let counted = format!("{} splats", faint().len());
    assert_eq!(count(&doc), (counted.clone(), true));
    doc.set_flags(&[3], SplatState::HIDDEN, true);
    assert_eq!(count(&doc), (counted, false));

    // The slider counts once it's let go.
    let slide = |done| Event {
        id: "threshold".into(),
        value: Value::Number(0.99),
        done,
    };
    plugin.update("faint", &slide(false), &doc).unwrap();
    assert!(!count(&doc).1);
    plugin.update("faint", &slide(true), &doc).unwrap();
    assert_eq!(count(&doc), (format!("{} splats", SPLATS - 2), true));

    let ran = plugin.update("faint", &click("select"), &doc).unwrap();
    assert!(matches!(&ran.actions[..], [Action::Status(_)]));
    assert_eq!(selected(&ran.edits).len(), SPLATS - 2);
    let Err(CallError::Plugin(why)) = plugin.update("faint", &click("nope"), &doc) else {
        panic!("an error from the plugin");
    };
    assert_eq!(why, "no widget nope");
}
