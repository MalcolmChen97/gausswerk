//! A sandboxed Gausswerk plugin: a WebAssembly component built with the
//! `gausswerk-plugin` crate (`plugins/sdk`), loaded at run time from the
//! plugins folder. It can only read the document it's lent and ask the app
//! for edits and what the app shows. Between them its modules call every function of
//! the WIT file, each in a feature someone might want:
//!
//! | Module | What it adds | What it shows |
//! |---|---|---|
//! | `menu.rs` | Select Faint Splats, Select Brighter than Average, Select Brightest 10%, Color by Opacity, Show Splat Reach, Filter by Opacity… | menu items registered with kept handles (one greyed until it can run, one checked), one on the rail too, selections worked out in the plugin or by a GPU filter, a job whose result is GPU work, colors from a shader, the view's settings by name, a key, a submenu of the plugin's own (`add-submenu`), opening a panel (`show-panel`) |
//! | `clipboard.rs` | Copy as Points, Paste Points | text put on the clipboard (`copy-text`), a menu item that answers the platform's paste (`set-clipboard`, `pasted`) |
//! | `edits.rs` | Delete Faint Splats, Grey Out Selection, Add Axis Splats, Add Beads, Soften View-Dependent Color | `editing`: states, splat data, a new layer (`cloud-builder`), points of the selection (`sample-selection`), a job that reads the higher SH |
//! | `scene.rs` | Hide Other Layers, Show Hidden Layers, Describe the Scene, Golden Hour, Scale to Meters | reading layers and states, plugin data kept in the scene, `app-control`, `events`, settings by name (`set-setting` and the SDK's `names`), measurements, edits as one undo step (`open-step`) |
//! | `opacity_filter.rs` | the Opacity Filter command | its main action and why it can't run, its button in the selection bar, widgets (a slider with steps, a plot, a picture made once per document), an overlay in the scene and on the screen, a GPU preview, settings kept between sessions |
//! | `brightness.rs` | the Brightness panel | GPU work answered later: `ask-hits`, `ask-values`, `answered`; sliders that make a selection again as one undo step (`replace-step`), by a filter, previewed meanwhile (`replace-preview`), and by a mask; a preview opened in `answered` |
//! | `range.rs` | the Select by Range panel | a range picked on a histogram (`ui.histogram`, `event.range`), one that goes round, a list with headings, a footer that stays in sight (`begin-footer`), a live command (`set-command` without an action) |
//! | `isolated.rs` | the Isolated Splats panel | a job that hands back what it found, heard in `answered`, which asks the GPU more; edits by a mask; a button that adds to the selection with Shift (`event.mode`) |
//! | `layers.rs` | the Layers (Example) panel | a tree of layers (`begin-branch`, `ui.item`) that are dragged, renamed in place and have menus (`begin-menu`), edits of whole layers, the layers' order and crops, a slider whose change is previewed while it's dragged (`open-preview`), the active layer in a footer below the tree, which unfolds and scrolls to it (`set-reveal`) |
//! | `looking.rs` | Turn a Quarter, Level the Axes, Measure from the Camera, Describe What's in View | what transforms act on (`app-control.target`), its axes and the options tools share (`set-local-axes`, `shared-setting`), where the camera looks (`focus`), colors as shown |
//! | `notes.rs` | the Layer Note section | a section of the active layer (`set-section`), its closed row (`sections.row`) with a switch (`add-switch`), Reset, and a link to another panel (`ui.link`) |
//! | `tools.rs` | Erase Brush, Band Select, Tape Measure | tools: pointer and keys, strokes, previews of their hits, the options tools share (`set-shared-options`), surface picks, settings, their roles on the rail, a tool's own undo, redo, Escape and Apply (`set-takes`, `command`, `deactivate`), text marks, keeping a measurement (`add-measurement`) |
//! | `box_select.rs` | Box Select 3D | a gizmo that follows the shared orientation, a letter two tools share, GPU work asked from a tool, marks redrawn after an answer (`marks`), `move-selection` |
//! | `crop_box.rs` | Crop to Box | a command's result previewed until it's applied (`open-preview`), a layer's crop read and set |
//! | `floor.rs` | Set Floor | a tool made a command (`tool.set-command`): its main action in the command panel, and Cancel |
//! | `mesh_layers.rs` | Add Pyramid, Hide Small Parts, Spread Parts | a layer of meshes built in the plugin (`new-layer`, `mesh-builder`, `add-mesh-layer`); a layer's meshes read (`layer.meshes`), also in a job, and its nodes hidden and moved |
//! | `faces.rs` | Select Upward Faces, Paint Selected Faces | faces of a mesh by their numbers (`face-set`): their states read, selected and painted in a job |
//! | `face_tool.rs` | Pick Face | the face of a mesh picked (`surface-pick.face`) and marked (`show-face-tint`) |
//! | `color_tool.rs` | Read Color | the color seen at a click, of any layer (`ask-color`), put on the clipboard |
//! | `points.rs` | point lists (.xyz) | a splat format read as a stream, with the lists it includes fetched from its folder, anti-aliasing |
//! | `point_files.rs` | Add Point Files…, Add Folder of Points…, Save Selection as Points… | file dialogs (`ask-files`, `ask-folder`, `ask-save`), whose answer is given to a job (`job.give`, `given`); a folder read with those under it (`picked-files`), a file saved (`save-target`) |
//! | `seen_points.rs` | Add Points Seen from Here | views of the splats the app draws from the plugin's own camera, in depth and in color (`view-request`, `ask-views`), given to a job (`job.give-views`) |
//! | `meshes.rs` | ASCII STL, mesh lists | mesh formats found by their first bytes, their axes, files fetched from the list's folder, materials and textures |
//! | `tidy.rs` | Keep Faint Splats Out | an event answered (`events.on-event`): each edit followed by one of the plugin's, in the same undo step |
//! | `misbehave.rs` | with the `misbehave` feature | what the host's tests need to see turned away |
//!
//! Build it with
//! `cargo build --release --target wasm32-wasip2` (in this folder), and
//! copy `target/wasm32-wasip2/release/gw_wasm_example.wasm` into a plugins
//! folder (see `docs/plugins.md`, "Sandboxed plugins").

// The generated bindings of what the app does, by the path the modules
// use (`gausswerk::plugin::..`).
use gausswerk_plugin::bindings::gausswerk;
use gausswerk_plugin::files::Resolver;
use gausswerk_plugin::job_control::Progress;
use gausswerk_plugin::mesh_io::{MeshBuilder, MeshScene};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::splat_io::{Cloud, CloudBuilder, Output, Source};
use gausswerk_plugin::tool_control::{GizmoDrag, StrokeHits, SurfacePick};

mod box_select;
mod brightness;
mod clipboard;
mod color_tool;
mod crop_box;
mod edits;
mod face_tool;
mod faces;
mod floor;
mod isolated;
mod layers;
mod looking;
mod menu;
mod mesh_layers;
mod meshes;
mod misbehave;
mod notes;
mod opacity_filter;
mod point_files;
mod points;
mod range;
mod scene;
mod seen_points;
mod tidy;
mod tools;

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

/// The panels the `misbehave` feature adds, for the host's tests.
const MISBEHAVING: [&str; 8] = [
    "widgets",
    "bad-image",
    "bad-plot",
    "views",
    "slow",
    "unclosed",
    "tint",
    "refused",
];

struct Example;

impl Plugin for Example {
    fn register(app: &Registrar) -> Result<(), String> {
        menu::register(app)?;
        let edit = |id, title| app.add_panel(id, title).map(drop);
        let filter = app.add_panel("filter", "Opacity Filter")?;
        filter.set_command(names::role::SELECT)?;
        filter.set_icon(names::icon::FUNNEL)?;
        // Suggested for a selection, after the app's own commands.
        filter.set_selection_bar("Opacity", 1000)?;
        filter.set_keywords(&["transparent".into(), "faint".into()])?;
        edit("isolated", "Isolated Splats")?;
        edit("brightness", "Brightness")?;
        // Without an action (`commands.action`) it's live: it selects as the
        // range changes.
        let range = app.add_panel("range", "Select by Range")?;
        range.set_command(names::role::SELECT)?;
        range.set_icon(names::icon::CHART_BAR)?;
        let layers = app.add_panel("layers", "Layers (Example)")?;
        layers.set_icon(names::icon::STACK)?;
        layers.set_help(
            "Rename, reorder, hide, crop and merge the layers of the scene, as the app's own \
             Layers panel does.",
        )?;
        notes::register(app)?;
        if cfg!(feature = "misbehave") {
            misbehave::register(app)?;
        }
        tools::register(app)?;
        points::register(app)?;
        meshes::register(app)
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<(), String> {
        menu::run(id, doc)
    }

    fn view(panel: String, ui: &Ui, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            "filter" => opacity_filter::view(ui, doc),
            "isolated" => isolated::view(ui),
            "brightness" => brightness::view(ui),
            "range" => range::view(ui, doc),
            "layers" => layers::view(ui, doc),
            notes::ID => notes::view(ui, doc),
            name if cfg!(feature = "misbehave") && MISBEHAVING.contains(&name) => {
                misbehave::view(&panel, ui)
            }
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn update(panel: String, event: &Event, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            "filter" => opacity_filter::update(event, doc),
            "isolated" => isolated::update(event),
            "brightness" => brightness::update(event),
            "range" => range::update(event, doc),
            "layers" => layers::update(event, doc),
            notes::ID => notes::update(event, doc),
            "widgets" if cfg!(feature = "misbehave") => misbehave::update(event),
            "tint" if cfg!(feature = "misbehave") => misbehave::update_tint(event),
            "views" if cfg!(feature = "misbehave") => Ok(()),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn overlay(
        panel: String,
        _camera: &Camera,
        painter: &Painter,
        doc: &Document,
    ) -> Result<(), String> {
        match panel.as_str() {
            "filter" => opacity_filter::overlay(painter, doc),
            notes::ID => notes::overlay(painter, doc),
            _ => Ok(()),
        }
    }

    fn row(panel: String, row: &SectionRow, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            notes::ID => notes::row(row, doc),
            _ => Ok(()),
        }
    }

    fn reset(panel: String, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            notes::ID => notes::reset(doc),
            _ => Err(format!("section {panel} can't be reset")),
        }
    }

    fn handle_moved(panel: String, drag: &HandleDrag, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            notes::ID => notes::handle_moved(drag, doc),
            _ => Err(format!("section {panel} has no handles")),
        }
    }

    fn action(command: String, action: &CommandAction, doc: &Document) -> Result<(), String> {
        match command.as_str() {
            "filter" => opacity_filter::action(action, doc),
            crop_box::ID => crop_box::action(action),
            floor::ID => floor::action(action, doc),
            _ => {}
        }
        Ok(())
    }

    fn run_action(command: String, doc: &Document) -> Result<(), String> {
        match command.as_str() {
            "filter" => opacity_filter::run(doc),
            crop_box::ID => crop_box::run(doc),
            floor::ID => floor::run(doc),
            _ => Err(format!("command {command} has no action")),
        }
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

    fn input(tool: String, input: &InputEvent, doc: &Document) -> Result<(), String> {
        tools::input(tool, input, doc)
    }

    fn picked(tool: String, pick: &SurfacePick, doc: &Document) -> Result<(), String> {
        tools::picked(tool, pick, doc)
    }

    fn gizmo_moved(tool: String, drag: &GizmoDrag, doc: &Document) -> Result<(), String> {
        tools::gizmo_moved(tool, drag, doc)
    }

    fn hits(tool: String, hits: &StrokeHits, doc: &Document) -> Result<(), String> {
        tools::hits(tool, hits, doc)
    }

    fn command(tool: String, name: String, doc: &Document) -> Result<(), String> {
        tools::command(tool, name, doc)
    }

    fn marks(
        tool: String,
        camera: &Camera,
        painter: &Painter,
        _doc: &Document,
    ) -> Result<(), String> {
        tools::marks(tool, camera, painter)
    }

    fn deactivate(tool: String, doc: &Document) -> Result<(), String> {
        tools::deactivate(tool, doc)
    }

    fn options(tool: String, ui: &Ui, _doc: &Document) -> Result<(), String> {
        tools::options(tool, ui)
    }

    fn set_option(tool: String, event: &Event, doc: &Document) -> Result<(), String> {
        tools::set_option(tool, event, doc)
    }

    fn save_tool_settings(tool: String) -> Option<String> {
        tools::save_tool_settings(tool)
    }

    fn load_tool_settings(tool: String, saved: String) {
        tools::load_tool_settings(tool, saved)
    }

    fn sniff(format: String, file: &Source) -> bool {
        points::sniff(&format, file)
    }

    fn sniff_mesh(format: String, file: &Source) -> bool {
        meshes::sniff_mesh(&format, file)
    }

    fn read(
        format: String,
        file: &Source,
        out: &CloudBuilder,
        files: &Resolver,
    ) -> Result<(), String> {
        points::read(format, file, out, files)
    }

    fn write(format: String, cloud: &Cloud, out: &Output) -> Result<(), String> {
        points::write(format, cloud, out)
    }

    fn read_mesh(
        format: String,
        file: &Source,
        out: &MeshBuilder,
        files: &Resolver,
    ) -> Result<(), String> {
        meshes::read_mesh(format, file, out, files)
    }

    fn write_mesh(format: String, scene: &MeshScene, out: &Output) -> Result<(), String> {
        meshes::write_mesh(format, scene, out)
    }

    fn run_job(
        job: String,
        input: Vec<u8>,
        doc: &Document,
        progress: &Progress,
    ) -> Result<(), String> {
        // Each in a fresh instance on a worker thread: nothing set in the
        // plugin's statics elsewhere is seen.
        match job.as_str() {
            "isolated" => isolated::run_job(input, doc, progress),
            "soften" => edits::soften(doc),
            "spread" => mesh_layers::spread(doc),
            "upward" => faces::select_upward(doc),
            "paint-faces" => faces::paint_selected(doc),
            "face-edits" if cfg!(feature = "misbehave") => faces::face_edits(),
            "describe" => scene::describe(doc),
            "brightest" => menu::select_brightest(doc, progress),
            "add-points" => point_files::add_job(progress),
            "save-points" => point_files::save_job(doc),
            "seen-points" => seen_points::run_job(&input, progress),
            "endless" | "gpu" | "answer" if cfg!(feature = "misbehave") => misbehave::run_job(&job),
            _ => Err(format!("no job {job}")),
        }
    }

    fn on_event(event: &AppEvent, doc: Option<&Document>) -> Result<(), String> {
        let happened = event.happened();
        opacity_filter::hear(&happened);
        menu::hear(&happened);
        misbehave::hear(doc)?;
        tidy::hear(&happened, doc)?;
        scene::hear(happened);
        Ok(())
    }

    fn answered(id: u64, doc: &Document) -> Result<(), String> {
        (isolated::answered(id))
            .or_else(|| range::answered(id, doc))
            .or_else(|| box_select::answered(id))
            .or_else(|| color_tool::answered(id))
            .or_else(|| point_files::answered(id))
            .or_else(|| seen_points::answered(id))
            .or_else(|| misbehave::answered(id))
            .unwrap_or_else(|| brightness::answered(id, doc))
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
