//! A splat's attributes, worked out on the CPU: the reference for the GPU's
//! (`attributes.wgsl` in gw-render).

use std::f32::consts::PI;

use glam::{Mat3, Mat4, Vec3};

use super::{Attribute, References, hsv, lab_distance, oklab};
use crate::Document;
use crate::encoding::sh_dc_to_rgb;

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
pub(crate) struct Evaluator<'a> {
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
    pub(crate) fn new(doc: &'a Document, references: References) -> Self {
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
    pub(crate) fn values(&self, i: usize) -> SplatValues {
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

        let drawn = cloud.gaussian(i);
        v[Attribute::Opacity.index()] = drawn.opacity * layer.opacity;

        let m = Mat3::from_mat4(layer.model) * drawn.axes();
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
pub fn view_dependence(rest: impl ExactSizeIterator<Item = f32> + Clone, color: Mat3) -> f32 {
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

/// The two largest eigenvalues of a symmetric 3×3 matrix given as its
/// upper triangle (xx, xy, xz, yy, yz, zz), for a covariance (positive
/// semi-definite). Exact for these two even when the third is tiny, which
/// a covariance stored in f32 can't resolve anyway.
pub(crate) fn top_eigenvalues([a, b, c, d, e, f]: [f32; 6]) -> (f32, f32) {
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
