//! Selecting splats by what they are rather than where they are on screen:
//! color, opacity, size, shape and position.
//!
//! A filter ([`AttributeFilter`]) is a list of rules, each a range of one
//! attribute, that a splat must all pass. The GPU evaluates filters and
//! histograms (`attributes.wgsl` in gw-render, which mirrors
//! [`Evaluator::values`]); the CPU versions here are the reference, used for
//! tests and for the few splats a "select similar" click samples
//! ([`Sample`], [`Similarity`]).
//!
//! Values are as seen: colors are display colors (0..1, sRGB-encoded as 3DGS
//! stores them) after the layer's color adjustment, opacity includes the
//! layer's, and sizes and positions are in world space.

use std::f32::consts::PI;

use glam::{Mat3, Mat4, Quat, Vec3};

use crate::primitive::{sh_dc_to_rgb, sigmoid};
use crate::{Document, apply_filter_3d};

/// Bins per histogram.
pub const BINS: usize = 128;

/// Rules a filter can hold (the GPU's uniform has room for this many).
pub const MAX_RULES: usize = 16;

/// Stands in for an open end of a range ("and above"), since shaders may
/// assume there are no infinities.
pub const OPEN: f32 = 3.0e38;

/// A per-splat quantity a filter can test.
///
/// The order is the GPU's (`attributes.wgsl`): don't reorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attribute {
    /// HSV hue of the base color, in degrees (0 = red, 120 = green, 240 = blue).
    Hue,
    /// HSV saturation, 0..1.
    Saturation,
    /// HSV value: the brightest channel, 0..1.
    Brightness,
    Red,
    Green,
    Blue,
    /// Perceptual distance (Oklab) from [`References::color`].
    ColorDifference,
    /// 0..1, as seen.
    Opacity,
    /// Standard deviation along the splat's longest axis, in world units.
    Size,
    /// Product of the two longest standard deviations: how much surface it covers.
    Area,
    /// Longest over second-longest axis: 1 for discs and balls, large for needles.
    Elongation,
    /// Position along [`References::up`].
    Height,
    /// Distance from [`References::center`].
    Distance,
    /// How much the color changes with the viewing angle (RMS over all
    /// directions of the higher SH bands, in display color units).
    ViewDependence,
}

/// What an attribute describes, for grouping them in menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeGroup {
    Color,
    Shape,
    Position,
}

impl AttributeGroup {
    pub const ALL: [Self; 3] = [Self::Color, Self::Shape, Self::Position];

    pub fn label(self) -> &'static str {
        match self {
            Self::Color => "Color",
            Self::Shape => "Opacity and shape",
            Self::Position => "Position",
        }
    }
}

/// How an attribute's histogram axis is spaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    Linear,
    /// Base 10: sizes span orders of magnitude.
    Log,
}

impl Attribute {
    pub const COUNT: usize = 14;
    pub const ALL: [Attribute; Self::COUNT] = [
        Self::Hue,
        Self::Saturation,
        Self::Brightness,
        Self::Red,
        Self::Green,
        Self::Blue,
        Self::ColorDifference,
        Self::Opacity,
        Self::Size,
        Self::Area,
        Self::Elongation,
        Self::Height,
        Self::Distance,
        Self::ViewDependence,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hue => "Hue",
            Self::Saturation => "Saturation",
            Self::Brightness => "Brightness",
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::ColorDifference => "Color difference",
            Self::Opacity => "Opacity",
            Self::Size => "Size",
            Self::Area => "Area",
            Self::Elongation => "Elongation",
            Self::Height => "Height",
            Self::Distance => "Distance",
            Self::ViewDependence => "View-dependent color",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Hue => {
                "Hue of the base color in degrees: 0 red, 60 yellow, 120 green, \
                          180 cyan, 240 blue, 300 magenta. A range may wrap around 0."
            }
            Self::Saturation => "How colorful the base color is: 0 gray, 1 pure color.",
            Self::Brightness => "The base color's brightest channel: 0 black, 1 full.",
            Self::Red | Self::Green | Self::Blue => "One channel of the base color, 0..1.",
            Self::ColorDifference => {
                "How different the base color is from a reference color, perceptually \
                 (Oklab): about 0.02 is barely visible, 0.1 clearly different, 1 black \
                 against white."
            }
            Self::Opacity => "Opacity as seen, layer opacity included.",
            Self::Size => {
                "Standard deviation along the splat's longest axis, in scene \
                           units. Large splats are often sky or blurry background."
            }
            Self::Area => {
                "The two longest standard deviations multiplied: how much \
                           surface a splat covers."
            }
            Self::Elongation => {
                "Longest axis over the second longest: 1 for discs and \
                                 balls, large for needles and streaks."
            }
            Self::Height => "Position along the scene's up axis.",
            Self::Distance => {
                "Distance from a center point (the orbit point when the \
                               rule was added). Far-away splats are often floaters."
            }
            Self::ViewDependence => {
                "How much the color changes with the viewing angle. \
                                     Reflections and floaters that fake them are high."
            }
        }
    }

    pub fn group(self) -> AttributeGroup {
        match self {
            Self::Hue
            | Self::Saturation
            | Self::Brightness
            | Self::Red
            | Self::Green
            | Self::Blue
            | Self::ColorDifference
            | Self::ViewDependence => AttributeGroup::Color,
            Self::Opacity | Self::Size | Self::Area | Self::Elongation => AttributeGroup::Shape,
            Self::Height | Self::Distance => AttributeGroup::Position,
        }
    }

    pub fn scale(self) -> Scale {
        match self {
            Self::Size | Self::Area | Self::Elongation => Scale::Log,
            _ => Scale::Linear,
        }
    }

    /// The histogram range for attributes whose values always lie in it,
    /// in axis units.
    pub fn fixed_domain(self) -> Option<[f32; 2]> {
        match self {
            Self::Hue => Some([0.0, 360.0]),
            Self::Saturation
            | Self::Brightness
            | Self::Red
            | Self::Green
            | Self::Blue
            | Self::Opacity => Some([0.0, 1.0]),
            _ => None,
        }
    }

    /// The smallest and largest value the attribute can take ([`OPEN`] if unbounded).
    pub fn limits(self) -> [f32; 2] {
        match self {
            Self::Hue => [0.0, 360.0],
            Self::Saturation
            | Self::Brightness
            | Self::Red
            | Self::Green
            | Self::Blue
            | Self::Opacity => [0.0, 1.0],
            Self::ColorDifference | Self::Size | Self::Area | Self::Distance => [0.0, OPEN],
            Self::ViewDependence => [0.0, OPEN],
            Self::Elongation => [1.0, OPEN],
            Self::Height => [-OPEN, OPEN],
        }
    }

    /// Whether a range may wrap around (hue: 330..30 is reds).
    pub fn wraps(self) -> bool {
        self == Self::Hue
    }

    /// A value's position on the histogram axis.
    pub fn to_axis(self, value: f32) -> f32 {
        match self.scale() {
            Scale::Linear => value,
            Scale::Log => value.max(1e-30).log10(),
        }
    }

    /// The value at a position on the histogram axis.
    pub fn from_axis(self, axis: f32) -> f32 {
        match self.scale() {
            Scale::Linear => axis,
            Scale::Log => 10f32.powf(axis),
        }
    }

    /// A value for showing, e.g. "123°" or "0.0042".
    pub fn format(self, value: f32) -> String {
        if value >= OPEN {
            return "∞".into();
        }
        if value <= -OPEN {
            return "−∞".into();
        }
        match self {
            Self::Hue => format!("{value:.0}°"),
            _ if self.fixed_domain().is_some() => format!("{value:.2}"),
            Self::Elongation => format!("{value:.1}×"),
            _ => format_significant(value, 3),
        }
    }
}

/// `value` with about `digits` significant digits, without an exponent for
/// everyday magnitudes.
pub fn format_significant(value: f32, digits: i32) -> String {
    if value == 0.0 || !value.is_finite() {
        return format!("{value}");
    }
    let magnitude = value.abs().log10().floor() as i32;
    if !(-4..=6).contains(&magnitude) {
        return format!("{value:.*e}", (digits - 1).max(0) as usize);
    }
    let decimals = (digits - 1 - magnitude).max(0) as usize;
    format!("{value:.decimals$}")
}

/// What position- and color-relative attributes are measured against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct References {
    /// The scene's up direction (unit length), for [`Attribute::Height`].
    pub up: Vec3,
    /// For [`Attribute::Distance`], in world space.
    pub center: Vec3,
    /// Display color (0..1) for [`Attribute::ColorDifference`].
    pub color: Vec3,
    /// How much lightness counts in the color difference: 1 = Oklab's ΔE,
    /// 0 = only hue and chroma (shading doesn't matter).
    pub lightness: f32,
}

impl Default for References {
    fn default() -> Self {
        Self {
            up: Vec3::Y,
            center: Vec3::ZERO,
            color: Vec3::splat(0.5),
            lightness: 1.0,
        }
    }
}

/// One condition of a filter: the attribute's value lies in `min..=max`
/// (or outside it, if `invert`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub attribute: Attribute,
    pub min: f32,
    pub max: f32,
    pub invert: bool,
}

impl Rule {
    /// A rule that lets every value through, to be narrowed.
    pub fn open(attribute: Attribute) -> Self {
        let [min, max] = attribute.limits();
        Self {
            attribute,
            min,
            max,
            invert: false,
        }
    }

    pub fn new(attribute: Attribute, min: f32, max: f32) -> Self {
        Self {
            attribute,
            min,
            max,
            invert: false,
        }
    }

    /// Whether the range wraps around (a hue range from 330 to 30).
    pub fn wrapped(&self) -> bool {
        self.attribute.wraps() && self.min > self.max
    }

    pub fn matches(&self, value: f32) -> bool {
        let inside = if self.wrapped() {
            value >= self.min || value <= self.max
        } else {
            value >= self.min && value <= self.max
        };
        inside != self.invert
    }

    /// Whether the rule lets every possible value through (so it doesn't
    /// narrow anything down yet).
    pub fn passes_all(&self) -> bool {
        let [lo, hi] = self.attribute.limits();
        !self.invert && !self.wrapped() && self.min <= lo && self.max >= hi
    }
}

/// Splats whose attributes pass all of `rules`.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeFilter {
    /// At most [`MAX_RULES`]; further ones are ignored.
    pub rules: Vec<Rule>,
    pub references: References,
}

impl AttributeFilter {
    pub fn matches(&self, values: &SplatValues) -> bool {
        self.rules
            .iter()
            .take(MAX_RULES)
            .all(|r| r.matches(values.get(r.attribute)))
    }

    /// Whether any rule narrows the selection down.
    pub fn is_active(&self) -> bool {
        self.rules.iter().any(|r| !r.passes_all())
    }

    /// The selectable splats that pass, as a bitset (bit `i % 32` of word
    /// `i / 32`), computed on the CPU.
    pub fn hits(&self, doc: &Document) -> Vec<u32> {
        let eval = Evaluator::new(doc, self.references);
        let mut hits = vec![0u32; doc.states().len().div_ceil(32)];
        for i in 0..doc.states().len() {
            if doc.is_selectable(i) && self.matches(&eval.values(i)) {
                hits[i / 32] |= 1 << (i % 32);
            }
        }
        hits
    }
}

/// All attributes of one splat, indexed by [`Attribute::index`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplatValues(pub [f32; Attribute::COUNT]);

impl SplatValues {
    pub fn get(&self, attribute: Attribute) -> f32 {
        self.0[attribute.index()]
    }
}

/// Works out splats' attributes. Built once per document state, as it
/// gathers the layers' transforms and colors.
pub struct Evaluator<'a> {
    doc: &'a Document,
    layers: Vec<LayerInfo>,
    references: References,
    reference_lab: Vec3,
}

struct LayerInfo {
    model: Mat4,
    color: Mat3,
    opacity: f32,
}

impl<'a> Evaluator<'a> {
    pub fn new(doc: &'a Document, references: References) -> Self {
        let layers = doc
            .layers()
            .iter()
            .map(|l| LayerInfo {
                model: l.transform.matrix(),
                color: l.adjust.matrix(),
                opacity: l.adjust.opacity,
            })
            .collect();
        Self {
            doc,
            layers,
            references,
            reference_lab: oklab(references.color),
        }
    }

    /// Splat `i`'s attributes.
    pub fn values(&self, i: usize) -> SplatValues {
        let cloud = self.doc.splats();
        let layer = &self.layers[self.doc.layer_of()[i] as usize];
        let mut v = [0.0; Attribute::COUNT];

        let rgb = (layer.color * sh_dc_to_rgb(cloud.sh_dc[i])).clamp(Vec3::ZERO, Vec3::ONE);
        let [h, s, b] = hsv(rgb);
        v[Attribute::Hue.index()] = h;
        v[Attribute::Saturation.index()] = s;
        v[Attribute::Brightness.index()] = b;
        v[Attribute::Red.index()] = rgb.x;
        v[Attribute::Green.index()] = rgb.y;
        v[Attribute::Blue.index()] = rgb.z;
        v[Attribute::ColorDifference.index()] =
            lab_distance(oklab(rgb), self.reference_lab, self.references.lightness);

        let filter = cloud.filter_3d.as_ref().map_or(0.0, |f| f[i]);
        let (scale, dim) = apply_filter_3d(cloud.scales[i], filter);
        v[Attribute::Opacity.index()] = sigmoid(cloud.opacities[i]) * dim * layer.opacity;

        let [w, x, y, z] = cloud.rotations[i];
        let q = Quat::from_xyzw(x, y, z, w).normalize();
        let q = if q.is_finite() { q } else { Quat::IDENTITY };
        let r = Mat3::from_quat(q);
        let m = Mat3::from_mat4(layer.model)
            * Mat3::from_cols(r.x_axis * scale.x, r.y_axis * scale.y, r.z_axis * scale.z);
        let cov = m * m.transpose();
        let (l1, l2) = top_eigenvalues([
            cov.x_axis.x,
            cov.y_axis.x,
            cov.z_axis.x,
            cov.y_axis.y,
            cov.z_axis.y,
            cov.z_axis.z,
        ]);
        let (s1, s2) = (l1.sqrt(), l2.sqrt());
        v[Attribute::Size.index()] = s1;
        v[Attribute::Area.index()] = s1 * s2;
        v[Attribute::Elongation.index()] = s1 / s2.max(1e-30);

        let p = layer.model.transform_point3(cloud.positions[i].into());
        v[Attribute::Height.index()] = p.dot(self.references.up);
        v[Attribute::Distance.index()] = p.distance(self.references.center);

        let n = cloud.sh_rest_count;
        let rest = &cloud.sh_rest[i * n..(i + 1) * n];
        v[Attribute::ViewDependence.index()] = view_dependence(rest.iter().copied(), layer.color);
        SplatValues(v)
    }
}

/// RMS over all view directions (and the three channels) of the color the
/// higher SH bands add. Real SH are orthonormal over the sphere, so the mean
/// square of Σ cₖ Yₖ is Σ cₖ² / 4π. `rest` is channel-major as in PLY files;
/// the layer's `color` matrix applies to it as to the base color.
pub(crate) fn view_dependence(
    rest: impl ExactSizeIterator<Item = f32> + Clone,
    color: Mat3,
) -> f32 {
    let per_channel = rest.len() / 3;
    if per_channel == 0 {
        return 0.0;
    }
    let rest: Vec<f32> = rest.collect();
    let mut sum = 0.0;
    for k in 0..per_channel {
        let c = Vec3::new(rest[k], rest[per_channel + k], rest[2 * per_channel + k]);
        sum += (color * c).length_squared();
    }
    (sum / (3.0 * 4.0 * PI)).sqrt()
}

/// HSV of a display color: hue in degrees, saturation and value 0..1.
pub fn hsv(rgb: Vec3) -> [f32; 3] {
    let max = rgb.max_element();
    let min = rgb.min_element();
    let chroma = max - min;
    let hue = if chroma <= 1e-6 {
        0.0
    } else if max == rgb.x {
        60.0 * ((rgb.y - rgb.z) / chroma).rem_euclid(6.0)
    } else if max == rgb.y {
        60.0 * ((rgb.z - rgb.x) / chroma + 2.0)
    } else {
        60.0 * ((rgb.x - rgb.y) / chroma + 4.0)
    };
    let saturation = if max <= 1e-6 { 0.0 } else { chroma / max };
    [hue, saturation, max]
}

/// A display color from HSV (hue in degrees).
pub fn from_hsv([hue, saturation, value]: [f32; 3]) -> Vec3 {
    let h = hue.rem_euclid(360.0) / 60.0;
    let c = value * saturation;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let rgb = match h as u32 {
        0 => Vec3::new(c, x, 0.0),
        1 => Vec3::new(x, c, 0.0),
        2 => Vec3::new(0.0, c, x),
        3 => Vec3::new(0.0, x, c),
        4 => Vec3::new(x, 0.0, c),
        _ => Vec3::new(c, 0.0, x),
    };
    rgb + Vec3::splat(value - c)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Oklab (L, a, b) of a display (sRGB-encoded) color.
pub fn oklab(rgb: Vec3) -> Vec3 {
    let [r, g, b] = rgb.to_array().map(srgb_to_linear);
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let [l, m, s] = [l, m, s].map(|v| v.max(0.0).cbrt());
    Vec3::new(
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

/// Distance between two Oklab colors, lightness weighted by `lightness`.
pub fn lab_distance(a: Vec3, b: Vec3, lightness: f32) -> f32 {
    let d = a - b;
    Vec3::new(d.x * lightness, d.y, d.z).length()
}

/// The two largest eigenvalues of a symmetric 3×3 matrix given as its
/// upper triangle (xx, xy, xz, yy, yz, zz), for a covariance (positive
/// semi-definite). Exact for these two even when the third is tiny, which
/// a covariance stored in f32 can't resolve anyway.
pub fn top_eigenvalues([a, b, c, d, e, f]: [f32; 6]) -> (f32, f32) {
    let trace = a + d + f;
    let q = trace / 3.0;
    let p1 = b * b + c * c + e * e;
    let p2 = (a - q).powi(2) + (d - q).powi(2) + (f - q).powi(2) + 2.0 * p1;
    if p2 <= 1e-12 * trace * trace {
        // A ball: all three equal.
        return (q.max(0.0), q.max(0.0));
    }
    // The largest root of the characteristic polynomial, by the
    // trigonometric method (Smith 1961).
    let p = (p2 / 6.0).sqrt();
    let (ba, bd, bf) = ((a - q) / p, (d - q) / p, (f - q) / p);
    let (bb, bc, be) = (b / p, c / p, e / p);
    let det_b = ba * (bd * bf - be * be) - bb * (bb * bf - be * bc) + bc * (bb * be - bd * bc);
    let phi = (det_b * 0.5).clamp(-1.0, 1.0).acos() / 3.0;
    let l1 = q + 2.0 * p * phi.cos();
    // The other two: their sum and product are known.
    let det = a * (d * f - e * e) - b * (b * f - e * c) + c * (b * e - d * c);
    let sum = (trace - l1).max(0.0);
    let product = (det / l1.max(1e-30)).max(0.0);
    let l2 = 0.5 * (sum + (sum * sum - 4.0 * product).max(0.0).sqrt());
    (l1.max(0.0), l2)
}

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

/// What a few splats (e.g. those under a click) look like on average, to
/// select ones like them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Opacity-weighted mean display color.
    pub color: Vec3,
    pub opacity: f32,
    /// Opacity-weighted geometric mean of [`Attribute::Size`].
    pub size: f32,
    /// Opacity-weighted mean position, world space.
    pub position: Vec3,
    pub count: usize,
}

impl Sample {
    /// The splats `indices`, each weighted by its opacity. `None` if they
    /// hold no visible splat.
    pub fn new(doc: &Document, indices: &[u32]) -> Option<Self> {
        let eval = Evaluator::new(doc, References::default());
        let weighted = indices.iter().map(|&i| {
            let v = eval.values(i as usize);
            (i as usize, v, v.get(Attribute::Opacity))
        });
        Self::weighted(doc, weighted, indices.len())
    }

    /// The splats `indices` as seen by a camera with world-to-view matrix
    /// `view` (e.g. those around a click, at any depth): composited front
    /// to back as if they were all at one pixel, so each counts by how much
    /// of it shows and what's hidden behind the front ones hardly counts.
    pub fn seen(doc: &Document, indices: &[u32], view: Mat4) -> Option<Self> {
        let eval = Evaluator::new(doc, References::default());
        let matrices: Vec<Mat4> = (0..doc.layers().len())
            .map(|l| view * doc.layer_matrix(l))
            .collect();
        let mut by_depth: Vec<(f32, usize)> = indices
            .iter()
            .map(|&i| {
                let i = i as usize;
                let p = matrices[doc.layer_of()[i] as usize]
                    .transform_point3(doc.splats().positions[i].into());
                // The camera looks down -Z.
                (-p.z, i)
            })
            .collect();
        by_depth.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut weighted = Vec::new();
        let mut transmittance = 1.0;
        for (_, i) in by_depth {
            let v = eval.values(i);
            let alpha = v.get(Attribute::Opacity).clamp(0.0, 0.99);
            weighted.push((i, v, alpha * transmittance));
            transmittance *= 1.0 - alpha;
            if transmittance < 1e-3 {
                break;
            }
        }
        Self::weighted(doc, weighted.into_iter(), indices.len())
    }

    fn weighted(
        doc: &Document,
        splats: impl Iterator<Item = (usize, SplatValues, f32)>,
        count: usize,
    ) -> Option<Self> {
        let (mut color, mut opacity, mut log_size, mut position, mut total) =
            (Vec3::ZERO, 0.0, 0.0, Vec3::ZERO, 0.0);
        for (i, v, w) in splats {
            if w <= 0.0 {
                continue;
            }
            let layer = doc.layer_matrix(doc.layer_of()[i] as usize);
            color += Vec3::new(
                v.get(Attribute::Red),
                v.get(Attribute::Green),
                v.get(Attribute::Blue),
            ) * w;
            opacity += v.get(Attribute::Opacity) * w;
            log_size += v.get(Attribute::Size).max(1e-30).ln() * w;
            position += layer.transform_point3(doc.splats().positions[i].into()) * w;
            total += w;
        }
        (total > 1e-9).then(|| Self {
            color: color / total,
            opacity: opacity / total,
            size: (log_size / total).exp(),
            position: position / total,
            count,
        })
    }
}

/// How alike splats must be to a [`Sample`] to be selected with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    /// Largest color difference (Oklab).
    pub color: f32,
    /// Compare only hue and chroma, not lightness, so shaded and lit parts
    /// of one material match.
    pub ignore_lightness: bool,
    /// Sizes within this factor of the sample's (e.g. 2: half to double).
    pub size: Option<f32>,
    /// Opacities within this of the sample's.
    pub opacity: Option<f32>,
    /// Only within this distance (world units) of the sample.
    pub radius: Option<f32>,
}

impl Default for Similarity {
    fn default() -> Self {
        Self {
            color: 0.08,
            ignore_lightness: false,
            size: None,
            opacity: None,
            radius: None,
        }
    }
}

impl Similarity {
    /// The filter for splats like `sample`, with `up` as the scene's up.
    pub fn filter(&self, sample: &Sample, up: Vec3) -> AttributeFilter {
        let mut rules = vec![Rule::new(Attribute::ColorDifference, 0.0, self.color)];
        if let Some(factor) = self.size {
            let f = factor.max(1.0);
            rules.push(Rule::new(Attribute::Size, sample.size / f, sample.size * f));
        }
        if let Some(d) = self.opacity {
            rules.push(Rule::new(
                Attribute::Opacity,
                sample.opacity - d,
                sample.opacity + d,
            ));
        }
        if let Some(r) = self.radius {
            rules.push(Rule::new(Attribute::Distance, 0.0, r));
        }
        AttributeFilter {
            rules,
            references: References {
                up,
                center: sample.position,
                color: sample.color,
                lightness: if self.ignore_lightness { 0.0 } else { 1.0 },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitive::rgb_to_sh_dc;
    use crate::{SplatCloud, Touch, Trs};

    /// Splats at `x = i` with the given colors and log-scales.
    fn doc(colors: &[Vec3], scales: &[[f32; 3]]) -> Document {
        let n = colors.len();
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            cloud.positions.push([i as f32, 0.0, 0.0]);
            cloud.scales.push(scales[i]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(2.0);
            cloud.sh_dc.push(rgb_to_sh_dc(colors[i]));
        }
        Document::new(cloud, "test")
    }

    #[test]
    fn hsv_round_trips() {
        for rgb in [
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.2, 0.6, 0.3),
            Vec3::new(0.1, 0.2, 0.9),
            Vec3::new(0.9, 0.1, 0.6),
        ] {
            let back = from_hsv(hsv(rgb));
            assert!(back.abs_diff_eq(rgb, 1e-5), "{rgb} → {back}");
        }
        assert_eq!(hsv(Vec3::new(0.0, 0.0, 1.0))[0], 240.0);
    }

    #[test]
    fn oklab_of_white_and_black() {
        assert!(oklab(Vec3::ONE).abs_diff_eq(Vec3::X, 1e-3));
        assert!(oklab(Vec3::ZERO).abs_diff_eq(Vec3::ZERO, 1e-6));
        let red = oklab(Vec3::X);
        // Lightness alone: grays differ, colors of one lightness don't.
        assert!(lab_distance(oklab(Vec3::ONE), oklab(Vec3::ZERO), 0.0) < 1e-3);
        assert!(lab_distance(red, oklab(Vec3::splat(0.5)), 0.0) > 0.2);
    }

    #[test]
    fn eigenvalues_of_flat_and_long_covariances() {
        // Axis-aligned: variances 9, 4, 1e-8 (very flat).
        let (l1, l2) = top_eigenvalues([4.0, 0.0, 0.0, 9.0, 0.0, 1e-8]);
        assert!(
            (l1 - 9.0).abs() < 1e-4 && (l2 - 4.0).abs() < 1e-4,
            "{l1} {l2}"
        );
        // Rotated about z by 30°.
        let r = Mat3::from_rotation_z(0.5);
        let c = r * Mat3::from_diagonal(Vec3::new(1.0, 25.0, 0.01)) * r.transpose();
        let (l1, l2) = top_eigenvalues([
            c.x_axis.x, c.y_axis.x, c.z_axis.x, c.y_axis.y, c.z_axis.y, c.z_axis.z,
        ]);
        assert!(
            (l1 - 25.0).abs() < 1e-3 && (l2 - 1.0).abs() < 1e-3,
            "{l1} {l2}"
        );
        // A ball.
        assert_eq!(top_eigenvalues([2.0, 0.0, 0.0, 2.0, 0.0, 2.0]), (2.0, 2.0));
    }

    #[test]
    fn values_are_seen_in_world_space_through_the_layer() {
        let mut d = doc(
            &[Vec3::new(0.8, 0.2, 0.2)],
            &[[2f32.ln(), 0.5f32.ln(), 0.1f32.ln()]],
        );
        d.layer_mut(0).transform = Trs {
            translation: Vec3::new(0.0, 5.0, 0.0),
            scale: Vec3::splat(3.0),
            ..Trs::default()
        };
        d.layer_mut(0).adjust.opacity = 0.5;
        let refs = References {
            center: Vec3::new(0.0, 1.0, 0.0),
            ..Default::default()
        };
        let v = Evaluator::new(&d, refs).values(0);
        assert!((v.get(Attribute::Size) - 6.0).abs() < 1e-3);
        assert!((v.get(Attribute::Area) - 6.0 * 1.5).abs() < 1e-2);
        assert!((v.get(Attribute::Elongation) - 4.0).abs() < 1e-3);
        assert!((v.get(Attribute::Height) - 5.0).abs() < 1e-5);
        assert!((v.get(Attribute::Distance) - 4.0).abs() < 1e-5);
        assert!((v.get(Attribute::Opacity) - sigmoid(2.0) * 0.5).abs() < 1e-5);
        assert!(v.get(Attribute::Hue).abs() < 1e-3);
        assert!((v.get(Attribute::Saturation) - 0.75).abs() < 1e-3);
        assert_eq!(v.get(Attribute::ViewDependence), 0.0);
    }

    #[test]
    fn rules_wrap_invert_and_combine() {
        let hue = Rule::new(Attribute::Hue, 330.0, 30.0);
        assert!(hue.matches(350.0) && hue.matches(10.0) && !hue.matches(180.0));
        let big = Rule {
            invert: true,
            ..Rule::new(Attribute::Size, 0.0, 1.0)
        };
        assert!(big.matches(2.0) && !big.matches(0.5));
        assert!(Rule::open(Attribute::Height).passes_all());
        assert!(!Rule::new(Attribute::Opacity, 0.1, 1.0).passes_all());

        // Reds that are large: only the last splat.
        let d = doc(
            &[
                Vec3::new(0.9, 0.1, 0.1),
                Vec3::new(0.1, 0.1, 0.9),
                Vec3::new(0.9, 0.2, 0.1),
            ],
            &[[-3.0; 3], [1.0; 3], [1.0; 3]],
        );
        let filter = AttributeFilter {
            rules: vec![hue, Rule::new(Attribute::Size, 1.0, OPEN)],
            references: References::default(),
        };
        assert!(filter.is_active());
        assert_eq!(filter.hits(&d), [0b100]);
    }

    #[test]
    fn similar_splats_by_color_size_and_distance() {
        let green = Vec3::new(0.2, 0.6, 0.25);
        let d = doc(
            &[green, green * 0.97, Vec3::new(0.6, 0.3, 0.2), green, green],
            &[[0.0; 3], [0.0; 3], [0.0; 3], [3.0; 3], [0.0; 3]],
        );
        let sample = Sample::new(&d, &[0]).unwrap();
        assert!(sample.color.abs_diff_eq(green, 1e-5));
        let mut similar = Similarity::default();
        // Colors alike: all but the brown one.
        assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b11011]);
        // And of about the same size: not the big one.
        similar.size = Some(2.0);
        assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b10011]);
        // And within 2 units of the first: not the last.
        similar.radius = Some(2.0);
        assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b00011]);
    }

    #[test]
    fn a_sample_is_what_the_camera_sees_first() {
        // Two opaque splats on the view axis: red in front, green behind.
        let (red, green) = (Vec3::new(0.9, 0.1, 0.1), Vec3::new(0.1, 0.9, 0.1));
        let mut d = doc(&[green, red], &[[0.0; 3], [0.0; 3]]);
        let splats = d.edit_splats(Touch::All).splats;
        splats
            .positions
            .copy_from_slice(&[[0.0, 0.0, -10.0], [0.0, 0.0, -2.0]]);
        splats.opacities.fill(6.0);
        let seen = Sample::seen(&d, &[0, 1], Mat4::IDENTITY).unwrap();
        assert!(seen.color.abs_diff_eq(red, 0.01), "{}", seen.color);
        assert!(seen.position.z > -2.1);
        // From the other side, green is in front.
        let behind = Mat4::from_rotation_y(PI) * Mat4::from_translation(Vec3::new(0.0, 0.0, 20.0));
        let seen = Sample::seen(&d, &[0, 1], behind).unwrap();
        assert!(seen.color.abs_diff_eq(green, 0.01), "{}", seen.color);
        // Unweighted by depth, both count.
        let both = Sample::new(&d, &[0, 1]).unwrap();
        assert!(both.color.abs_diff_eq((red + green) * 0.5, 0.01));
    }

    #[test]
    fn histograms_count_splats_and_find_their_bulk() {
        // 1000 splats at heights 0..1, and one far away.
        let n = 1001;
        let mut d = doc(&vec![Vec3::splat(0.5); n], &vec![[0.0; 3]; n]);
        let positions = d.edit_splats(Touch::All).splats.positions;
        for (i, p) in positions.iter_mut().enumerate() {
            *p = [0.0, i as f32 / 1000.0, 0.0];
        }
        positions[n - 1] = [0.0, 1000.0, 0.0];
        d.set_flags(&[3], crate::SplatState::SELECTED, true);
        let request = HistogramRequest::new(References::default(), 7);
        let hist = histograms(&d, &request);
        assert_eq!(hist.tag, 7);
        let h = hist.get(Attribute::Height).unwrap();
        assert_eq!(h.range, Some([0.0, 1000.0]));
        assert_eq!(h.total(), n as u64);
        assert_eq!(h.all[0], 1000);
        assert_eq!(h.selected[0], 1);
        // The bulk is in the first bin: look closer.
        let bulk = h.bulk_domain().unwrap();
        assert!(
            bulk[0] <= 0.0 && bulk[1] >= 1.0 && bulk[1] < 30.0,
            "{bulk:?}"
        );
        let mut closer = request.clone();
        closer.domains[Attribute::Height.index()] = Some(bulk);
        let hist = histograms(&d, &closer);
        let h = hist.get(Attribute::Height).unwrap();
        assert_eq!(h.outside, [0, 1]);
        assert_eq!(h.all.iter().sum::<u32>(), 1000);
        // Fixed domains stay put.
        let o = hist.get(Attribute::Opacity).unwrap();
        assert_eq!(o.domain, [0.0, 1.0]);
    }
}
