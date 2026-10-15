//! Color touch-ups: painting splats toward a color, e.g. to fix leaves or
//! roof tiles that picked up the sky's color.
//!
//! Colors here are display colors (0..1, sRGB-encoded as 3DGS stores them),
//! after the splat's layer color adjustment. An edit changes the
//! view-independent color (SH DC) and can fade the view-dependent rest,
//! which is often where stray sky reflections live.

use glam::{Mat3, Vec3};

use crate::primitive::{rgb_to_sh_dc, sh_dc_to_rgb};
use crate::{Command, Document};

/// Rec. 709 luma weights.
const LUMA: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);

/// How a painted splat's color moves toward the paint color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintMode {
    /// Toward the paint color itself.
    #[default]
    Paint,
    /// Toward the paint color's hue and saturation at the splat's own
    /// brightness, so shading and texture stay.
    Tint,
}

impl PaintMode {
    pub const ALL: [Self; 2] = [Self::Paint, Self::Tint];

    pub fn label(self) -> &'static str {
        match self {
            Self::Paint => "Paint",
            Self::Tint => "Tint",
        }
    }
}

/// What a stroke paints with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    /// Display color, 0..1.
    pub color: Vec3,
    pub mode: PaintMode,
    /// How far a fully painted splat moves toward the target, 0..1.
    pub strength: f32,
    /// How much of the view-dependent color a fully painted splat loses, 0..1.
    pub flatten: f32,
}

impl Default for Paint {
    fn default() -> Self {
        Self {
            color: Vec3::new(0.25, 0.4, 0.2),
            mode: PaintMode::Paint,
            strength: 0.8,
            flatten: 1.0,
        }
    }
}

impl Paint {
    /// The display color `base` becomes when painted with weight `w` (0..1,
    /// the brush falloff; [`Paint::strength`] is applied on top).
    pub fn apply(&self, base: Vec3, w: f32) -> Vec3 {
        let target = match self.mode {
            PaintMode::Paint => self.color,
            PaintMode::Tint => tint(base, self.color),
        };
        base.lerp(target, (w * self.strength).clamp(0.0, 1.0))
    }

    /// Factor for the view-dependent SH coefficients at weight `w`.
    pub fn rest_factor(&self, w: f32) -> f32 {
        1.0 - (w * self.strength * self.flatten).clamp(0.0, 1.0)
    }
}

/// How the renderer shows a paint stroke in progress: the splats it hit so
/// far, drawn painted (at full brush weight).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintPreview {
    pub paint: Paint,
    /// Only selected splats get paint.
    pub only_selected: bool,
}

/// `color`'s hue and saturation at `base`'s luma, desaturated as needed to
/// stay displayable.
pub fn tint(base: Vec3, color: Vec3) -> Vec3 {
    let luma = base.dot(LUMA).clamp(0.0, 1.0);
    let color_luma = color.dot(LUMA);
    if color_luma < 1e-4 {
        return Vec3::splat(luma);
    }
    let t = color * (luma / color_luma);
    let max = t.max_element();
    if max <= 1.0 {
        return t;
    }
    // Pull toward gray until the brightest channel fits.
    let gray = Vec3::splat(luma);
    gray + (t - gray) * ((1.0 - luma) / (max - luma).max(1e-6))
}

/// Brush falloff: 1 within `hardness` of the radius, easing to 0 at `d = 1`
/// (`d` = distance from the stroke / brush radius).
pub fn falloff(d: f32, hardness: f32) -> f32 {
    let h = hardness.clamp(0.0, 1.0);
    if d <= h {
        return 1.0;
    }
    if d >= 1.0 {
        return 0.0;
    }
    let t = (d - h) / (1.0 - h);
    // Smoothstep from 1 down to 0.
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// The layer color matrices (local → display) and their inverses, per layer.
fn layer_colors(doc: &Document) -> Vec<(Mat3, Mat3)> {
    doc.layers
        .iter()
        .map(|l| {
            let m = l.adjust.matrix();
            // A fully desaturated layer can't be inverted: paint its stored
            // colors as they are.
            if m.determinant().abs() < 1e-6 {
                (Mat3::IDENTITY, Mat3::IDENTITY)
            } else {
                (m, m.inverse())
            }
        })
        .collect()
}

/// The opacity-weighted average display color of splats `indices` (each
/// also weighted by `weights`), view-independent part only. `None` if they
/// have no weight at all.
pub fn average_color(doc: &Document, indices: &[u32], weights: &[f32]) -> Option<Vec3> {
    let colors = layer_colors(doc);
    let (mut sum, mut total) = (Vec3::ZERO, 0.0);
    for (&i, &w) in indices.iter().zip(weights) {
        let i = i as usize;
        let alpha = 1.0 / (1.0 + (-doc.splats.opacities[i]).exp());
        let m = colors[doc.layer_of[i] as usize].0;
        let rgb = (m * sh_dc_to_rgb(doc.splats.sh_dc[i])).clamp(Vec3::ZERO, Vec3::ONE);
        sum += rgb * alpha * w;
        total += alpha * w;
    }
    (total > 1e-6).then(|| sum / total)
}

/// Paints splats `indices` with weights `weights` (0..1 each), as one
/// undoable edit.
pub struct PaintSplats {
    name: String,
    paint: Paint,
    indices: Vec<u32>,
    weights: Vec<f32>,
    /// Their SH DC and rest from before, while the edit is applied.
    before: Option<(Vec<[f32; 3]>, Vec<f32>)>,
}

impl PaintSplats {
    /// Returns `None` if nothing would change (no splat with any weight).
    pub fn new(
        name: impl Into<String>,
        paint: Paint,
        indices: Vec<u32>,
        weights: Vec<f32>,
    ) -> Option<Self> {
        assert_eq!(indices.len(), weights.len());
        let (indices, weights): (Vec<u32>, Vec<f32>) = indices
            .into_iter()
            .zip(weights)
            .filter(|&(_, w)| w > 0.0)
            .unzip();
        (!indices.is_empty() && paint.strength > 0.0).then(|| Self {
            name: name.into(),
            paint,
            indices,
            weights,
            before: None,
        })
    }

    /// Number of splats painted.
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

impl Command for PaintSplats {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let n = doc.splats.sh_rest_count;
        let colors = layer_colors(doc);
        let mut dc = Vec::with_capacity(self.indices.len());
        let mut rest = Vec::with_capacity(self.indices.len() * n);
        for (&i, &w) in self.indices.iter().zip(&self.weights) {
            let i = i as usize;
            dc.push(doc.splats.sh_dc[i]);
            let (m, inverse) = colors[doc.layer_of[i] as usize];
            let base = m * sh_dc_to_rgb(doc.splats.sh_dc[i]);
            let painted = self.paint.apply(base, w);
            doc.splats.sh_dc[i] = rgb_to_sh_dc(inverse * painted);

            let coeffs = &mut doc.splats.sh_rest[i * n..(i + 1) * n];
            rest.extend_from_slice(coeffs);
            let k = self.paint.rest_factor(w);
            if k != 1.0 {
                coeffs.iter_mut().for_each(|c| *c *= k);
            }
        }
        self.before = Some((dc, rest));
        doc.dirty.splats.mark_indices(&self.indices);
    }

    fn revert(&mut self, doc: &mut Document) {
        let Some((dc, rest)) = self.before.take() else {
            return;
        };
        let n = doc.splats.sh_rest_count;
        for (k, &i) in self.indices.iter().enumerate() {
            let i = i as usize;
            doc.splats.sh_dc[i] = dc[k];
            doc.splats.sh_rest[i * n..(i + 1) * n].copy_from_slice(&rest[k * n..(k + 1) * n]);
        }
        doc.dirty.splats.mark_indices(&self.indices);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColorAdjust, History, SplatCloud};

    fn doc(colors: &[Vec3]) -> Document {
        let mut cloud = SplatCloud::with_capacity(colors.len(), 9);
        for &c in colors {
            cloud.positions.push([0.0; 3]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push(rgb_to_sh_dc(c));
            cloud.sh_rest.extend([0.1; 9]);
        }
        Document::new(cloud, "test")
    }

    fn rgb(doc: &Document, i: usize) -> Vec3 {
        sh_dc_to_rgb(doc.splats.sh_dc[i])
    }

    #[test]
    fn paints_with_weights_and_undoes_exactly() {
        let sky = Vec3::new(0.9, 0.95, 1.0);
        let mut doc = doc(&[sky, sky, sky]);
        let before = (doc.splats.sh_dc.clone(), doc.splats.sh_rest.clone());
        let paint = Paint {
            color: Vec3::new(0.2, 0.5, 0.1),
            mode: PaintMode::Paint,
            strength: 1.0,
            flatten: 1.0,
        };
        let cmd = PaintSplats::new("Paint", paint, vec![0, 2], vec![1.0, 0.5]).unwrap();
        let mut history = History::default();
        history.execute(&mut doc, Box::new(cmd));
        assert!(rgb(&doc, 0).abs_diff_eq(paint.color, 1e-5));
        assert!(rgb(&doc, 1).abs_diff_eq(sky, 1e-5));
        assert!(rgb(&doc, 2).abs_diff_eq(sky.lerp(paint.color, 0.5), 1e-5));
        // Fully painted: no view-dependent color left; half: half of it.
        assert!(doc.splats.sh_rest[..9].iter().all(|&c| c == 0.0));
        assert!((doc.splats.sh_rest[18] - 0.05).abs() < 1e-6);
        assert!(!doc.dirty.splats.is_empty());

        history.undo(&mut doc);
        assert_eq!(doc.splats.sh_dc, before.0);
        assert_eq!(doc.splats.sh_rest, before.1);
    }

    #[test]
    fn zero_weights_change_nothing() {
        let paint = Paint::default();
        assert!(PaintSplats::new("Paint", paint, vec![0, 1], vec![0.0, 0.0]).is_none());
    }

    #[test]
    fn tint_keeps_brightness() {
        let base = Vec3::new(0.3, 0.3, 0.3);
        let t = tint(base, Vec3::new(1.0, 0.0, 0.0));
        assert!((t.dot(LUMA) - 0.3).abs() < 1e-5);
        assert!(t.x > t.y && t.y == t.z);
        // Too bright for the hue: desaturated, never above 1.
        let t = tint(Vec3::splat(0.9), Vec3::new(0.0, 0.0, 1.0));
        assert!(t.max_element() <= 1.0 + 1e-6);
        assert!((t.dot(LUMA) - 0.9).abs() < 1e-5);
        assert_eq!(tint(base, Vec3::ZERO), base);
    }

    #[test]
    fn paints_display_colors_through_the_layer_adjustment() {
        let mut doc = doc(&[Vec3::splat(0.5)]);
        doc.layers[0].adjust = ColorAdjust {
            brightness: 0.5,
            ..Default::default()
        };
        let m = doc.layers[0].adjust.matrix();
        let paint = Paint {
            color: Vec3::new(0.2, 0.4, 0.3),
            strength: 1.0,
            ..Default::default()
        };
        let mut cmd = PaintSplats::new("Paint", paint, vec![0], vec![1.0]).unwrap();
        cmd.apply(&mut doc);
        // Shown through the layer's adjustment, it's the paint color.
        assert!((m * rgb(&doc, 0)).abs_diff_eq(paint.color, 1e-4));
        let avg = average_color(&doc, &[0], &[1.0]).unwrap();
        assert!(avg.abs_diff_eq(paint.color, 1e-4));
    }

    #[test]
    fn falloff_is_smooth() {
        assert_eq!(falloff(0.2, 0.5), 1.0);
        assert_eq!(falloff(1.0, 0.5), 0.0);
        assert!((falloff(0.75, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(falloff(0.5, 1.0), 1.0);
        assert_eq!(falloff(1.2, 1.0), 0.0);
    }
}
