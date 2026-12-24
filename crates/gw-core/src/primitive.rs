//! Generating splats: flat Gaussians laid on surfaces, for primitives such as
//! planes and boxes, and for patches over holes (Fill).
//!
//! The shapes and what covers them are gw-maths's
//! ([`gw_maths::primitive`]), re-exported here: [`surfels_to_cloud`] makes
//! splats of its [`Surfel`]s and [`to_mesh`] a mesh's primitive of its
//! [`Triangles`]. A [`SelectionSample`] is what they're fitted to.

use std::sync::Arc;

use glam::{Quat, Vec3};
use gw_maths::median;
pub use gw_maths::primitive::{
    ColorSource, MeshDetail, Shape, SplatStyle, StoredSplat, Surfel, Triangles, colors,
};

use crate::encoding::{sh_dc_to_rgb, sigmoid};
use crate::layer::extract_world;
use crate::mesh::{Material, Primitive};
use crate::sampling::Rng;
use crate::{Snapshot, SplatCloud};

/// Turns `surfels` into splats, the `i`th colored `colors[i]` (RGB, 0..1).
/// The splats have no view-dependent color (`sh_rest_count` 0).
pub fn surfels_to_cloud(surfels: &[Surfel], colors: &[Vec3], style: &SplatStyle) -> SplatCloud {
    assert_eq!(surfels.len(), colors.len(), "one color per surfel");
    let mut cloud = SplatCloud::with_capacity(surfels.len(), 0);
    for (surfel, &color) in surfels.iter().zip(colors) {
        let splat = surfel.splat(color, style);
        cloud.positions.push(splat.position);
        cloud.scales.push(splat.scale);
        cloud.rotations.push(splat.rotation);
        cloud.opacities.push(splat.opacity);
        cloud.sh_dc.push(splat.sh_dc);
    }
    cloud
}

/// `triangles` as a mesh's primitive.
pub fn to_mesh(triangles: Triangles, material: Arc<Material>) -> Primitive {
    let Triangles {
        positions,
        normals,
        uvs,
        indices,
    } = triangles;
    let mut primitive = Primitive::new(positions, Some(normals), indices, material);
    primitive.uvs[0] = Some(uvs);
    primitive
}

/// What generated splats can borrow from the selection.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionSample {
    /// Colors (RGB, 0..1, the view-independent part) of up to a few thousand
    /// selected splats, picked at random in proportion to their opacity, with
    /// their layers' color adjustments applied.
    pub colors: Vec<Vec3>,
    /// World-space centers of the same splats.
    pub positions: Vec<Vec3>,
    /// The opacity-weighted average of all sampled colors.
    pub mean_color: Vec3,
    /// Median in-surface size (standard deviation) of the sampled splats in
    /// world space: the geometric mean of their two largest scales.
    pub median_size: f32,
}

impl SelectionSample {
    /// The box (min, max) holding the bulk of the sampled splats, in a frame
    /// turned by `rotation` (so in the coordinates `rotation⁻¹ · world`).
    ///
    /// Outliers (floaters, splats far behind a box selection, big splats
    /// touching it with an edge) don't count: see [`gw_maths::even_range`].
    pub fn bounds_in(&self, rotation: Quat) -> (Vec3, Vec3) {
        gw_maths::even_bounds(&self.positions, rotation)
    }

    /// Samples up to `max` points of the selection: selected splats, and
    /// points spread evenly over the selected mesh faces (half each when
    /// both are selected); `None` if nothing is selected.
    pub fn new(doc: &Snapshot, max: usize, seed: u64) -> Option<Self> {
        let selected = doc.selected_indices();
        let faces = crate::paint::selected_face_surface(doc);
        let face_max = match (selected.is_empty(), faces.is_empty()) {
            (true, true) => return None,
            (_, true) => 0,
            (true, _) => max,
            _ => max / 2,
        };
        let mut rng = Rng::new(seed);
        let mut out = Self {
            colors: Vec::new(),
            positions: Vec::new(),
            mean_color: Vec3::ZERO,
            median_size: 0.0,
        };
        let (mut sum, mut weight) = (Vec3::ZERO, 0.0);
        if !selected.is_empty() {
            let max = max - face_max;
            // Fainter splats are picked less often: they are mostly blur and
            // floaters, and contribute less to what the surface looks like.
            let mut picked = Vec::with_capacity(max.min(selected.len()));
            let mut tries = 0;
            while picked.len() < max.min(selected.len()) && tries < max * 20 {
                tries += 1;
                let i = selected[rng.below(selected.len())];
                if rng.unit() < sigmoid(doc.splats().opacities[i as usize]) {
                    picked.push(i);
                }
            }
            if picked.is_empty() {
                picked.push(selected[0]);
            }
            let world = extract_world(doc, &picked);
            for (dc, &o) in world.sh_dc.iter().zip(&world.opacities) {
                let c = sh_dc_to_rgb(*dc);
                let w = sigmoid(o);
                sum += c * w;
                weight += w;
                out.colors.push(c.clamp(Vec3::ZERO, Vec3::ONE));
            }
            out.positions
                .extend(world.positions.iter().map(|&p| Vec3::from(p)));
            let mut sizes: Vec<f32> = world
                .scales
                .iter()
                .map(|s| {
                    let mut s = Vec3::from(*s).exp().to_array();
                    s.sort_by(f32::total_cmp);
                    (s[1] * s[2]).sqrt()
                })
                .collect();
            out.median_size = median(&mut sizes).unwrap_or(0.0);
        }
        if !faces.is_empty() {
            // Triangles picked in proportion to their area, points uniform
            // in them: an even spread, as `bounds_in` expects.
            let mut total = 0.0;
            let cumulative: Vec<f32> = faces
                .iter()
                .map(|t| {
                    total += t.area();
                    total
                })
                .collect();
            for _ in 0..face_max {
                let r = rng.unit() * total;
                let t = &faces[cumulative.partition_point(|&c| c < r).min(faces.len() - 1)];
                let (u, v) = (rng.unit(), rng.unit());
                // Folding the unit square onto the triangle keeps it uniform.
                let (u, v) = if u + v > 1.0 {
                    (1.0 - u, 1.0 - v)
                } else {
                    (u, v)
                };
                let w = [1.0 - u - v, u, v];
                let at = |values: [Vec3; 3]| (0..3).map(|k| values[k] * w[k]).sum::<Vec3>();
                let color = at(t.colors).clamp(Vec3::ZERO, Vec3::ONE);
                out.positions.push(at(t.corners));
                out.colors.push(color);
                sum += color;
                weight += 1.0;
            }
            if selected.is_empty() {
                // No splats to match: about 20 000 splats over the faces.
                out.median_size = (total / 20_000.0).sqrt() * SplatStyle::default().size;
            }
        }
        out.mean_color = (sum / weight.max(1e-6)).clamp(Vec3::ZERO, Vec3::ONE);
        Some(out)
    }
}

#[cfg(test)]
mod tests;
