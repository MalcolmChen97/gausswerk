//! How attributes' values are spread over the splats: histograms, and the
//! part of the axis worth looking at.

use super::{Attribute, Evaluator, References, SplatValues};
use crate::Document;

/// Bins per histogram.
pub const BINS: usize = 128;

/// Asks for histograms of every attribute.
#[derive(Clone, Debug, PartialEq)]
pub struct HistogramRequest {
    pub references: References,
    /// Per attribute (by [`Attribute::index`]): the range to bin, in axis
    /// units ([`Attribute::to_axis`]). `None` bins the values' own range.
    pub domains: [Option<[f32; 2]>; Attribute::COUNT],
    /// Given back with the answer, so the asker can tell what it answers.
    pub tag: u64,
}

impl HistogramRequest {
    /// Fixed ranges where an attribute has one, else the values' own.
    pub fn new(references: References, tag: u64) -> Self {
        Self {
            references,
            domains: Attribute::ALL.map(Attribute::fixed_domain),
            tag,
        }
    }
}

/// How one attribute's values are spread over the selectable splats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Histogram {
    /// The binned range, in axis units.
    pub domain: [f32; 2],
    /// Smallest and largest value, in axis units; `None` without splats.
    pub range: Option<[f32; 2]>,
    /// Per bin: how many splats, and how many of them are selected.
    pub all: Vec<u32>,
    pub selected: Vec<u32>,
    /// Splats below and above the domain: all, and the selected ones.
    pub outside: [u32; 2],
    pub outside_selected: [u32; 2],
}

impl Histogram {
    pub fn total(&self) -> u64 {
        self.all
            .iter()
            .chain(&self.outside)
            .map(|&c| u64::from(c))
            .sum()
    }

    /// The bin a value on the axis falls in, or `None` outside the domain.
    pub fn bin_of(&self, axis: f32) -> Option<usize> {
        bin_of(self.domain, axis)
    }

    /// The axis value below which a fraction `q` of the values lie, by bins
    /// (values outside the domain count as at its ends). `None` without values.
    pub fn quantile(&self, q: f32) -> Option<f32> {
        let total = self.total();
        if total == 0 {
            return None;
        }
        let [lo, hi] = self.domain;
        let target = (f64::from(q.clamp(0.0, 1.0)) * total as f64) as u64;
        let mut seen = u64::from(self.outside[0]);
        if seen > target {
            return Some(lo);
        }
        for (b, &c) in self.all.iter().enumerate() {
            let c = u64::from(c);
            if seen + c > target {
                let frac = (target - seen) as f32 / c as f32;
                return Some(lo + (b as f32 + frac) / self.all.len() as f32 * (hi - lo));
            }
            seen += c;
        }
        Some(hi)
    }

    /// Where the bulk of the values lie (0.5th to 99.5th percentile, padded),
    /// if that's much narrower than the domain: a better domain to look at.
    pub fn bulk_domain(&self) -> Option<[f32; 2]> {
        let total = self.total();
        if total == 0 {
            return None;
        }
        let tail = total / 200;
        let counts: Vec<u64> = std::iter::once(self.outside[0])
            .chain(self.all.iter().copied())
            .chain(std::iter::once(self.outside[1]))
            .map(u64::from)
            .collect();
        // Index into `counts`: 0 = below, 1..=BINS = bins, BINS + 1 = above.
        let mut seen = 0;
        let lo = counts
            .iter()
            .position(|&c| {
                seen += c;
                seen > tail
            })
            .unwrap_or(0);
        seen = 0;
        let hi = counts.len()
            - 1
            - counts
                .iter()
                .rev()
                .position(|&c| {
                    seen += c;
                    seen > tail
                })
                .unwrap_or(0);
        if lo == 0 || hi == counts.len() - 1 {
            // The bulk reaches past the domain: this one is as good as it gets.
            return None;
        }
        let bins = self.all.len() as f32;
        let used = (hi - lo + 1) as f32 / bins;
        if used > 0.4 {
            return None;
        }
        let [d0, d1] = self.domain;
        let width = (d1 - d0) / bins;
        let (a, b) = (d0 + (lo - 1) as f32 * width, d0 + hi as f32 * width);
        let pad = (b - a) * 0.1;
        Some([a - pad, b + pad])
    }
}

/// The histograms answering a [`HistogramRequest`], one per attribute.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Histograms {
    pub tag: u64,
    pub histograms: Vec<Histogram>,
}

impl Histograms {
    pub fn get(&self, attribute: Attribute) -> Option<&Histogram> {
        self.histograms.get(attribute.index())
    }
}

/// A domain with some width, so values all alike still get a bin. The GPU
/// widens the same way.
pub fn widen(domain: [f32; 2]) -> [f32; 2] {
    let [lo, hi] = domain;
    if hi > lo {
        return domain;
    }
    let w = (lo.abs() * 0.01).max(1e-3);
    [lo - w, hi + w]
}

fn bin_of([lo, hi]: [f32; 2], axis: f32) -> Option<usize> {
    if !(axis >= lo && axis <= hi) {
        return None;
    }
    let t = (axis - lo) / (hi - lo);
    Some(((t * BINS as f32) as usize).min(BINS - 1))
}

/// Histograms of the selectable splats, computed on the CPU (the reference
/// for the GPU's).
pub fn histograms(doc: &Document, request: &HistogramRequest) -> Histograms {
    let eval = Evaluator::new(doc, request.references);
    let values: Vec<(SplatValues, bool)> = (0..doc.states().len())
        .filter(|&i| doc.is_selectable(i))
        .map(|i| (eval.values(i), doc.states()[i].is_selected()))
        .collect();
    let histograms = Attribute::ALL
        .iter()
        .map(|&attr| {
            let axis: Vec<(f32, bool)> = values
                .iter()
                .map(|(v, s)| (attr.to_axis(v.get(attr)), *s))
                .collect();
            let range = axis.iter().fold(None, |r: Option<[f32; 2]>, &(a, _)| {
                Some(r.map_or([a, a], |[lo, hi]| [lo.min(a), hi.max(a)]))
            });
            let domain = widen(
                request.domains[attr.index()]
                    .or(range)
                    .unwrap_or([0.0, 1.0]),
            );
            let mut h = Histogram {
                domain,
                range,
                all: vec![0; BINS],
                selected: vec![0; BINS],
                ..Default::default()
            };
            for &(a, selected) in &axis {
                match bin_of(domain, a) {
                    Some(b) => {
                        h.all[b] += 1;
                        h.selected[b] += u32::from(selected);
                    }
                    None => {
                        let side = usize::from(a > domain[1]);
                        h.outside[side] += 1;
                        h.outside_selected[side] += u32::from(selected);
                    }
                }
            }
            h
        })
        .collect();
    Histograms {
        tag: request.tag,
        histograms,
    }
}
