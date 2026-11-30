//! The Opacity Filter panel: a panel's widgets as data. A slider (whose
//! events say when it's let go, so the count waits for that), a choice, a
//! checkbox and a color, a histogram (`plot`) and a map seen from above
//! (`image`) that the panel works out from the document, a box drawn in
//! the scene around what it finds (`overlay`), a preview drawn on the GPU
//! (`set-splat-colors`) and settings the app keeps between sessions.

use std::sync::Mutex;

use gausswerk_plugin::Happened;
use gausswerk_plugin::prelude::*;

use crate::{CHUNK, box_edges, chunks, hint, thousands, widget};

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

pub fn view(doc: &Document) -> Vec<Widget> {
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
    // From the last count, kept until the next one: greyed out while it's
    // out of date rather than dropped, so they don't come and go as the
    // document changes (a cloud too large to count in `view` waits for
    // Count, and the count waits while the slider is dragged). The
    // histogram doesn't depend on the threshold, the map does. Sent again
    // with every view; the app uploads the map only when it changes.
    if let Some(c) = &filter.count {
        widgets.push(Widget {
            enabled: c.revision == revision,
            ..hint(
                histogram(&c.histogram, filter.threshold),
                "How many splats are how opaque, and the threshold",
            )
        });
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

pub fn update(event: Event, doc: &Document) -> Result<Vec<Action>, String> {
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
pub fn overlay(panel: &str, doc: &Document) -> Vec<Shape> {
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

/// Forgets the last count once another scene is opened or the scene is
/// closed: what's shown greyed out is this scene as it was, never another.
pub fn hear(events: &[AppEvent]) {
    let gone = |e: &AppEvent| matches!(e.happened(), Happened::Opened(_) | Happened::Closed);
    if events.iter().any(gone) {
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
