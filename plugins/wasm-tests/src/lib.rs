//! The host's tests' own plugin: what no plugin would have, for the tests in
//! `crates/gw-plugin-wasm/tests/guest` to see the host stop it, turn it away
//! or answer it. What plugins do have, the tests run on
//! `plugins/wasm-example`, which so stays free of anything only they need.
//!
//! | Module | What it's for |
//! |---|---|
//! | `menu.rs` | the menu items, and the ones that never end, crash or take too much memory |
//! | `commands.rs` | commands declared wrong, and runs that ask for what they can't have or crash |
//! | `edits.rs` | edits and layers that are made, joined in steps or turned away |
//! | `meshes.rs` | layers of meshes: materials changed, faces and layers that can't be |
//! | `scene.rs` | the document as a job reads it, measurements, requests of the app, the events heard |
//! | `requests.rs` | jobs, GPU work, file dialogs and views asked for rightly or not, events answered |
//! | `panels.rs` | panels of widgets that say what they hear, and of ones that can't be drawn |
//! | `mark_test.rs` | the Mark Test, a tool that says which keys it hears and draws a mark of each kind |
//! | `formats.rs` | files that say how reading them goes wrong |

use gausswerk_plugin::files::Resolver;
use gausswerk_plugin::job_control::Progress;
use gausswerk_plugin::mesh_io::MeshBuilder;
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::splat_io::{CloudBuilder, Source};
use gausswerk_plugin::tool_control::{GizmoDrag, StrokeHits};

mod commands;
mod edits;
mod formats;
mod mark_test;
mod menu;
mod meshes;
mod panels;
mod requests;
mod scene;

const BRIGHTER: &str = "
fn keep(i: u32) -> bool {
    let c = splat_color(i);
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)) > param(0u).x;
}
";

const BY_OPACITY: &str = "
fn color(i: u32) -> vec4<f32> {
    let a = splat_opacity(i);
    return vec4<f32>(a, 0.25, 1.0 - a, 1.0);
}
";

struct Tests;

impl Plugin for Tests {
    fn register(app: &Registrar) -> Result<(), String> {
        menu::register(app)?;
        panels::register(app)?;
        commands::register(app)?;
        mark_test::register(app)?;
        formats::register(app)
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<(), String> {
        menu::run(&id, doc)
    }

    fn view(panel: String, ui: &Ui, _doc: &Document) -> Result<(), String> {
        panels::view(&panel, ui)
    }

    fn update(panel: String, event: &Event, _doc: &Document) -> Result<(), String> {
        panels::update(&panel, event)
    }

    // The Mark Test is the only tool.

    fn input(_tool: String, input: &InputEvent, _doc: &Document) -> Result<(), String> {
        mark_test::input(input)
    }

    fn gizmo_moved(_tool: String, drag: &GizmoDrag, _doc: &Document) -> Result<(), String> {
        mark_test::gizmo_moved(drag.done())
    }

    fn hits(_tool: String, hits: &StrokeHits, _doc: &Document) -> Result<(), String> {
        mark_test::hits(hits)
    }

    fn marks(
        _tool: String,
        _camera: &Camera,
        painter: &Painter,
        _doc: &Document,
    ) -> Result<(), String> {
        mark_test::marks(painter)
    }

    fn save_tool_settings(_tool: String) -> Option<String> {
        // More than the app keeps.
        Some("x".repeat(65 << 10))
    }

    fn load_tool_settings(_tool: String, _saved: String) {
        panic!("settings that crash the plugin");
    }

    fn sniff(_format: String, file: &Source) -> bool {
        formats::sniff(file)
    }

    fn read(
        _format: String,
        file: &Source,
        out: &CloudBuilder,
        _files: &Resolver,
    ) -> Result<(), String> {
        formats::read(file, out)
    }

    fn read_mesh(
        _format: String,
        file: &Source,
        out: &MeshBuilder,
        files: &Resolver,
    ) -> Result<(), String> {
        formats::read_mesh(file, out, files)
    }

    fn run_job(
        job: String,
        _input: Vec<u8>,
        doc: &Document,
        _progress: &Progress,
    ) -> Result<(), String> {
        match job.as_str() {
            "describe" => scene::describe(doc),
            "face-edits" => meshes::face_edits(),
            "read-meshes" => meshes::count_nodes(doc),
            "soften" => edits::soften(doc),
            _ => requests::run_job(&job),
        }
    }

    fn run_command(
        command: String,
        values: &CommandValues,
        doc: &Document,
        _progress: &Progress,
    ) -> Result<(), String> {
        commands::run(&command, values, doc)
    }

    fn on_event(event: &AppEvent, doc: Option<&Document>) -> Result<(), String> {
        requests::hear(doc)?;
        scene::hear(event.happened());
        Ok(())
    }

    fn answered(id: u64, _doc: &Document) -> Result<(), String> {
        requests::answered(id)
    }
}

/// Has the GPU select the splats brighter than `threshold`.
fn select_above(threshold: f32, label: &str) -> Result<(), String> {
    let shader = Shader::new(BRIGHTER);
    shader.set_params(&[(threshold, 0.0, 0.0, 0.0)])?;
    selecting::select_by_filter(&shader, SelectionMode::Set, label)
}

/// Says why each of the things asked for was refused, or that it was done.
fn say_refused<const N: usize>(refused: [Option<String>; N]) -> Result<(), String> {
    let refused = refused.map(|why| why.unwrap_or_else(|| "done".into()));
    app_control::status(&refused.join("; "))
}

gausswerk_plugin::export!(Tests);
gausswerk_plugin::manifest!("gausswerk.json");
