//! "Select similar": what a click on some splats sampled, and the filter
//! for the splats like it.

use glam::{Mat4, Vec3};

use super::{Attribute, AttributeFilter, Evaluator, References, Rule, SplatValues};
use crate::Document;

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
