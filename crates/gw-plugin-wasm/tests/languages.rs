//! The examples in other languages than Rust, Go (`plugins/wasm-go`) and
//! TypeScript (`plugins/wasm-js`), each built by its own script and kept in
//! `tests/fixtures/`, so the host's tests cover plugins from other languages'
//! toolchains without needing them. Both are the same plugin, and pass the same
//! tests. Their runtimes import more of WASI than Rust's std does (the
//! filesystem, and Go's secure random numbers as it starts), and what the host
//! lends is given back by hand in Go, by the QuickJS engine in TypeScript.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gw_plugin_api::egui::Modifiers;
use gw_plugin_api::gw_core::{Document, Edit, SelectionMode, SplatCloud, SplatState, Splats};
use gw_plugin_wasm::{
    Action, CallError, Event, Limits, PluginHost, Right, Value, WasmPlugin, WidgetKind,
};

/// More than the guests read at once (65536).
const SPLATS: usize = 70_000;

/// Faint splats that can't be selected: at both ends of a mask's words, and of
/// the first chunk the guests read and the second.
const HIDDEN: [u32; 9] = [0, 30, 33, 63, 96, 65_535, 65_538, 65_568, 69_999];

/// One of the examples.
struct Guest {
    /// Its build. Rebuilt only when the example changes or starts using a newer
    /// contract (a plugin built for 0.3.0 loads in every later 0.3), and, while
    /// its contract is unreleased, when these tests fail with it or a release is
    /// prepared: `scripts/sync.sh` does.
    fixture: &'static str,
    id: &'static str,
    name: &'static str,
    panel: &'static str,
}

const GUESTS: [Guest; 2] = [
    Guest {
        fixture: "go-0.3.0.wasm",
        id: "gausswerk.go-example",
        name: "Go Example",
        panel: "Faint Splats (Go)",
    },
    Guest {
        fixture: "js-0.3.0.wasm",
        id: "gausswerk.js-example",
        name: "TypeScript Example",
        panel: "Faint Splats (TypeScript)",
    },
];

impl Guest {
    fn path(&self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(self.fixture)
    }

    fn load(&self) -> WasmPlugin {
        let host = PluginHost::new(limits()).unwrap();
        host.load(&self.path())
            .unwrap_or_else(|e| panic!("{} loads: {e:#}", self.name))
    }
}

/// The app's limits, but with more time for calls than a stalled machine
/// takes, as in the guest tests (`guest/main.rs`): what's tested here is what
/// the calls answer.
fn limits() -> Limits {
    Limits {
        time: Duration::from_secs(60),
        view_time: Duration::from_secs(60),
        ..Limits::default()
    }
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

/// Every third splat faint (below 10% opaque), some of them [`HIDDEN`].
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
    doc.set_flags(&HIDDEN, SplatState::HIDDEN, true);
    doc
}

/// The faint splats that can be selected.
fn faint() -> Vec<u32> {
    let faint = (0..SPLATS as u32).step_by(3);
    faint.filter(|i| !HIDDEN.contains(i)).collect()
}

#[test]
fn they_load_with_their_manifests_and_only_read() {
    for guest in &GUESTS {
        let host = PluginHost::new(limits()).unwrap();
        let prepared = host.prepare(&guest.path()).unwrap();
        let manifest = prepared.manifest();
        assert_eq!(manifest.id, guest.id);
        assert_eq!(manifest.name, guest.name);
        let plugin = prepared.start().expect("it starts");
        assert_eq!(plugin.rights(), &BTreeSet::from([Right::Scene]));
    }
}

#[test]
fn their_menu_items_select_the_faint_splats() {
    for guest in &GUESTS {
        let plugin = guest.load();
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
}

#[test]
fn their_panels_count_and_grey_the_count_out_after_an_edit() {
    for guest in &GUESTS {
        let plugin = guest.load();
        assert_eq!(
            plugin.panels().collect::<Vec<_>>(),
            [("faint", guest.panel)]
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
            held: Modifiers::NONE,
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
            held: Modifiers::NONE,
        };
        plugin.update("faint", &slide(false), &doc).unwrap();
        assert!(!count(&doc).1);
        plugin.update("faint", &slide(true), &doc).unwrap();
        // All but the hidden ones, splat 3 among them.
        let shown = SPLATS - HIDDEN.len() - 1;
        assert_eq!(count(&doc), (format!("{shown} splats"), true));

        let ran = plugin.update("faint", &click("select"), &doc).unwrap();
        assert!(matches!(&ran.actions[..], [Action::Status(_)]));
        assert_eq!(selected(&ran.edits).len(), shown);
        let Err(CallError::Plugin(why)) = plugin.update("faint", &click("nope"), &doc) else {
            panic!("an error from the plugin");
        };
        assert_eq!(why, "no widget nope");
    }
}
