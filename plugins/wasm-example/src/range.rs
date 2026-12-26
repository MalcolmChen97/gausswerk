//! The Select by Range panel: a measure of each splat (its hue, say) as a
//! histogram, on which the user drags the range to select (`ui.histogram`,
//! `event.range`). The app moves the range under the pointer; the panel hears
//! where it went, and makes the selection again (`replace-step`), one undo step
//! however long it's dragged. The range can be typed in too, beside each other in a
//! row that goes on below where the panel is narrow (`begin-wrapped-row`).
//!
//! A hue goes round, so its range may start at blue and end at red
//! (`set-wraps`). Sizes have a few splats much larger than the rest: the
//! histogram ends where nearly all do, and says how many are beyond
//! (`set-beyond`).
//!
//! What's selected is said in a footer, which stays in sight
//! (`begin-footer`).

use std::sync::Mutex;

use gausswerk_plugin::editing::replace_step;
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

/// Everything: no limit at either end.
const ALL: (f32, f32) = (f32::NEG_INFINITY, f32::INFINITY);

struct Range {
    /// Which of [`MEASURES`].
    of: usize,
    /// The id of the values asked of the GPU, until they have come.
    measuring: Option<u64>,
    /// Each splat's; NaN for one that can't be selected or has none.
    values: Vec<f32>,
    /// The values at the histogram's edges.
    edges: (f32, f32),
    /// The splats in each bar, and how many of them the range holds.
    bars: Vec<(u32, u32)>,
    /// The splats below and above the edges.
    beyond: (u32, u32),
    /// As the histogram has it: fractions of its width.
    range: (f32, f32),
    inverted: bool,
    /// Whether they're added to the selection there was.
    adds: bool,
    /// How many splats the range holds.
    held: u32,
    /// Which selection the range makes again.
    key: u64,
}

static RANGE: Mutex<Range> = Mutex::new(Range {
    of: HUES,
    measuring: None,
    values: Vec::new(),
    edges: (0.0, 1.0),
    bars: Vec::new(),
    beyond: (0, 0),
    range: ALL,
    inverted: false,
    adds: false,
    held: 0,
    key: 0,
});

impl Range {
    /// Where `value` is on the histogram.
    fn place(&self, value: f32) -> f32 {
        let (lo, hi) = self.edges;
        (value - lo) / (hi - lo)
    }

    /// The value at `place`; at the edge, for one beyond it.
    fn value(&self, place: f32) -> f32 {
        let (lo, hi) = self.edges;
        lo + place.clamp(0.0, 1.0) * (hi - lo)
    }

    /// Whether the range holds `value`.
    fn holds(&self, value: f32) -> bool {
        let (start, end) = self.range;
        let place = self.place(value);
        let inside = match start > end {
            // Round, by way of the edges.
            true => place >= start || place <= end,
            false => place >= start && place <= end,
        };
        !value.is_nan() && inside != self.inverted
    }

    /// Asks the GPU for every splat's value.
    fn measure(&mut self) -> Result<(), String> {
        let shader = Shader::new(MEASURES[self.of].shader);
        self.measuring = Some(ask_values(&shader)?);
        self.bars.clear();
        self.range = ALL;
        Ok(())
    }

    /// Counts what each bar has, and the range.
    fn count(&mut self) {
        let mut bars = vec![(0, 0); BARS];
        (self.beyond, self.held) = ((0, 0), 0);
        for &value in self.values.iter().filter(|v| !v.is_nan()) {
            let held = u32::from(self.holds(value));
            self.held += held;
            match self.place(value) {
                below if below < 0.0 => self.beyond.0 += 1,
                above if above > 1.0 => self.beyond.1 += 1,
                place => {
                    let bar = &mut bars[((place * BARS as f32) as usize).min(BARS - 1)];
                    *bar = (bar.0 + 1, bar.1 + held);
                }
            }
        }
        self.bars = bars;
    }

    /// Counts and selects what the range holds now.
    fn select(&mut self) -> Result<(), String> {
        self.count();
        let held: Vec<u32> = (0..)
            .zip(&self.values)
            .filter(|(_, value)| self.holds(**value))
            .map(|(i, _)| i)
            .collect();
        let mode = match self.adds {
            true => SelectionMode::Add,
            false => SelectionMode::Set,
        };
        let _step = replace_step(self.key, SELECT)?;
        selecting::select(&SplatSet::Mask(mask(&held)), mode, SELECT)
    }
}

pub fn view(ui: &Ui) -> Result<(), String> {
    let state = RANGE.lock().unwrap();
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
    if state.bars.is_empty() {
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
    ui.title("held", &format!("{} splats", thousands(state.held)))
        .set_hint("Double-click to select every splat measured.");
    let measured = state.values.iter().filter(|v| !v.is_nan()).count() as u32;
    ui.reading(&format!("of {} measured", thousands(measured)));
    ui.end();
    Ok(())
}

/// The histogram, with the range on it.
fn histogram(ui: &Ui, state: &Range) -> Result<(), String> {
    let counts = || state.bars.iter();
    let peak = counts().map(|(all, _)| *all).max().unwrap_or(0).max(1) as f32;
    let bars: Vec<(f32, f32)> = counts()
        .map(|&(all, held)| {
            // Logarithmic heights: one tall bar would flatten the others.
            let height = (all as f32).ln_1p() / peak.ln_1p();
            (height, held as f32 / all.max(1) as f32)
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
    let hints: Vec<String> = (counts().enumerate())
        .map(|(k, (all, _))| {
            let value = state.value((k as f32 + 0.5) / BARS as f32);
            format!("{value:.2}: {} splats", thousands(*all))
        })
        .collect();
    histogram.set_bar_hints(&hints)?;
    let beyond = |n: u32| if n > 0 { thousands(n) } else { String::new() };
    histogram.set_beyond(&beyond(state.beyond.0), &beyond(state.beyond.1))?;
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
    let (lo, hi) = state.edges;
    let number = ui.number(id, "", state.value(place).into());
    number.set_range(Some(lo.into()), Some(hi.into()))?;
    number.set_speed(f64::from(hi - lo) / 300.0)?;
    match state.of {
        HUES => number.set_max_decimals(1),
        // A size can be anything.
        _ => number.set_digits(3),
    }
}

pub fn update(event: &Event) -> Result<(), String> {
    let mut state = RANGE.lock().unwrap();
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
        "held" if event.double_clicked() => state.range = ALL,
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
    match state.bars.is_empty() {
        true => Ok(()),
        false => state.select(),
    }
}

/// The values, if `id` is what the panel asked for them with.
pub fn answered(id: u64) -> Option<Result<(), String>> {
    let mut state = RANGE.lock().unwrap();
    state.measuring.take_if(|asked| *asked == id)?;
    Some(read_values(id).map(|mut values| {
        let limits = MEASURES[state.of].limits;
        if let Some((lo, hi)) = limits {
            // A grey's hue.
            for value in values.iter_mut().filter(|v| !(lo..=hi).contains(*v)) {
                *value = f32::NAN;
            }
        }
        state.edges = limits.unwrap_or_else(|| most(&values));
        state.values = values;
        state.count();
    }))
}

/// Between what all but a hundredth of `values` are, at either end.
fn most(values: &[f32]) -> (f32, f32) {
    let mut sorted: Vec<f32> = values.iter().copied().filter(|v| !v.is_nan()).collect();
    sorted.sort_by(f32::total_cmp);
    let at = |part: f32| sorted.get((sorted.len() as f32 * part) as usize).copied();
    match (at(0.01), at(0.99)) {
        (Some(lo), Some(hi)) if lo < hi => (lo, hi),
        // All alike, or none.
        (Some(lo), _) => (lo - 0.5, lo + 0.5),
        _ => (0.0, 1.0),
    }
}
