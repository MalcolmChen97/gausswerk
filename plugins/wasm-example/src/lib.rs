//! A sandboxed Gausswerk plugin: a WebAssembly component built from the
//! app's WIT file, loaded at run time from the plugins folder. It can only
//! read the document it's lent, and ask the app for actions and edits. It
//! adds three menu items and a panel (Opacity Filter), whose UI and shapes
//! in the scene it describes as data for the app to draw, and whose
//! settings the app keeps between sessions; a menu item whose job ends in
//! GPU work (Select Brightest 10%); menu items that edit splats
//! (`edits.rs`), one in a job that reads the higher SH; a file format
//! (point lists, `points.rs`); a panel that runs a background job (Isolated
//! Splats, `isolated.rs`); and two viewport tools (Erase Brush and Band
//! Select, `tools.rs`), the Erase Brush's options kept between sessions
//! and sized with [ and ].
//!
//! Build it with
//! `cargo build --release --target wasm32-wasip2` (in this folder), and
//! copy `target/wasm32-wasip2/release/gw_wasm_example.wasm` into a plugins
//! folder (see `docs/plugins.md`, "Sandboxed plugins").

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

// Generates the Rust side of the WIT world: the imported `host` functions
// and `document` resource, the shared types, and a `Guest` trait for each
// set of exports (the world's own, and the `panels` interface's), which
// `export!` below wires up to `Example`.
wit_bindgen::generate!({
    path: "../../crates/gw-plugin-wasm/wit",
    world: "full-plugin",
});

// `Action`, `Document` and `MenuItem` are in scope already: the world
// `use`s them.
use exports::gausswerk::plugin::overlays::{self, Line, Shape};
use exports::gausswerk::plugin::panels::{
    self, Category, Choice, Event, PanelInfo, Slider, Value, Widget, WidgetKind,
};
use exports::gausswerk::plugin::settings;
use gausswerk::plugin::editing::{StateChange, change_states};
use gausswerk::plugin::host::log;
use gausswerk::plugin::job_control::{JobOptions, Progress, start_job, start_job_with};
use gausswerk::plugin::types::{Menu, SelectionMode, Shader};

mod edits;
mod isolated;
mod points;
mod tools;

/// Splats read from the host per call: large enough that calls are few,
/// small enough that a chunk is a few hundred kB.
const CHUNK: u32 = 1 << 16;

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

/// How often the Views panel was asked for its widgets.
static VIEWS: AtomicU32 = AtomicU32::new(0);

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

#[derive(Clone, Copy)]
struct Count {
    revision: u64,
    threshold: f64,
    below: u32,
    selectable: u32,
    /// The box around the splats below, in the scene: lowest and highest
    /// corner.
    bounds: Option<([f32; 3], [f32; 3])>,
}

struct Example;

impl Guest for Example {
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
                    "soften-here",
                    "Soften Here",
                    Menu::Splats,
                    "Soften View-Dependent Color, not in a job",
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
                start_job_with("Soften View-Dependent Color", "soften", &[], options)?;
                Ok(Vec::new())
            }
            "soften-here" if cfg!(feature = "misbehave") => edits::soften(doc),
            "soften-without" if cfg!(feature = "misbehave") => {
                start_job("Soften View-Dependent Color", "soften", &[])?;
                Ok(Vec::new())
            }
            "bad-edit" if cfg!(feature = "misbehave") => edits::bad_edit(),
            "delete-select" if cfg!(feature = "misbehave") => edits::delete_then_select(),
            "brighter" => select_brighter(doc),
            // A job, for large clouds, that ends in GPU work.
            "brightest" => {
                start_job("Select Brightest 10%", "brightest", &[])?;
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
                start_job(&id, &id, &[])?;
                Ok(Vec::new())
            }
            _ => Err(format!("no menu item {id}")),
        }
    }
}

impl panels::Guest for Example {
    fn panels() -> Vec<PanelInfo> {
        let panel = |id: &str, title: &str| PanelInfo {
            id: id.into(),
            title: title.into(),
            category: Category::Edit,
        };
        let mut panels = vec![
            panel("filter", "Opacity Filter"),
            panel("isolated", "Isolated Splats"),
        ];
        if cfg!(feature = "misbehave") {
            panels.extend([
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
            // How often the host asks: it should keep the last view until
            // something changes. And a job and an edit asked for at the
            // wrong time.
            "views" if cfg!(feature = "misbehave") => {
                let n = VIEWS.fetch_add(1, Ordering::Relaxed) + 1;
                let job = start_job("Job", "endless", &[]).err().unwrap_or_default();
                let edit = change_states(&[1], StateChange::Delete, "Delete")
                    .err()
                    .unwrap_or_default();
                vec![
                    widget("count", &format!("Viewed {n} times"), WidgetKind::Text),
                    widget("again", "Again", WidgetKind::Button),
                    widget("job", &job, WidgetKind::Text),
                    widget("edit", &edit, WidgetKind::Text),
                ]
            }
            "slow" if cfg!(feature = "misbehave") => loop {
                std::hint::black_box(());
            },
            "unclosed" if cfg!(feature = "misbehave") => vec![widget("row", "", WidgetKind::Row)],
            _ => Vec::new(),
        }
    }

    fn update(panel: String, event: Event, doc: &Document) -> Result<Vec<Action>, String> {
        match panel.as_str() {
            "filter" => filter_update(event, doc),
            "isolated" => isolated::update(event),
            "views" if cfg!(feature = "misbehave") => Ok(Vec::new()),
            _ => Err(format!("no panel {panel}")),
        }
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
        .is_some_and(|c| c.revision == revision && c.threshold == threshold);
    // `view` has to be quick (50 ms), and counting takes about 9 ms per
    // million splats: here only for smaller clouds, else in `update` when
    // the slider is let go or Count is clicked (5 s).
    if !fresh && !filter.dragging && doc.splat_count() <= COUNT_IN_VIEW {
        filter.count = Some(count_below(doc, threshold, revision));
        fresh = true;
    }
    let count = filter.count.map_or("Not counted".into(), |c| {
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
    widgets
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

impl overlays::Guest for Example {
    /// While previewing, a box around the splats below, in the preview's
    /// color. It comes from the last count, so it shows only while that's
    /// up to date.
    fn overlay(panel: String, doc: &Document) -> Vec<Shape> {
        let filter = FILTER.lock().unwrap();
        let Some(count) = filter.count else {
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
}

impl settings::Guest for Example {
    // A line of numbers, with a version first so a later version of the
    // plugin can still read it.
    fn save_settings(panel: String) -> Option<String> {
        let f = FILTER.lock().unwrap();
        let (r, g, b) = f.color;
        (panel == "filter").then(|| {
            let preview = f.preview as u8;
            format!("1 {} {} {preview} {r} {g} {b}", f.threshold, f.mode)
        })
    }

    fn load_settings(panel: String, saved: String) {
        let numbers: Vec<f64> = saved
            .split_whitespace()
            .map_while(|n| n.parse().ok())
            .collect();
        let [1.0, threshold, mode, preview, r, g, b] = numbers[..] else {
            return log("settings not understood");
        };
        if panel == "filter" {
            let mut f = FILTER.lock().unwrap();
            f.threshold = threshold.clamp(0.001, 1.0);
            f.mode = (mode as u32).min(MODES.len() as u32 - 1);
            f.preview = preview != 0.0;
            f.color = (r as f32, g as f32, b as f32);
        }
    }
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

/// Calls `f` with each selectable splat less opaque than `threshold`.
fn for_each_below(doc: &Document, threshold: f64, mut f: impl FnMut(u32)) -> u32 {
    // Compared before the sigmoid, as stored: logit(threshold), worked out
    // once, rather than a sigmoid per splat.
    let threshold = threshold.clamp(1e-6, 1.0 - 1e-6);
    let logit = (threshold / (1.0 - threshold)).ln() as f32;
    let mut selectable = 0;
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        let can = doc.selectable(start, count);
        for (k, (&o, &s)) in opacities.iter().zip(&can).enumerate() {
            selectable += s as u32;
            if s && o < logit {
                f(start + k as u32);
            }
        }
    }
    selectable
}

fn count_below(doc: &Document, threshold: f64, revision: u64) -> Count {
    let mut below = Vec::new();
    let selectable = for_each_below(doc, threshold, |i| below.push(i));
    Count {
        revision,
        threshold,
        below: below.len() as u32,
        selectable,
        bounds: bounds(doc, &below),
    }
}

/// The box around splats `indices` (in order) in the scene, reading
/// positions only for the chunks they're in.
fn bounds(doc: &Document, indices: &[u32]) -> Option<([f32; 3], [f32; 3])> {
    let mut bounds: Option<([f32; 3], [f32; 3])> = None;
    let mut chunk = (u32::MAX, Vec::new());
    for &i in indices {
        let start = i / CHUNK * CHUNK;
        if chunk.0 != start {
            chunk = (start, doc.world_positions(start, CHUNK));
        }
        let k = (i - start) as usize * 3;
        let p = [chunk.1[k], chunk.1[k + 1], chunk.1[k + 2]];
        let (lo, hi) = bounds.get_or_insert((p, p));
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    bounds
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

/// Splats `0..n` in chunks: `(start, count)`.
fn chunks(n: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..n)
        .step_by(CHUNK as usize)
        .map(move |s| (s, CHUNK.min(n - s)))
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

export!(Example);
