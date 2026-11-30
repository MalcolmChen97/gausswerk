//! A sandboxed Gausswerk plugin: a WebAssembly component built with the
//! `gausswerk-plugin` crate (`plugins/sdk`), loaded at run time from the
//! plugins folder. It can only
//! read the document it's lent, and ask the app for actions and edits. It
//! adds three menu items and a panel (Opacity Filter), whose UI (a
//! histogram and a map among it) and shapes in the scene it describes as
//! data for the app to draw, and whose settings the app keeps between
//! sessions; a menu item whose job ends in
//! GPU work (Select Brightest 10%); menu items that edit splats
//! (`edits.rs`), one in a job that reads the higher SH; one that describes
//! the scene's layers and splat states (`scene.rs`); a file format
//! (point lists, `points.rs`); two mesh formats (ASCII STL, and mesh lists
//! that place STL files from their folder, `meshes.rs`); a panel that runs a background job (Isolated
//! Splats, `isolated.rs`); a panel whose GPU work comes back to it
//! (Brightness, `brightness.rs`); a panel that moves, merges, crops and
//! removes layers (`layers.rs`); and four viewport tools (Erase Brush, Band
//! Select and Tape Measure, `tools.rs`, and Box Select 3D,
//! `box_select.rs`), the Erase Brush's options kept between sessions and
//! sized with [ and ], its hits shown as it's dragged, the Tape Measure
//! measuring between points on the surface the GPU finds under the
//! pointer, and Box Select 3D's box moved, turned and sized with a gizmo.
//!
//! Build it with
//! `cargo build --release --target wasm32-wasip2` (in this folder), and
//! copy `target/wasm32-wasip2/release/gw_wasm_example.wasm` into a plugins
//! folder (see `docs/plugins.md`, "Sandboxed plugins").

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

// The generated bindings, by the paths the modules use: `exports::..` for
// what the plugin provides, `gausswerk::plugin::..` for what the app does.
use gausswerk_plugin::bindings::{exports, gausswerk};
use gausswerk_plugin::job_control::{JobOptions, Progress, start_job};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::{formats, mesh_io, splat_io, tool_control};

mod box_select;
mod brightness;
mod edits;
mod isolated;
mod layers;
mod meshes;
mod misbehave;
mod points;
mod scene;
mod tools;

/// A job whose copy of the document needn't have the higher SH.
const PLAIN: JobOptions = JobOptions { sh_rest: false };

/// The 0th spherical harmonic: base color = 0.5 + C0 · DC.
const SH_C0: f32 = 0.282_094_8;

/// Splats fainter than this are "faint".
const FAINT: f32 = 0.1;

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

const BELOW: &str = "
fn color(i: u32) -> vec4<f32> {
    if splat_opacity(i) < param(0u).x {
        return vec4<f32>(param(1u).xyz, 1.0);
    }
    return vec4<f32>(0.0);
}
";

/// Whether the splats are drawn by opacity. A plugin's memory lives as long
/// as the app runs it, so state can be kept between calls.
static BY_OPACITY_ON: AtomicBool = AtomicBool::new(false);

/// The Opacity Filter panel's state. The app only ever sees it through
/// `view`: the panel is drawn from it, and events change it. (A `Mutex`
/// because statics must be safe to share between threads, though a
/// component has only one; it never waits.)
static FILTER: Mutex<Filter> = Mutex::new(Filter {
    threshold: 0.1,
    mode: 0,
    preview: false,
    color: (1.0, 0.15, 0.1),
    dragging: false,
    count: None,
});

/// Up to how many splats `view` counts (about 18 ms).
const COUNT_IN_VIEW: u32 = 2_000_000;

/// The histogram's bars, evenly spread over log10 opacity from -3 to 0.
const BARS: usize = 24;

/// The map's pixels a side.
const MAP: usize = 48;

/// At most how many splats the map is made from: a sample of a larger
/// count shows the same.
const MAP_SAMPLE: usize = 1 << 16;

const MODES: [(&str, SelectionMode); 3] = [
    ("Set", SelectionMode::Set),
    ("Add", SelectionMode::Add),
    ("Subtract", SelectionMode::Subtract),
];

struct Filter {
    /// Opacity, 0 to 1, below which a splat counts.
    threshold: f64,
    /// Into `MODES`.
    mode: u32,
    /// Whether the splats below are drawn in `color`.
    preview: bool,
    color: (f32, f32, f32),
    /// The threshold's slider is being dragged: the count waits.
    dragging: bool,
    /// The last count, and what it was counted for: worked out again only
    /// when the document or the threshold changes.
    count: Option<Count>,
}

struct Count {
    revision: u64,
    threshold: f64,
    below: u32,
    selectable: u32,
    /// The box around the splats below, in the scene: lowest and highest
    /// corner.
    bounds: Option<([f32; 3], [f32; 3])>,
    /// How many selectable splats fall in each of the histogram's bars.
    histogram: [u32; BARS],
    /// The splats below seen from above (x and z in the box), `MAP` by
    /// `MAP` RGBA pixels: brighter where more of them are.
    map: Vec<u8>,
}

struct Example;

impl Plugin for Example {
    fn name() -> String {
        "WebAssembly Example".into()
    }

    fn menu_items() -> Vec<MenuItem> {
        let item = |id: &str, label: &str, menu, hint: &str| MenuItem {
            id: id.into(),
            label: label.into(),
            menu,
            hint: Some(hint.into()),
        };
        let mut items = vec![
            item(
                "faint",
                "Select Faint Splats",
                Menu::Edit,
                "Selects splats less than 10% opaque (worked out in the plugin)",
            ),
            item(
                "brighter",
                "Select Brighter than Average",
                Menu::Edit,
                "Selects splats brighter than the average (on the GPU)",
            ),
            item(
                "brightest",
                "Select Brightest 10%",
                Menu::Edit,
                "Selects the brightest tenth of the splats (in the background, then on the GPU)",
            ),
            item(
                "by-opacity",
                "Color by Opacity",
                Menu::View,
                "Draws faint splats blue and opaque ones red, or as they are again",
            ),
            item(
                "delete-faint",
                "Delete Faint Splats",
                Menu::Edit,
                "Deletes splats less than 10% opaque",
            ),
            item(
                "grey",
                "Grey Out Selection",
                Menu::Splats,
                "Makes the selected splats mid grey from every side",
            ),
            item(
                "axes",
                "Add Axis Splats",
                Menu::Splats,
                "Adds a layer of red, green and blue splats along the axes",
            ),
            item(
                "soften",
                "Soften View-Dependent Color",
                Menu::Splats,
                "Halves how much the selected splats' color changes with the view",
            ),
            item(
                "hide-others",
                "Hide Other Layers",
                Menu::View,
                "Hides every layer but the active one, for Show Hidden Layers to show again",
            ),
            item(
                "show-hidden",
                "Show Hidden Layers",
                Menu::View,
                "Shows the layers Hide Other Layers hid, and frames the scene",
            ),
            item(
                "describe",
                "Describe the Scene",
                Menu::View,
                "Says in the status bar what layers there are and how many splats are hidden, locked or deleted",
            ),
        ];
        if cfg!(feature = "misbehave") {
            items.extend([
                item("loop", "Loop Forever", Menu::Edit, "Never returns"),
                item("panic", "Panic", Menu::Edit, "Crashes"),
                item("hog", "Grab Memory", Menu::Edit, "Asks for 1.5 GB"),
                item(
                    "endless",
                    "Endless Job",
                    Menu::Edit,
                    "A job that never ends",
                ),
                item(
                    "gpu",
                    "GPU Job",
                    Menu::Edit,
                    "A job that deletes splat 3, then colors by opacity and selects on the GPU",
                ),
                item(
                    "bad-edit",
                    "Bad Edit",
                    Menu::Edit,
                    "An edit that can't be made",
                ),
                item(
                    "delete-select",
                    "Delete and Select",
                    Menu::Edit,
                    "Deletes splats 3 and 4, then selects 3 to 5",
                ),
                item(
                    "layer-edits",
                    "Edit Layers",
                    Menu::Edit,
                    "Renames, moves, relights, copies and reduces layer 0, and doubles the scene",
                ),
                item(
                    "merge-two",
                    "Merge Two",
                    Menu::Edit,
                    "Merges splats 1 and 2 into one",
                ),
                item(
                    "count-brighter",
                    "Count Brighter than Grey",
                    Menu::Edit,
                    "Counts the splats brighter than grey on the GPU, and says how many",
                ),
                item(
                    "paint-bend",
                    "Paint and Bend",
                    Menu::Edit,
                    "Selects everything, paints splats 1 and 2, lifts the selection and locks splat 1",
                ),
                item(
                    "soften-here",
                    "Soften Here",
                    Menu::Splats,
                    "Soften View-Dependent Color, not in a job",
                ),
                item(
                    "ask-app",
                    "Ask the App",
                    Menu::View,
                    "Asks for a layer, a tool, a camera move, a transform and a notice",
                ),
                item(
                    "heard",
                    "Events Heard",
                    Menu::View,
                    "Says what the plugin heard happen",
                ),
                item(
                    "describe-job",
                    "Describe the Scene in a Job",
                    Menu::View,
                    "Describe the Scene, from a job's copy of the document",
                ),
                item(
                    "soften-without",
                    "Soften Without SH",
                    Menu::Splats,
                    "Soften View-Dependent Color in a job that didn't ask for the higher SH",
                ),
            ]);
        }
        items
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<Vec<Action>, String> {
        match id.as_str() {
            "faint" => Ok(select_faint(doc)),
            "delete-faint" => edits::delete_faint(doc),
            "grey" => edits::grey_out(doc),
            "axes" => edits::add_axes(),
            "describe" => Ok(scene::describe(doc)),
            "hide-others" => scene::hide_others(doc),
            "show-hidden" => scene::show_hidden(doc),
            "ask-app" if cfg!(feature = "misbehave") => scene::ask_app(),
            "heard" if cfg!(feature = "misbehave") => Ok(scene::heard()),
            "describe-job" if cfg!(feature = "misbehave") => {
                start_job("Describe the Scene", "describe", &[], PLAIN)?;
                Ok(Vec::new())
            }
            // A job, for large selections: it has to ask for the higher SH
            // to read them. What it can't do is said now, not when it ends.
            "soften" => {
                if doc.sh_rest_count() == 0 {
                    return Err("the splats have no view-dependent color".into());
                }
                if doc.selected_count() == 0 {
                    return Err("nothing selected".into());
                }
                let options = JobOptions { sh_rest: true };
                start_job("Soften View-Dependent Color", "soften", &[], options)?;
                Ok(Vec::new())
            }
            "soften-here" if cfg!(feature = "misbehave") => edits::soften(doc),
            "soften-without" if cfg!(feature = "misbehave") => {
                start_job("Soften View-Dependent Color", "soften", &[], PLAIN)?;
                Ok(Vec::new())
            }
            "bad-edit" if cfg!(feature = "misbehave") => edits::bad_edit(),
            "delete-select" if cfg!(feature = "misbehave") => edits::delete_then_select(),
            "layer-edits" if cfg!(feature = "misbehave") => edits::layer_edits(),
            "merge-two" if cfg!(feature = "misbehave") => edits::merge_two(doc),
            "count-brighter" if cfg!(feature = "misbehave") => misbehave::count_brighter(),
            "paint-bend" if cfg!(feature = "misbehave") => edits::paint_and_bend(doc),
            "brighter" => select_brighter(doc),
            // A job, for large clouds, that ends in GPU work.
            "brightest" => {
                start_job("Select Brightest 10%", "brightest", &[], PLAIN)?;
                Ok(Vec::new())
            }
            "by-opacity" => Ok(toggle_colors()),
            "loop" if cfg!(feature = "misbehave") => loop {
                std::hint::black_box(());
            },
            "panic" if cfg!(feature = "misbehave") => panic!("on purpose"),
            "hog" if cfg!(feature = "misbehave") => {
                let hog = vec![1u8; 3 << 29];
                Ok(vec![Action::Status(format!("{}", hog.len()))])
            }
            "endless" | "gpu" if cfg!(feature = "misbehave") => {
                start_job(&id, &id, &[], PLAIN)?;
                Ok(Vec::new())
            }
            _ => Err(format!("no menu item {id}")),
        }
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
            "filter" => filter_view(doc),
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
            "filter" => filter_update(event, doc),
            "isolated" => isolated::update(event),
            "brightness" => brightness::update(event),
            "layers" => layers::update(event, doc),
            "widgets" if cfg!(feature = "misbehave") => misbehave::update(event),
            "views" if cfg!(feature = "misbehave") => Ok(Vec::new()),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn overlay(panel: String, doc: &Document) -> Vec<Shape> {
        filter_overlay(&panel, doc)
    }

    fn save_settings(panel: String) -> Option<String> {
        (panel == "filter").then(save_filter)
    }

    fn load_settings(panel: String, saved: String) {
        if panel == "filter" {
            load_filter(&saved);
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
        isolated::run_job(job, input, doc, progress)
    }

    fn on_events(events: Vec<AppEvent>) {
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

fn filter_view(doc: &Document) -> Vec<Widget> {
    let mut filter = FILTER.lock().unwrap();
    let (revision, threshold) = (doc.revision(), filter.threshold);
    let mut fresh = filter
        .count
        .as_ref()
        .is_some_and(|c| c.revision == revision && c.threshold == threshold);
    // `view` has to be quick (50 ms), and counting takes about 9 ms per
    // million splats: here only for smaller clouds, else in `update` when
    // the slider is let go or Count is clicked (5 s).
    if !fresh && !filter.dragging && doc.splat_count() <= COUNT_IN_VIEW {
        filter.count = Some(count_below(doc, threshold, revision));
        fresh = true;
    }
    let count = filter.count.as_ref().map_or("Not counted".into(), |c| {
        format!(
            "{} of {} splats below",
            thousands(c.below),
            thousands(c.selectable)
        )
    });
    let mut widgets = vec![
        hint(
            widget(
                "threshold",
                "Opacity",
                WidgetKind::Slider(Slider {
                    value: filter.threshold,
                    min: 0.001,
                    max: 1.0,
                    logarithmic: true,
                }),
            ),
            "Splats less opaque than this count",
        ),
        widget("count-row", "", WidgetKind::Row),
        Widget {
            // Greyed out while it's out of date.
            enabled: fresh,
            ..widget("count", &count, WidgetKind::Text)
        },
    ];
    if !fresh && !filter.dragging {
        widgets.push(widget("recount", "Count", WidgetKind::Button));
    }
    widgets.extend([
        widget("", "", WidgetKind::End),
        widget("row", "", WidgetKind::Row),
        widget(
            "mode",
            "",
            WidgetKind::Choice(Choice {
                options: MODES.iter().map(|(name, _)| name.to_string()).collect(),
                selected: filter.mode,
            }),
        ),
        hint(
            widget("select", "Select", WidgetKind::Button),
            "Selects the splats below, combined with the selection as the mode says",
        ),
        widget("", "", WidgetKind::End),
        widget("preview-group", "Preview", WidgetKind::Collapsing(true)),
        hint(
            widget("preview", "Show", WidgetKind::Checkbox(filter.preview)),
            "Draws the splats below in the color, while the slider moves",
        ),
        widget("color", "Color", WidgetKind::Color(filter.color)),
        widget("", "", WidgetKind::End),
    ]);
    // From the last count, while the document is the same: the histogram
    // doesn't depend on the threshold, and the map is greyed out while
    // it's out of date. Sent again with every view; the app uploads the
    // map only when it changes.
    if let Some(c) = filter.count.as_ref().filter(|c| c.revision == revision) {
        widgets.push(hint(
            histogram(&c.histogram, filter.threshold),
            "How many splats are how opaque, and the threshold",
        ));
        // None when no splat is below.
        if !c.map.is_empty() {
            let map = Image {
                width: MAP as u32,
                height: MAP as u32,
                pixels: c.map.clone(),
                size: (96.0, 96.0),
            };
            widgets.push(Widget {
                enabled: fresh,
                ..hint(
                    widget("map", "Where the splats below are", WidgetKind::Image(map)),
                    "The splats below seen from above, in the box around them",
                )
            });
        }
    }
    widgets
}

/// The histogram's bars as a stepped line, and the threshold as an
/// upright one, over log10 opacity.
fn histogram(bars: &[u32; BARS], threshold: f64) -> Widget {
    let x = |k: usize| -3.0 + 3.0 * k as f64 / BARS as f64;
    let steps = bars.iter().enumerate().flat_map(|(k, &n)| {
        let n = f64::from(n);
        [(x(k), n), (x(k + 1), n)]
    });
    let top = bars.iter().copied().max().unwrap_or(0).max(1);
    let at = threshold.log10();
    let plot = Plot {
        series: vec![
            Series {
                name: "Splats".into(),
                color: (0.55, 0.7, 1.0),
                points: steps.collect(),
            },
            Series {
                name: "Threshold".into(),
                color: (1.0, 0.6, 0.2),
                points: vec![(at, 0.0), (at, f64::from(top))],
            },
        ],
        x_label: "log10 opacity".into(),
        y_label: "splats".into(),
        height: 100.0,
    };
    widget("histogram", "", WidgetKind::Plot(plot))
}

fn filter_update(event: Event, doc: &Document) -> Result<Vec<Action>, String> {
    let mut filter = FILTER.lock().unwrap();
    let preview_changed = match (event.id.as_str(), event.value) {
        ("threshold", Value::Number(v)) => {
            filter.threshold = v.clamp(0.001, 1.0);
            filter.dragging = !event.done;
            if event.done {
                filter.count = Some(count_below(doc, filter.threshold, doc.revision()));
            }
            true
        }
        ("recount", Value::Clicked) => {
            filter.count = Some(count_below(doc, filter.threshold, doc.revision()));
            false
        }
        ("mode", Value::Picked(k)) => {
            filter.mode = k.min(MODES.len() as u32 - 1);
            false
        }
        ("preview", Value::Toggled(on)) => {
            filter.preview = on;
            // Off draws the splats as they are again.
            return Ok(vec![Action::SetSplatColors(filter.preview_colors())]);
        }
        ("color", Value::Color(color)) => {
            filter.color = color;
            true
        }
        ("select", Value::Clicked) => return Ok(filter.select(doc)),
        (id, _) => return Err(format!("no widget {id}")),
    };
    // Recolored on every event, even mid-drag: cheap, since the GPU
    // does it.
    Ok(match filter.preview_colors() {
        Some(colors) if preview_changed => vec![Action::SetSplatColors(Some(colors))],
        _ => Vec::new(),
    })
}

/// While previewing, a box around the splats below, in the preview's
/// color. It comes from the last count, so it shows only while that's up
/// to date.
fn filter_overlay(panel: &str, doc: &Document) -> Vec<Shape> {
    let filter = FILTER.lock().unwrap();
    let Some(count) = &filter.count else {
        return Vec::new();
    };
    let fresh = count.revision == doc.revision() && count.threshold == filter.threshold;
    let (Some((lo, hi)), true) = (count.bounds, panel == "filter" && filter.preview && fresh)
    else {
        return Vec::new();
    };
    let (r, g, b) = filter.color;
    box_edges(lo, hi)
        .map(|(from, to)| {
            Shape::Line(Line {
                a: from,
                b: to,
                width: 2.0,
                color: (r, g, b, 1.0),
            })
        })
        .collect()
}

/// The Opacity Filter's settings: a line of numbers, with a version first
/// so a later version of the plugin can still read it.
fn save_filter() -> String {
    let f = FILTER.lock().unwrap();
    let (r, g, b) = f.color;
    let preview = f.preview as u8;
    format!("1 {} {} {preview} {r} {g} {b}", f.threshold, f.mode)
}

fn load_filter(saved: &str) {
    let numbers: Vec<f64> = saved
        .split_whitespace()
        .map_while(|n| n.parse().ok())
        .collect();
    let [1.0, threshold, mode, preview, r, g, b] = numbers[..] else {
        return log("settings not understood");
    };
    let mut f = FILTER.lock().unwrap();
    f.threshold = threshold.clamp(0.001, 1.0);
    f.mode = (mode as u32).min(MODES.len() as u32 - 1);
    f.preview = preview != 0.0;
    f.color = (r as f32, g as f32, b as f32);
}

impl Filter {
    /// The preview's colors, if it's on.
    fn preview_colors(&self) -> Option<Shader> {
        let (r, g, b) = self.color;
        self.preview.then(|| Shader {
            source: BELOW.into(),
            params: vec![(self.threshold as f32, 0.0, 0.0, 0.0), (r, g, b, 1.0)],
        })
    }

    /// One undoable selection of the splats below.
    fn select(&self, doc: &Document) -> Vec<Action> {
        let mut below = Vec::new();
        for_each_below(doc, self.threshold, |i| below.push(i));
        let (_, mode) = MODES[self.mode as usize];
        vec![
            Action::Status(format!("{} splats below", thousands(below.len() as u32))),
            Action::Select((below, mode, "Select by Opacity".into())),
        ]
    }
}

/// An opacity before the sigmoid, as stored: comparing stored opacities
/// with the logit of a threshold, worked out once, saves a sigmoid per
/// splat.
fn logit(opacity: f64) -> f32 {
    let opacity = opacity.clamp(1e-6, 1.0 - 1e-6);
    (opacity / (1.0 - opacity)).ln() as f32
}

/// Calls `f` with each selectable splat (its index and stored opacity),
/// and whether it's less opaque than `threshold`.
fn for_each_selectable(doc: &Document, threshold: f64, mut f: impl FnMut(u32, f32, bool)) {
    let logit = logit(threshold);
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        let can = doc.selectable(start, count);
        for (k, (&o, &s)) in opacities.iter().zip(&can).enumerate() {
            if s {
                f(start + k as u32, o, o < logit);
            }
        }
    }
}

/// Calls `f` with each selectable splat less opaque than `threshold`.
fn for_each_below(doc: &Document, threshold: f64, mut f: impl FnMut(u32)) {
    for_each_selectable(doc, threshold, |i, _, below| {
        if below {
            f(i)
        }
    });
}

fn count_below(doc: &Document, threshold: f64, revision: u64) -> Count {
    // The bars' edges as stored opacities, so finding a splat's bar is a
    // few comparisons.
    let edges: Vec<f32> = (1..BARS)
        .map(|k| logit(10f64.powf(-3.0 + 3.0 * k as f64 / BARS as f64)))
        .collect();
    let (mut below, mut selectable, mut histogram) = (Vec::new(), 0, [0; BARS]);
    for_each_selectable(doc, threshold, |i, o, is_below| {
        selectable += 1;
        histogram[edges.partition_point(|&e| e <= o)] += 1;
        if is_below {
            below.push(i);
        }
    });
    // One read of the splats' positions for the box and the map: every
    // `step`th one is kept for the map, so it costs at most `MAP_SAMPLE`
    // positions' memory.
    let step = below.len().div_ceil(MAP_SAMPLE).max(1);
    let (mut bounds, mut sample) = (None, Vec::new());
    for_each_position(doc, &below, |k, p| {
        let (lo, hi) = bounds.get_or_insert((p, p));
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
        if k % step == 0 {
            sample.push(p);
        }
    });
    Count {
        revision,
        threshold,
        below: below.len() as u32,
        selectable,
        histogram,
        map: bounds.map_or_else(Vec::new, |b| map(&sample, b)),
        bounds,
    }
}

/// `positions` seen from above: how many fall on each pixel of a `MAP` by
/// `MAP` image of the box `(lo, hi)` (x across, z down), as white on
/// black, brighter where there are more.
fn map(positions: &[[f32; 3]], (lo, hi): ([f32; 3], [f32; 3])) -> Vec<u8> {
    let mut counts = vec![0u32; MAP * MAP];
    let cell = |v: f32, a: usize| {
        let f = (v - lo[a]) / (hi[a] - lo[a]).max(1e-6);
        ((f * MAP as f32) as usize).min(MAP - 1)
    };
    for p in positions {
        counts[cell(p[2], 2) * MAP + cell(p[0], 0)] += 1;
    }
    // Log-scaled, so a few splats still show next to many.
    let top = (*counts.iter().max().unwrap_or(&0) as f32)
        .ln_1p()
        .max(1e-6);
    counts
        .iter()
        .flat_map(|&n| {
            let v = (255.0 * (n as f32).ln_1p() / top) as u8;
            [v, v, v, 255]
        })
        .collect()
}

/// Calls `f` with the place in `indices` and the scene position of each
/// of splats `indices` (in order), reading positions only for the chunks
/// they're in.
fn for_each_position(doc: &Document, indices: &[u32], mut f: impl FnMut(usize, [f32; 3])) {
    let mut chunk = (u32::MAX, Vec::new());
    for (n, &i) in indices.iter().enumerate() {
        let start = i / CHUNK * CHUNK;
        if chunk.0 != start {
            chunk = (start, doc.world_positions(start, CHUNK));
        }
        let k = (i - start) as usize * 3;
        f(n, [chunk.1[k], chunk.1[k + 1], chunk.1[k + 2]]);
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

/// The selectable splats less opaque than `FAINT`.
fn faint(doc: &Document) -> Vec<u32> {
    let mut faint = Vec::new();
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        let selectable = doc.selectable(start, count);
        for (k, (&o, &s)) in opacities.iter().zip(&selectable).enumerate() {
            // Stored before the sigmoid.
            if s && 1.0 / (1.0 + (-o).exp()) < FAINT {
                faint.push(start + k as u32);
            }
        }
    }
    faint
}

fn select_faint(doc: &Document) -> Vec<Action> {
    let faint = faint(doc);
    log(&format!("{} faint splats", faint.len()));
    vec![
        Action::Status(format!("{} faint splats", faint.len())),
        Action::Select((faint, SelectionMode::Set, "Select Faint Splats".into())),
    ]
}

/// Works out the average brightness here, then lets the GPU compare each
/// splat with it.
fn select_brighter(doc: &Document) -> Result<Vec<Action>, String> {
    let (mut sum, mut n) = (0.0f64, 0u32);
    for (start, count) in chunks(doc.splat_count()) {
        for luma in brightness(doc, start, count) {
            sum += luma as f64;
            n += 1;
        }
    }
    if n == 0 {
        return Err("no splats to compare".into());
    }
    let average = (sum / n as f64) as f32;
    Ok(vec![select_above(average, "Select Brighter than Average")])
}

/// The brightness of the selectable splats among `count` from `start`, as
/// `BRIGHTER` works it out.
fn brightness(doc: &Document, start: u32, count: u32) -> Vec<f32> {
    let colors = doc.colors(start, count);
    let selectable = doc.selectable(start, count);
    let colors = colors.as_chunks::<3>().0.iter().zip(&selectable);
    colors
        .filter(|(_, s)| **s)
        .map(|(dc, _)| {
            let rgb = dc.iter().map(|&c| (0.5 + SH_C0 * c).clamp(0.0, 1.0));
            rgb.zip([0.2126, 0.7152, 0.0722]).map(|(c, w)| c * w).sum()
        })
        .collect()
}

/// A selection, on the GPU, of the splats brighter than `threshold`.
fn select_above(threshold: f32, label: &str) -> Action {
    let shader = Shader {
        source: BRIGHTER.into(),
        params: vec![(threshold, 0.0, 0.0, 0.0)],
    };
    Action::SelectByFilter((shader, SelectionMode::Set, label.into()))
}

/// The Select Brightest 10% job: finding how bright the brightest tenth
/// is takes every splat's brightness, held and partly sorted, too slow
/// for a menu item's call on a large cloud. The job hands back only that
/// threshold, in a GPU filter that the app runs once the job is done.
fn select_brightest(doc: &Document, progress: &Progress) -> Result<Vec<Action>, String> {
    let n = doc.splat_count();
    let mut lumas = Vec::with_capacity(n as usize);
    for (start, count) in chunks(n) {
        lumas.extend(brightness(doc, start, count));
        progress.report(0.8 * (start + count) as f32 / n as f32);
    }
    if lumas.is_empty() {
        return Err("no splats to compare".into());
    }
    let below = lumas.len() - lumas.len().div_ceil(10);
    // The dimmest splat kept, with the dimmer ones before it.
    let (dimmer, &mut dimmest, _) = lumas.select_nth_unstable_by(below, f32::total_cmp);
    // Halfway between it and the brightest left out, so that the GPU's
    // rounding (it holds colors as half floats) doesn't move splats across.
    let left_out = dimmer.iter().copied().fold(-1.0, f32::max);
    let threshold = (left_out + dimmest) / 2.0;
    progress.report(1.0);
    Ok(vec![
        Action::Status(format!("Brighter than {threshold:.3}")),
        select_above(threshold, "Select Brightest 10%"),
    ])
}

fn toggle_colors() -> Vec<Action> {
    let on = !BY_OPACITY_ON.fetch_xor(true, Ordering::Relaxed);
    let shader = on.then(|| Shader {
        source: BY_OPACITY.into(),
        params: Vec::new(),
    });
    vec![Action::SetSplatColors(shader)]
}

gausswerk_plugin::export!(Example);
// Who it is and why it wants its rights, read by the app before it runs.
gausswerk_plugin::manifest!("gausswerk.json");
