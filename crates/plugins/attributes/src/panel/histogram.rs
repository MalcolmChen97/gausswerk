//! A rule's histogram: kept up to date with what it shows, and written for the
//! panel, with the rule's range on it.

use gw_core::attributes::{
    Attribute, BINS, Histogram, HistogramRequest, Histograms, References, Rule, from_hsv,
};
use gw_core::mesh::Id;
use gw_plugin_api::egui::Color32;
use gw_plugin_api::{EditorContext, gw_core};
use gw_plugin_kit::form::{self, Rgb};
use gw_plugin_kit::widgets::format_count;

/// Height of a rule's histogram, in points.
const HEIGHT: f32 = 56.0;

/// Keeps the histograms up to date: asks for them when what they show
/// changed, and narrows each domain to where its values are.
#[derive(Default)]
pub(super) struct HistogramView {
    /// Per attribute: the domain shown (`None` = the values' range), and
    /// how often it was narrowed since it was last reset.
    domains: [Option<[f32; 2]>; Attribute::COUNT],
    narrowed: [u8; Attribute::COUNT],
    /// What the current tag asks for.
    asked: Option<Asked>,
    tag: u64,
    shown: Option<Histograms>,
}

#[derive(Clone, PartialEq)]
struct Asked {
    doc: Id,
    revision: u64,
    /// The histograms are of the active layer's splats, where the
    /// selection lies.
    layer: usize,
    references: References,
    domains: [Option<[f32; 2]>; Attribute::COUNT],
}

impl HistogramView {
    pub(super) fn get(&self, attribute: Attribute) -> Option<&Histogram> {
        self.shown.as_ref()?.get(attribute)
    }

    /// Asks for histograms if the shown ones are stale, and takes new ones.
    pub(super) fn update(&mut self, ctx: &mut EditorContext<'_>, references: References) {
        let doc = ctx.document();
        if self.asked.as_ref().is_some_and(|a| a.doc != doc.id()) {
            // Another scene: start over.
            *self = Self::default();
        }
        let want = Asked {
            doc: doc.id(),
            revision: doc.revision(),
            layer: doc.active_layer(),
            references,
            domains: self.domains,
        };
        if self.asked.as_ref() != Some(&want) {
            self.tag += 1;
            self.asked = Some(want.clone());
        }
        if let Some(h) = ctx.histograms().filter(|h| h.tag == self.tag)
            && self.shown.as_ref().is_none_or(|s| s.tag != self.tag)
        {
            self.shown = Some(h.clone());
            self.adjust_domains();
        }
        if self.shown.as_ref().is_none_or(|s| s.tag != self.tag) {
            ctx.request_histograms(HistogramRequest {
                references,
                domains: want.domains,
                tag: self.tag,
            });
        }
    }

    /// Narrows domains to where the values are (outliers make the bulk of
    /// a plain min..max histogram a single bar), and widens them again when
    /// the values moved out (e.g. after deleting).
    fn adjust_domains(&mut self) {
        let Some(shown) = &self.shown else {
            return;
        };
        for attribute in Attribute::ALL {
            if attribute.fixed_domain().is_some() {
                continue;
            }
            let a = attribute.index();
            let Some(h) = shown.get(attribute) else {
                continue;
            };
            let total = h.total();
            let outside = u64::from(h.outside[0] + h.outside[1]);
            if self.domains[a].is_some() && outside * 20 > total {
                self.domains[a] = None;
                self.narrowed[a] = 0;
            } else if self.narrowed[a] < 3
                && let Some(bulk) = h.bulk_domain()
            {
                self.domains[a] = Some(bulk);
                self.narrowed[a] += 1;
            }
        }
    }
}

/// Where an attribute's values lie across its histogram, from 0 at the left to
/// 1 at the right.
#[derive(Clone, Copy)]
pub(super) struct Axis {
    attribute: Attribute,
    /// What the histogram spans, in the attribute's axis units.
    domain: [f32; 2],
}

impl Axis {
    pub(super) fn new(attribute: Attribute, counted: Option<&Histogram>) -> Self {
        let domain = counted.map(|h| h.domain).or(attribute.fixed_domain());
        Self {
            attribute,
            domain: domain.unwrap_or([0.0, 1.0]),
        }
    }

    /// Where `rule`'s ends lie: at the edges for those beyond them, and
    /// infinitely far for one that limits nothing.
    pub(super) fn range(self, rule: &Rule) -> [f32; 2] {
        let [lo, hi] = self.domain;
        let [min, max] = self.attribute.limits();
        [rule.min, rule.max].map(|value| match value {
            v if v <= min => f32::NEG_INFINITY,
            v if v >= max => f32::INFINITY,
            v => ((self.attribute.to_axis(v) - lo) / (hi - lo)).clamp(0.0, 1.0),
        })
    }

    /// The value at a place; past an edge, that end's limit.
    pub(super) fn value(self, place: f32) -> f32 {
        let [lo, hi] = self.domain;
        let [min, max] = self.attribute.limits();
        match place {
            p if p <= 0.0 => min,
            p if p >= 1.0 => max,
            p => self.attribute.from_axis(lo + p * (hi - lo)),
        }
    }
}

/// `rule`'s histogram, as `counted` (none yet, if it isn't). Its range and the
/// selected splats are in `selection_color`.
pub(super) fn histogram(
    rule: &Rule,
    counted: Option<&Histogram>,
    selection_color: Color32,
) -> form::Histogram {
    let attribute = rule.attribute;
    let axis = Axis::new(attribute, counted);
    let [r, g, b] = [0, 1, 2].map(|k| f32::from(selection_color[k]) / 255.0);
    let shown = form::Histogram {
        height: HEIGHT,
        empty: "Counting…".into(),
        wraps: attribute.wraps(),
        inverted: rule.invert,
        color: (r, g, b),
        strip: strip(axis),
        ..form::Histogram::default()
    };
    let Some(h) = counted else {
        return shown;
    };
    let peak = h.all.iter().copied().max().unwrap_or(0).max(1) as f32;
    // Log heights: one tall bin would flatten the rest.
    let height = |count: u32| (count as f32).ln_1p() / peak.ln_1p();
    let bins = || h.all.iter().zip(&h.selected);
    let count = |n: u32| format_count(n as usize);
    let beyond = |n: u32, text: String| if n > 0 { text } else { String::new() };
    let [below, above] = h.outside;
    form::Histogram {
        bars: bins()
            .map(|(&all, &selected)| (height(all), selected as f32 / all.max(1) as f32))
            .collect(),
        hints: bins()
            .enumerate()
            .map(|(b, (&all, &selected))| {
                let value = attribute.format(axis.value((b as f32 + 0.5) / BINS as f32));
                let (all, selected) = (count(all), count(selected));
                format!("{value}\n{all} splats ({selected} selected)")
            })
            .collect(),
        beyond: [
            beyond(below, format!("‹ {}", count(below))),
            beyond(above, format!("{} ›", count(above))),
        ],
        ..shown
    }
}

/// The colors along a color attribute's axis; none for the others.
fn strip(axis: Axis) -> Vec<Rgb> {
    const STEPS: usize = 48;
    let [lo, hi] = axis.domain;
    let full = axis.attribute.fixed_domain().map_or(1.0, |[_, hi]| hi);
    (0..STEPS)
        .map_while(|k| {
            // The axis is linear for color attributes, so a place on it is the value.
            let value = lo + (k as f32 + 0.5) / STEPS as f32 * (hi - lo);
            axis_color(axis.attribute, value / full)
        })
        .collect()
}

/// The display color at fraction `t` of a color attribute's axis.
fn axis_color(attribute: Attribute, t: f32) -> Option<Rgb> {
    Some(match attribute {
        Attribute::Hue => from_hsv([t * 360.0, 0.85, 0.9]).into(),
        Attribute::Saturation => from_hsv([0.0, t, 0.85]).into(),
        Attribute::Brightness => (t, t, t),
        Attribute::Red => (t, 0.0, 0.0),
        Attribute::Green => (0.0, t, 0.0),
        Attribute::Blue => (0.0, 0.0, t),
        _ => return None,
    })
}
