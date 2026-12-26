//! The Opacity Filter, a command: a panel whose main action (`action`,
//! `run`) the app draws at its bottom, under the widgets its view draws
//! with the `ui` it's lent. A slider (whose events say when it's let go, so
//! the count waits for that), a choice, a checkbox and a color, a histogram
//! (`plot`), on which the threshold is dragged too (`set-hears-pointer`), and
//! a map seen from above (a `picture`, made once per count and kept), both
//! worked out from the document, a box drawn in the scene
//! around what it finds with its count beside it on the screen
//! (`overlay`), a preview drawn on the GPU (`show-splat-colors`) and
//! settings the app keeps between sessions.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;

use crate::{CHUNK, box_edges, chunks, thousands};

const BELOW: &str = "
fn color(i: u32) -> vec4<f32> {
    if splat_opacity(i) < param(0u).x {
        return vec4<f32>(param(1u).xyz, 1.0);
    }
    return vec4<f32>(0.0);
}
";

/// The Opacity Filter panel's state. The app only ever sees it through
/// `view`: the panel is drawn from it, and events change it. (A `Mutex`
/// because statics must be safe to share between threads, though a
/// component has only one; it never waits.)
static FILTER: Mutex<Filter> = Mutex::new(Filter {
    threshold: THRESHOLD,
    mode: 0,
    preview: false,
    color: (1.0, 0.15, 0.1),
    dragging: false,
    count: None,
});

/// The threshold until the user sets one, which ↺ puts back.
const THRESHOLD: f64 = 0.1;

/// Up to how many splats `view` counts (about 18 ms).
const COUNT_IN_VIEW: u32 = 2_000_000;

/// The histogram's bars, evenly spread over log10 opacity from -3 to 0.
const BARS: usize = 24;

/// The map's pixels a side.
const MAP: usize = 48;

/// At most how many splats the map is made from: a sample of a larger
/// count shows the same.
const MAP_SAMPLE: usize = 1 << 16;

/// The ways to combine with the selection: a name, what it does, the mode.
const MODES: [(&str, &str, SelectionMode); 3] = [
    ("Set", "Selects the splats below alone.", SelectionMode::Set),
    ("Add", "Adds them to the selection.", SelectionMode::Add),
    (
        "Subtract",
        "Takes them out of the selection.",
        SelectionMode::Subtract,
    ),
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
    /// `MAP` pixels, brighter where more of them are: made when counted
    /// and kept in the app, so a view only names it. None when no splat
    /// is below.
    map: Option<Picture>,
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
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
        filter.count = Some(count_below(doc, threshold, revision)?);
        fresh = true;
    }
    let count = filter.count.as_ref().map_or("Not counted".into(), |c| {
        format!(
            "{} of {} splats below",
            thousands(c.below),
            thousands(c.selectable)
        )
    });
    let slider = ui.slider("threshold", "Opacity", filter.threshold, 0.001, 1.0);
    slider.set_logarithmic(true)?;
    slider.set_decimals(3)?;
    slider.set_hint("Splats less opaque than this count.");
    if filter.threshold != THRESHOLD {
        slider.set_reset(&THRESHOLD.to_string())?;
    }
    ui.begin_row();
    // Greyed out while it's out of date.
    ui.text(&count).set_enabled(fresh);
    if !fresh && !filter.dragging {
        ui.button("recount", "Count");
    }
    ui.end();
    let all = |c: &Count| c.below > 0 && c.below == c.selectable;
    if fresh && filter.count.as_ref().is_some_and(all) {
        ui.warning("Every splat is less opaque than this.");
    }
    let modes = MODES.map(|(name, ..)| name.to_owned());
    let mode = ui.choice("mode", "Selection", &modes, filter.mode);
    mode.set_option_hints(&MODES.map(|(_, does, _)| does.to_owned()))?;
    if filter.mode != 0 {
        mode.set_reset(MODES[0].0)?;
    }
    ui.begin_collapsing("preview-group", "Preview", true);
    let show = ui.checkbox("preview", "Show", filter.preview);
    show.set_hint("Draws the splats below in the color, while the slider moves.");
    ui.begin_indented();
    ui.begin_together(filter.preview, "What Show draws them in: turn it on first.");
    ui.color("color", "Color", filter.color);
    ui.end();
    ui.end();
    ui.end();
    // From the last count, kept until the next one: greyed out while it's
    // out of date rather than dropped, so they don't come and go as the
    // document changes (a cloud too large to count in `view` waits for
    // Count, and the count waits while the slider is dragged). The
    // histogram doesn't depend on the threshold, the map does.
    if let Some(c) = &filter.count {
        let plot = histogram(ui, &c.histogram, filter.threshold)?;
        plot.set_enabled(c.revision == revision);
        plot.set_hint("How many splats are how opaque. Drag to set the threshold.");
        if let Some(picture) = &c.map {
            let map = ui.image("map", "Where the splats below are", picture, 96.0, 96.0);
            map.set_enabled(fresh);
            map.set_hint("The splats below seen from above, in the box around them.");
        }
    }
    Ok(())
}

/// The command's main action: the app draws its button, with why it can't
/// run or what it would select. It takes what `view`, asked first, counted:
/// not known yet (a large cloud, a drag), the button works, saying nothing.
pub fn action(action: &CommandAction, doc: &Document) {
    let filter = FILTER.lock().unwrap();
    action.set_label("Select");
    action.set_hint("Selects the splats below, combined with the selection as Selection says.");
    let fresh = |c: &&Count| c.revision == doc.revision() && c.threshold == filter.threshold;
    match filter.count.as_ref().filter(fresh) {
        Some(c) if c.below == 0 => action.set_why_not("No splat is less opaque than this."),
        Some(c) => action.set_outcome(&format!("{} splats", thousands(c.below))),
        None => {}
    }
}

/// Selects the splats below, as one undo step: Update undoes it and calls
/// this again with the settings as they are then.
pub fn run(doc: &Document) -> Result<(), String> {
    FILTER.lock().unwrap().select(doc)
}

/// The histogram's bars as a stepped line, and the threshold as an
/// upright one, over log10 opacity.
fn histogram(ui: &Ui, bars: &[u32; BARS], threshold: f64) -> Result<Widget, String> {
    let x = |k: usize| -3.0 + 3.0 * k as f64 / BARS as f64;
    let steps: Vec<(f64, f64)> = (bars.iter().enumerate())
        .flat_map(|(k, &n)| {
            let n = f64::from(n);
            [(x(k), n), (x(k + 1), n)]
        })
        .collect();
    let top = bars.iter().copied().max().unwrap_or(0).max(1);
    let at = threshold.log10();
    let plot = ui.plot("histogram", "");
    plot.add_series("Splats", &steps, Some((0.55, 0.7, 1.0)))?;
    let line = [(at, 0.0), (at, f64::from(top))];
    plot.add_series("Threshold", &line, Some((1.0, 0.6, 0.2)))?;
    plot.set_axes("log10 opacity", "splats")?;
    plot.set_height(100.0)?;
    plot.set_hears_pointer()?;
    Ok(plot)
}

pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let mut filter = FILTER.lock().unwrap();
    let id = event.id();
    let preview_changed = match id.as_str() {
        "threshold" | "histogram" => {
            // The histogram's x is log10 opacity.
            let dragged = event.at().map(|(x, _)| 10f64.powf(x));
            filter.threshold = match event.reset() {
                true => THRESHOLD,
                false => (event.number().or(dragged))
                    .ok_or("not a number")?
                    .clamp(0.001, 1.0),
            };
            filter.dragging = !event.done();
            if event.done() {
                filter.count = Some(count_below(doc, filter.threshold, doc.revision())?);
            }
            true
        }
        "recount" => {
            filter.count = Some(count_below(doc, filter.threshold, doc.revision())?);
            false
        }
        "mode" => {
            filter.mode = match event.reset() {
                true => 0,
                false => event
                    .picked()
                    .ok_or("not a pick")?
                    .min(MODES.len() as u32 - 1),
            };
            false
        }
        "preview" => {
            filter.preview = event.on().ok_or("not a toggle")?;
            // Off draws the splats as they are again.
            return filter.show_preview();
        }
        "color" => {
            filter.color = event.color().ok_or("not a color")?;
            true
        }
        _ => return Err(format!("no widget {id}")),
    };
    // Recolored on every event, even mid-drag: cheap, since the GPU
    // does it.
    if preview_changed && filter.preview {
        filter.show_preview()?;
    }
    Ok(())
}

/// While previewing, a box around the splats below, in the preview's
/// color, and how many they are beside its top corner on the screen. It
/// comes from the last count, so it shows only while that's up to date.
pub fn overlay(camera: &Camera, painter: &Painter, doc: &Document) -> Result<(), String> {
    let filter = FILTER.lock().unwrap();
    let Some(count) = &filter.count else {
        return Ok(());
    };
    let fresh = count.revision == doc.revision() && count.threshold == filter.threshold;
    let (Some((lo, hi)), true) = (count.bounds, filter.preview && fresh) else {
        return Ok(());
    };
    let (r, g, b) = filter.color;
    for (from, to) in box_edges(lo, hi) {
        let edge = painter.scene_line(from, to);
        edge.set_width(2.0)?;
        edge.set_color((r, g, b, 1.0));
    }
    if let Some((x, y)) = to_pixel(camera, (hi[0], hi[1], hi[2])) {
        let label = painter.text((x + 6.0, y - 18.0), &thousands(count.below));
        label.set_color((r, g, b, 1.0));
    }
    Ok(())
}

/// Forgets the last count once another scene is opened or the scene is
/// closed: what's shown greyed out is this scene as it was, never another.
pub fn hear(happened: &Happened) {
    if matches!(happened, Happened::Opened(_) | Happened::Closed) {
        FILTER.lock().unwrap().count = None;
    }
}

/// The Opacity Filter's settings: a line of numbers, with a version first
/// so a later version of the plugin can still read it.
pub fn save() -> String {
    let f = FILTER.lock().unwrap();
    let (r, g, b) = f.color;
    let preview = f.preview as u8;
    format!("1 {} {} {preview} {r} {g} {b}", f.threshold, f.mode)
}

pub fn load(saved: &str) {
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
    /// Draws the splats below in the preview's color while it's on, or
    /// as they are when it's off.
    fn show_preview(&self) -> Result<(), String> {
        if !self.preview {
            return app_control::clear_splat_colors();
        }
        let (r, g, b) = self.color;
        let shader = Shader::new(BELOW);
        shader.set_params(&[(self.threshold as f32, 0.0, 0.0, 0.0), (r, g, b, 1.0)])?;
        app_control::show_splat_colors(&shader)
    }

    /// One undoable selection of the splats below.
    fn select(&self, doc: &Document) -> Result<(), String> {
        let mut below = Vec::new();
        for_each_below(doc, self.threshold, |i| below.push(i));
        let (.., mode) = MODES[self.mode as usize];
        app_control::status(&format!("{} splats below", thousands(below.len() as u32)))?;
        selecting::select(&SplatSet::Indices(below), mode, "Select by Opacity")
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
        for (k, (&o, s)) in opacities.iter().zip(bits(&can)).enumerate() {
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

fn count_below(doc: &Document, threshold: f64, revision: u64) -> Result<Count, String> {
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
    let map = match bounds {
        Some(b) => Some(make_picture(MAP as u32, MAP as u32, &map(&sample, b))?),
        None => None,
    };
    Ok(Count {
        revision,
        threshold,
        below: below.len() as u32,
        selectable,
        histogram,
        map,
        bounds,
    })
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
