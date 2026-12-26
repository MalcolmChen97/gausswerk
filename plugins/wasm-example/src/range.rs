//! The Select by Range panel: a measure of each splat (its hue, say) as a
//! histogram, on which the user drags the range to select (`ui.histogram`,
//! `event.range`). The app moves the range under the pointer; the panel hears
//! where it went, and has the GPU find the splats it holds: shown while it's
//! dragged (`replace-preview`), and selected once it's let go
//! (`replace-step`), one undo step however often it's changed. The range can
//! be typed in too, beside each other in a row that goes on below where the
//! panel is narrow (`begin-wrapped-row`).
//!
//! The GPU measures the splats of every layer (`ask-values`), but a selection
//! lies in the active one, so the panel keeps each layer's values apart and
//! shows the active layer's. They're kept sorted: what a range or a bar holds
//! is then found by its ends, without looking at every splat at each move.
//!
//! A hue goes round, so its range may start at blue and end at red
//! (`set-wraps`). Sizes have a few splats much larger than the rest: the
//! histogram ends where nearly all do, and says how many are beyond
//! (`set-beyond`).
//!
//! The range is what's asked for, and stays as it is when the selection is
//! undone or made in another way. How many are selected is read from the
//! document, and said beside how many the range holds in a footer, which stays
//! in sight (`begin-footer`).

use std::collections::BTreeMap;
use std::sync::Mutex;

use gausswerk_plugin::editing::{replace_preview, replace_step};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::requests::ask_values;

use crate::brightness::LUMINANCE;
use crate::thousands;

const SELECT: &str = "Select by Range";

/// 0 to 360, or below 0 for a grey, which has none.
const HUE: &str = "
fn value(i: u32) -> f32 {
    let c = splat_color(i);
    let top = max(c.r, max(c.g, c.b));
    let chroma = top - min(c.r, min(c.g, c.b));
    if chroma < 0.01 {
        return -1.0;
    }
    if top == c.r {
        return 60.0 * ((c.g - c.b) / chroma + select(0.0, 6.0, c.g < c.b));
    }
    if top == c.g {
        return 60.0 * ((c.b - c.r) / chroma + 2.0);
    }
    return 60.0 * ((c.r - c.g) / chroma + 4.0);
}
";

const SIZE: &str = "
fn value(i: u32) -> f32 {
    let c = splat_covariance(i);
    return sqrt(c[0][0] + c[1][1] + c[2][2]);
}
";

/// What splats can be selected by.
struct Measure {
    name: &'static str,
    shader: &'static str,
    /// The least and the most it can be; none for what has no limits.
    limits: Option<(f32, f32)>,
}

const MEASURES: [Measure; 3] = [
    Measure {
        name: "Hue",
        shader: HUE,
        limits: Some((0.0, 360.0)),
    },
    Measure {
        name: "Brightness",
        shader: LUMINANCE,
        limits: Some((0.0, 1.0)),
    },
    Measure {
        name: "Size",
        shader: SIZE,
        limits: None,
    },
];
const HUES: usize = 0;

const BARS: usize = 64;

/// Whether the range, `param(1)`, holds a splat's `value`: one the measure
/// gives, within `param(0)`.
const HOLDS: &str = "
fn keep(i: u32) -> bool {
    let v = value(i);
    let limits = param(0u);
    if v < limits.x || v > limits.y {
        return false;
    }
    let range = param(1u);
    var inside = v >= range.x && v <= range.y;
    if range.x > range.y {
        inside = v >= range.x || v <= range.y;
    }
    return inside != (range.z > 0.5);
}
";

/// Everything: no limit at either end.
const ALL: (f32, f32) = (f32::NEG_INFINITY, f32::INFINITY);

struct Range {
    /// Which of [`MEASURES`].
    of: usize,
    /// The id of the values asked of the GPU, until they have come.
    measuring: Option<u64>,
    /// How many splats the document had when they were measured.
    splats: u32,
    /// The values of each layer's splats, least first, by the layer's index:
    /// those that can be selected and have one.
    values: BTreeMap<u32, Vec<f32>>,
    /// The active layer, whose splats are shown and selected.
    layer: u32,
    /// As the histogram has it: fractions of its width.
    range: (f32, f32),
    inverted: bool,
    /// Whether they're added to the selection there was.
    adds: bool,
    /// Which selection the range makes again.
    key: u64,
}

static RANGE: Mutex<Range> = Mutex::new(Range {
    of: HUES,
    measuring: None,
    splats: 0,
    values: BTreeMap::new(),
    layer: 0,
    range: ALL,
    inverted: false,
    adds: false,
    key: 0,
});

/// How many of `sorted` are in the range from `start` to `end`: round, by way
/// of the least and the most, if it starts after its end.
fn inside(sorted: &[f32], (start, end): (f32, f32)) -> usize {
    let before = sorted.partition_point(|v| *v < start);
    let up_to = sorted.partition_point(|v| *v <= end);
    match start > end {
        true => up_to + sorted.len() - before,
        false => up_to - before,
    }
}

impl Range {
    /// Follows the active layer. The range starts anew in another one, and what's
    /// selected with it is another result; what was measured of a document
    /// with other splats is dropped.
    fn follow(&mut self, doc: &Document) {
        if self.splats != doc.splat_count() {
            self.values.clear();
        }
        let layer = doc.active_layer();
        if std::mem::replace(&mut self.layer, layer) != layer {
            self.range = ALL;
            self.key += 1;
        }
    }

    /// The active layer's values, least first: none if it isn't measured.
    fn sorted(&self) -> &[f32] {
        self.values.get(&self.layer).map_or(&[], Vec::as_slice)
    }

    /// The values at the histogram's edges.
    fn edges(&self) -> (f32, f32) {
        (MEASURES[self.of].limits).unwrap_or_else(|| most(self.sorted()))
    }

    /// Where `value` is on the histogram.
    fn place(&self, value: f32) -> f32 {
        let (lo, hi) = self.edges();
        (value - lo) / (hi - lo)
    }

    /// The value at `place`: past an edge, which is no limit, less or more than
    /// any has.
    fn value(&self, place: f32) -> f32 {
        let (lo, hi) = self.edges();
        match place {
            f32::NEG_INFINITY => f32::MIN,
            f32::INFINITY => f32::MAX,
            place => lo + place * (hi - lo),
        }
    }

    /// The range's ends as values.
    fn ends(&self) -> (f32, f32) {
        (self.value(self.range.0), self.value(self.range.1))
    }

    /// How many of `sorted` the range holds.
    fn held(&self, sorted: &[f32]) -> usize {
        let inside = inside(sorted, self.ends());
        match self.inverted {
            true => sorted.len() - inside,
            false => inside,
        }
    }

    /// The active layer's values in each bar, and those beyond the edges, below
    /// and above.
    fn bars(&self) -> (Vec<&[f32]>, (usize, usize)) {
        let (lo, hi) = self.edges();
        let mut rest = self.sorted();
        let mut take = |n: usize| {
            let (taken, left) = rest.split_at(n);
            rest = left;
            taken
        };
        let sorted = self.sorted();
        let below = sorted.partition_point(|v| *v < lo);
        let above = sorted.len() - sorted.partition_point(|v| *v <= hi);
        take(below);
        let mut start = below;
        let bars = (1..=BARS)
            .map(|k| {
                let end = match k {
                    // With those at the edge itself.
                    BARS => sorted.len() - above,
                    _ => {
                        let edge = lo + k as f32 / BARS as f32 * (hi - lo);
                        sorted.partition_point(|v| *v < edge)
                    }
                };
                take(end - std::mem::replace(&mut start, end))
            })
            .collect();
        (bars, (below, above))
    }

    /// Asks the GPU for every splat's value.
    fn measure(&mut self) -> Result<(), String> {
        let shader = Shader::new(MEASURES[self.of].shader);
        self.measuring = Some(ask_values(&shader)?);
        self.values.clear();
        self.range = ALL;
        Ok(())
    }

    /// Selects what the range holds now, or shows it while it's `dragged`. The
    /// GPU finds the splats, in the active layer as for any selection.
    fn select(&self, dragged: bool) -> Result<(), String> {
        let measure = &MEASURES[self.of];
        let filter = Shader::new(&format!("{}{HOLDS}", measure.shader));
        let (least, most) = measure.limits.unwrap_or((f32::MIN, f32::MAX));
        let (start, end) = self.ends();
        let inverted = f32::from(u8::from(self.inverted));
        filter.set_params(&[(least, most, 0.0, 0.0), (start, end, inverted, 0.0)])?;
        let mode = match self.adds {
            true => SelectionMode::Add,
            false => SelectionMode::Set,
        };
        let _step = match dragged {
            true => replace_preview(self.key)?,
            false => replace_step(self.key, SELECT)?,
        };
        selecting::select_by_filter(&filter, mode, SELECT)
    }
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let mut state = RANGE.lock().unwrap();
    state.follow(doc);
    ui.begin_row();
    let names = MEASURES.map(|measure| measure.name.to_owned());
    let of = ui.choice("of", "", &names, state.of as u32);
    of.set_option_headings(&[(0, "Color".into()), (2, "Shape".into())])?;
    ui.begin_at_end();
    let invert = ui.checkbox("invert", "Invert", state.inverted);
    invert.set_pressed()?;
    invert.set_hint("Selects what's outside the range.");
    ui.end();
    ui.end();

    histogram(ui, &state)?;
    if state.sorted().is_empty() {
        ui.button("measure", "Measure")
            .set_enabled(state.measuring.is_none());
        return Ok(());
    }

    ui.begin_wrapped_row();
    end(ui, &state, "from", state.range.0)?;
    ui.text("to").set_dim(true)?;
    end(ui, &state, "to", state.range.1)?;
    ui.end();
    let adds = ui.checkbox("adds", "Add", state.adds);
    adds.set_label_first()?;
    adds.set_hint("Adds them to the selection there was.");

    ui.begin_footer();
    ui.separator();
    let measured = state.sorted();
    let selected = thousands(doc.selected_count());
    ui.title("selected", &format!("{selected} selected"))
        .set_hint("Double-click to select every splat of the layer measured.");
    let held = thousands(state.held(measured) as u32);
    let measured = thousands(measured.len() as u32);
    ui.reading(&format!("{held} of {measured} in range"));
    ui.end();
    Ok(())
}

/// The histogram, with the range on it.
fn histogram(ui: &Ui, state: &Range) -> Result<(), String> {
    let (counted, beyond) = state.bars();
    let measured = !state.sorted().is_empty();
    // None at all until there's something to count: the placeholder shows.
    let counted = if measured { counted } else { Vec::new() };
    let peak = counted
        .iter()
        .map(|bar| bar.len())
        .max()
        .unwrap_or(0)
        .max(1) as f32;
    // A range without limits picks nothing out.
    let picks = state.range != ALL || state.inverted;
    let bars: Vec<(f32, f32)> = (counted.iter())
        .map(|bar| {
            // Logarithmic heights: one tall bar would flatten the others.
            let height = (bar.len() as f32).ln_1p() / peak.ln_1p();
            let held = if picks { state.held(bar) } else { 0 };
            (height, held as f32 / bar.len().max(1) as f32)
        })
        .collect();
    let name = MEASURES[state.of].name;
    let histogram = ui.histogram("range", name, &bars, state.range.0, state.range.1);
    histogram.set_placeholder(match state.measuring {
        Some(_) => "Measuring…",
        None => "Not measured",
    })?;
    histogram.set_height(64.0)?;
    histogram.set_range_color((1.0, 0.7, 0.1))?;
    histogram.set_inverted(state.inverted)?;
    let hints: Vec<String> = (counted.iter().enumerate())
        .map(|(k, bar)| {
            let value = state.value((k as f32 + 0.5) / BARS as f32);
            format!("{value:.2}: {} splats", thousands(bar.len() as u32))
        })
        .collect();
    histogram.set_bar_hints(&hints)?;
    let said = |n: usize| match n {
        0 => String::new(),
        n => thousands(n as u32),
    };
    histogram.set_beyond(&said(beyond.0), &said(beyond.1))?;
    if state.of == HUES {
        histogram.set_wraps()?;
        let hues: Vec<Rgb> = (0..36).map(|k| hue(k as f32 / 36.0)).collect();
        histogram.set_strip(&hues)?;
    }
    Ok(())
}

/// The color a hue of `t` of a turn has.
fn hue(t: f32) -> Rgb {
    let part = |offset: f32| (((t + offset).fract() * 6.0 - 3.0).abs() - 1.0).clamp(0.0, 1.0);
    (part(0.0), part(2.0 / 3.0), part(1.0 / 3.0))
}

/// The end `id` of the range, typed in.
fn end(ui: &Ui, state: &Range, id: &str, place: f32) -> Result<(), String> {
    let (lo, hi) = state.edges();
    // At the edge, for one beyond it.
    let value = state.value(place.clamp(0.0, 1.0));
    let number = ui.number(id, "", value.into());
    number.set_range(Some(lo.into()), Some(hi.into()))?;
    number.set_speed(f64::from(hi - lo) / 300.0)?;
    match state.of {
        HUES => number.set_max_decimals(1),
        // A size can be anything.
        _ => number.set_digits(3),
    }
}

pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let mut state = RANGE.lock().unwrap();
    state.follow(doc);
    let id = event.id();
    match id.as_str() {
        "of" => {
            state.of = event.picked().ok_or("not a choice")? as usize;
            return state.measure();
        }
        "measure" => return state.measure(),
        "range" => state.range = event.range().ok_or("not a histogram")?,
        "invert" => state.inverted = event.on().ok_or("not a checkbox")?,
        "adds" => {
            state.adds = event.on().ok_or("not a checkbox")?;
            // What's selected now stays, and the range adds to it from here on.
            state.key += 1;
            return Ok(());
        }
        "selected" if event.double_clicked() => state.range = ALL,
        "from" | "to" => {
            let place = state.place(event.number().ok_or("not a number")? as f32);
            let from = id == "from";
            // Past the other end, which only a hue's can be, it takes it along.
            let (start, end) = state.range;
            state.range = match (from, state.of) {
                (true, HUES) => (place, end),
                (false, HUES) => (start, place),
                (true, _) => (place, end.max(place)),
                (false, _) => (start.min(place), place),
            };
        }
        _ => return Err(format!("no widget {id}")),
    }
    match state.sorted().is_empty() {
        true => Ok(()),
        false => state.select(!event.done()),
    }
}

/// Keeps the values, if `id` is what the panel asked for them with.
pub fn answered(id: u64, doc: &Document) -> Option<Result<(), String>> {
    let mut state = RANGE.lock().unwrap();
    state.measuring.take_if(|asked| *asked == id)?;
    Some(read_values(id).map(|values| {
        // NaN is a splat that can't be selected, and what's outside the limits
        // a grey's hue.
        let (least, most) = MEASURES[state.of].limits.unwrap_or((f32::MIN, f32::MAX));
        state.values.clear();
        state.splats = doc.splat_count();
        for (value, layer) in values.into_iter().zip(doc.layer_of(0, state.splats)) {
            if (least..=most).contains(&value) {
                state.values.entry(layer).or_default().push(value);
            }
        }
        for values in state.values.values_mut() {
            values.sort_unstable_by(f32::total_cmp);
        }
    }))
}

/// Between what all but a hundredth of `sorted` are, at either end.
fn most(sorted: &[f32]) -> (f32, f32) {
    let at = |part: f32| sorted.get((sorted.len() as f32 * part) as usize).copied();
    match (at(0.01), at(0.99)) {
        (Some(lo), Some(hi)) if lo < hi => (lo, hi),
        // All alike, or none.
        (Some(lo), _) => (lo - 0.5, lo + 0.5),
        _ => (0.0, 1.0),
    }
}
