//! A sandboxed Gausswerk plugin: a WebAssembly component built with the
//! `gausswerk-plugin` crate (`plugins/sdk`), loaded at run time from the
//! plugins folder. It can only read the document it's lent and ask the app
//! for actions and edits. Between them its modules call every function of
//! the WIT file, each in a feature someone might want:
//!
//! | Module | What it adds | What it shows |
//! |---|---|---|
//! | `menu.rs` | Select Faint Splats, Select Brighter than Average, Select Brightest 10%, Color by Opacity | menu items, one on the rail too (`menu-item-roles`), selections worked out in the plugin or by a GPU filter, a job whose result is GPU work, colors from a shader |
//! | `edits.rs` | Delete Faint Splats, Grey Out Selection, Add Axis Splats, Soften View-Dependent Color | `editing`: states, splat data, a new layer, a job that reads the higher SH |
//! | `scene.rs` | Hide Other Layers, Show Hidden Layers, Describe the Scene, Golden Hour, Scale to Meters | reading layers and states, plugin data kept in the scene, `app-control`, `events`, settings by name (`set-setting`), measurements, edits as one undo step (`open-step`) |
//! | `opacity_filter.rs` | the Opacity Filter panel | widgets as data (a slider, a plot, an image), an overlay, a GPU preview, settings kept between sessions |
//! | `brightness.rs` | the Brightness panel | GPU work answered later: `ask-hits`, `ask-values`, `answered` |
//! | `isolated.rs` | the Isolated Splats panel | a job that hands back what it found, heard in `answered`, which asks the GPU more; edits by a mask |
//! | `layers.rs` | the Layers (Example) panel | edits of whole layers, the layers' order and crops |
//! | `tools.rs` | Erase Brush, Band Select, Tape Measure | tools: pointer and keys, strokes, previews of their hits, surface picks, settings, their roles on the rail (`roles`), keeping a measurement (`add-measurement`) |
//! | `box_select.rs` | Box Select 3D | a gizmo, GPU work asked from a tool, marks redrawn after an answer (`tool-marks`), `move-selection` |
//! | `points.rs` | point lists (.xyz) | a splat format, anti-aliasing |
//! | `meshes.rs` | ASCII STL, mesh lists | mesh formats, files fetched from the list's folder, materials and textures |
//! | `misbehave.rs` | with the `misbehave` feature | what the host's tests need to see turned away |
//!
//! Build it with
//! `cargo build --release --target wasm32-wasip2` (in this folder), and
//! copy `target/wasm32-wasip2/release/gw_wasm_example.wasm` into a plugins
//! folder (see `docs/plugins.md`, "Sandboxed plugins").

// The generated bindings, by the paths the modules use: `exports::..` for
// what the plugin provides, `gausswerk::plugin::..` for what the app does.
use gausswerk_plugin::bindings::{exports, gausswerk};
use gausswerk_plugin::job_control::{JobOptions, Progress};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::{formats, mesh_io, splat_io, tool_control};

mod box_select;
mod brightness;
mod edits;
mod isolated;
mod layers;
mod menu;
mod meshes;
mod misbehave;
mod opacity_filter;
mod points;
mod scene;
mod tools;

/// A job whose copy of the document needn't have the higher SH.
const PLAIN: JobOptions = JobOptions { sh_rest: false };

/// The 0th spherical harmonic: base color = 0.5 + C0 · DC.
const SH_C0: f32 = 0.282_094_8;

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

struct Example;

impl Plugin for Example {
    fn name() -> String {
        "WebAssembly Example".into()
    }

    fn menu_items() -> Vec<MenuItem> {
        menu::items()
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<Vec<Action>, String> {
        menu::run(id, doc)
    }

    fn panels() -> Vec<PanelInfo> {
        let panel = |id, title| PanelInfo::new(id, title, Category::Edit);
        let mut panels = vec![
            panel("filter", "Opacity Filter"),
            panel("isolated", "Isolated Splats"),
            panel("brightness", "Brightness"),
            PanelInfo::new("layers", "Layers (Example)", Category::Scene),
        ];
        if cfg!(feature = "misbehave") {
            panels.extend([
                panel("widgets", "New Widgets"),
                panel("bad-image", "Bad Image"),
                panel("bad-plot", "Bad Plot"),
                panel("views", "Views"),
                panel("slow", "Slow View"),
                panel("unclosed", "Unclosed Row"),
            ]);
        }
        panels
    }

    fn view(panel: String, doc: &Document) -> Vec<Widget> {
        match panel.as_str() {
            "filter" => opacity_filter::view(doc),
            "isolated" => isolated::view(),
            "brightness" => brightness::view(),
            "layers" => layers::view(doc),
            "widgets" | "bad-image" | "bad-plot" | "views" | "slow" | "unclosed"
                if cfg!(feature = "misbehave") =>
            {
                misbehave::view(&panel)
            }
            _ => Vec::new(),
        }
    }

    fn update(panel: String, event: Event, doc: &Document) -> Result<Vec<Action>, String> {
        match panel.as_str() {
            "filter" => opacity_filter::update(event, doc),
            "isolated" => isolated::update(event),
            "brightness" => brightness::update(event),
            "layers" => layers::update(event, doc),
            "widgets" if cfg!(feature = "misbehave") => misbehave::update(event),
            "views" if cfg!(feature = "misbehave") => Ok(Vec::new()),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn overlay(panel: String, doc: &Document) -> Vec<Shape> {
        opacity_filter::overlay(&panel, doc)
    }

    fn save_settings(panel: String) -> Option<String> {
        (panel == "filter").then(opacity_filter::save)
    }

    fn load_settings(panel: String, saved: String) {
        if panel == "filter" {
            opacity_filter::load(&saved);
        }
    }

    // The tools, formats and jobs are in their modules.

    fn tools() -> Vec<ToolInfo> {
        tools::tools()
    }

    fn input(tool: String, pointer: Pointer, doc: &Document) -> Result<Response, String> {
        tools::input(tool, pointer, doc)
    }

    fn key(tool: String, event: KeyEvent, doc: &Document) -> Result<Response, String> {
        tools::key(tool, event, doc)
    }

    fn picked(tool: String, pick: SurfacePick, doc: &Document) -> Result<Response, String> {
        tools::picked(tool, pick, doc)
    }

    fn gizmo_moved(
        tool: String,
        transform: tool_control::GizmoTransform,
        done: bool,
        doc: &Document,
    ) -> Result<Response, String> {
        tools::gizmo_moved(tool, transform, done, doc)
    }

    fn marks(tool: String, camera: Camera, _doc: &Document) -> Result<Option<Vec<Mark>>, String> {
        tools::tool_marks(tool, camera)
    }

    fn tool_roles() -> Vec<(String, Role)> {
        tools::roles()
    }

    fn menu_item_roles() -> Vec<MenuItemRole> {
        menu::roles()
    }

    fn hits(tool: String, hits: Vec<u32>, doc: &Document) -> Result<Vec<Action>, String> {
        tools::hits(tool, hits, doc)
    }

    fn deactivate(tool: String) {
        tools::deactivate(tool)
    }

    fn options(tool: String) -> Vec<Widget> {
        tools::options(tool)
    }

    fn set_option(tool: String, event: Event) {
        tools::set_option(tool, event)
    }

    fn save_tool_settings(tool: String) -> Option<String> {
        tools::save_tool_settings(tool)
    }

    fn load_tool_settings(tool: String, saved: String) {
        tools::load_tool_settings(tool, saved)
    }

    fn formats() -> Vec<formats::FormatInfo> {
        points::formats()
    }

    fn read(format: String, data: Vec<u8>, out: &splat_io::CloudBuilder) -> Result<(), String> {
        points::read(format, data, out)
    }

    fn write(
        format: String,
        cloud: &splat_io::Cloud,
        out: &splat_io::Output,
    ) -> Result<(), String> {
        points::write(format, cloud, out)
    }

    fn mesh_formats() -> Vec<formats::MeshFormatInfo> {
        meshes::mesh_formats()
    }

    fn read_mesh(
        format: String,
        data: Vec<u8>,
        out: &mesh_io::MeshBuilder,
        files: &gausswerk_plugin::files::Resolver,
    ) -> Result<(), String> {
        meshes::read_mesh(format, data, out, files)
    }

    fn write_mesh(
        format: String,
        scene: &mesh_io::MeshScene,
        out: &splat_io::Output,
    ) -> Result<(), String> {
        meshes::write_mesh(format, scene, out)
    }

    fn run_job(
        job: String,
        input: Vec<u8>,
        doc: &Document,
        progress: &Progress,
    ) -> Result<Vec<Action>, String> {
        // Each in a fresh instance on a worker thread: nothing set in the
        // plugin's statics elsewhere is seen.
        match job.as_str() {
            "isolated" => isolated::run_job(input, doc, progress),
            "soften" => edits::soften(doc),
            "describe" => Ok(scene::describe(doc)),
            "brightest" => menu::select_brightest(doc, progress),
            "endless" | "gpu" if cfg!(feature = "misbehave") => misbehave::run_job(&job),
            _ => Err(format!("no job {job}")),
        }
    }

    fn on_events(events: Vec<AppEvent>) {
        opacity_filter::hear(&events);
        scene::hear(events);
    }

    fn answered(id: u64, _doc: &Document) -> Result<Vec<Action>, String> {
        (isolated::answered(id))
            .or_else(|| box_select::answered(id))
            .or_else(|| misbehave::answered(id))
            .unwrap_or_else(|| brightness::answered(id))
    }
}

fn widget(id: &str, label: &str, kind: WidgetKind) -> Widget {
    Widget {
        id: id.into(),
        label: label.into(),
        hint: None,
        enabled: true,
        kind,
    }
}

fn hint(widget: Widget, hint: &str) -> Widget {
    Widget {
        hint: Some(hint.into()),
        ..widget
    }
}

/// The 12 edges of the box from `lo` to `hi`.
fn box_edges(
    lo: [f32; 3],
    hi: [f32; 3],
) -> impl Iterator<Item = ((f32, f32, f32), (f32, f32, f32))> {
    // Corner `c`'s coordinate on axis `a` is `hi` if bit `a` of `c` is set.
    let corner = move |c: usize| {
        let pick = |a: usize| if c >> a & 1 == 1 { hi[a] } else { lo[a] };
        (pick(0), pick(1), pick(2))
    };
    // Each edge joins two corners that differ in one bit.
    (0..8usize).flat_map(move |c| {
        (0..3)
            .filter(move |a| c >> a & 1 == 0)
            .map(move |a| (corner(c), corner(c | 1 << a)))
    })
}

/// `1234567` as `1,234,567`.
fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (k, c) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

gausswerk_plugin::export!(Example);
// Who it is and why it wants its rights, read by the app before it runs.
gausswerk_plugin::manifest!("gausswerk.json");
