//! Generating splats: flat Gaussians laid on surfaces, for primitives such as
//! planes and boxes (and later for patching holes in scanned surfaces).
//!
//! Generation happens in two steps. A [`Shape`] is sampled into [`Surfel`]s
//! (surface elements: a point, an orientation and a footprint), which
//! [`surfels_to_cloud`] then turns into splats with the given colors.
//! [`Shape::triangles`] makes the same shapes as triangle meshes instead.

use std::f32::consts::{PI, TAU};

use glam::{Quat, Vec2, Vec3};

use crate::bounds::even_range;
use crate::{Document, SplatCloud, layer::extract_world};

mod mesh;

pub use mesh::MeshDetail;

/// Zeroth-order spherical-harmonic basis constant.
const SH_C0: f32 = 0.282_094_8;

/// One flat splat to generate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surfel {
    pub position: Vec3,
    /// Orientation of the splat: its local X and Y lie in the surface, Z is
    /// the surface normal.
    pub rotation: Quat,
    /// Distance to neighbouring surfels along local X and Y. The splat's size
    /// is a multiple of this ([`SplatStyle::size`]).
    pub spacing: Vec2,
}

/// How generated splats look, apart from their color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplatStyle {
    /// Standard deviation in the surface, as a multiple of the spacing. Around
    /// 0.7 neighbouring splats blend into a closed, even surface; much less
    /// leaves gaps, much more blurs.
    pub size: f32,
    /// Standard deviation across the surface, as a multiple of the in-surface one.
    pub thickness: f32,
    /// Opacity, 0..1.
    pub opacity: f32,
}

impl Default for SplatStyle {
    fn default() -> Self {
        Self {
            size: 0.7,
            thickness: 0.1,
            opacity: 0.95,
        }
    }
}

/// The SH DC coefficients that render as `rgb` (0..1, as stored in images).
pub fn rgb_to_sh_dc(rgb: Vec3) -> [f32; 3] {
    ((rgb - Vec3::splat(0.5)) / SH_C0).into()
}

/// The color that SH DC coefficients `dc` render as, view-independent part only.
pub fn sh_dc_to_rgb(dc: [f32; 3]) -> Vec3 {
    Vec3::splat(0.5) + Vec3::from(dc) * SH_C0
}

/// Opacity `p` (0..1) as stored: before the sigmoid, as in 3DGS files.
pub fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-4, 1.0 - 1e-4);
    (p / (1.0 - p)).ln()
}

/// A stored opacity `x` as the opacity it renders with (0..1).
pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Turns `surfels` into splats, the `i`th colored `colors[i]` (RGB, 0..1).
/// The splats have no view-dependent color (`sh_rest_count` 0).
pub fn surfels_to_cloud(surfels: &[Surfel], colors: &[Vec3], style: &SplatStyle) -> SplatCloud {
    assert_eq!(surfels.len(), colors.len(), "one color per surfel");
    let mut cloud = SplatCloud::with_capacity(surfels.len(), 0);
    let opacity = logit(style.opacity);
    for (s, &color) in surfels.iter().zip(colors) {
        let sigma = s.spacing * style.size;
        let normal = sigma.x.min(sigma.y) * style.thickness;
        cloud.positions.push(s.position.into());
        cloud
            .scales
            .push([sigma.x.ln(), sigma.y.ln(), normal.max(1e-7).ln()]);
        let q = s.rotation.normalize();
        cloud.rotations.push([q.w, q.x, q.y, q.z]);
        cloud.opacities.push(opacity);
        cloud
            .sh_dc
            .push(rgb_to_sh_dc(color.clamp(Vec3::ZERO, Vec3::ONE)));
    }
    cloud
}

/// A surface to cover with splats, centered on the origin. Planar shapes lie
/// in the XZ plane with +Y as their front (the way `bounds::principal_frame`
/// orients a flat selection), so a plane fitted to a patch of ground faces up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// `width` along X, `depth` along Z.
    Plane {
        width: f32,
        depth: f32,
    },
    Disc {
        radius: f32,
    },
    /// The surface of a box with these full extents.
    Box {
        size: Vec3,
    },
    Sphere {
        radius: f32,
    },
    /// Upright along Y, with caps.
    Cylinder {
        radius: f32,
        height: f32,
    },
}

impl Shape {
    /// Surface area, for estimating how many splats a spacing gives.
    pub fn area(&self) -> f32 {
        match *self {
            Self::Plane { width, depth } => width * depth,
            Self::Disc { radius } => PI * radius * radius,
            Self::Box { size } => 2.0 * (size.x * size.y + size.y * size.z + size.z * size.x),
            Self::Sphere { radius } => 4.0 * PI * radius * radius,
            Self::Cylinder { radius, height } => TAU * radius * (radius + height),
        }
    }

    /// Roughly how many surfels [`Shape::surfels`] makes at this spacing.
    pub fn estimate_count(&self, spacing: f32) -> usize {
        (self.area() / (spacing * spacing).max(1e-12)).ceil() as usize
    }

    /// Covers the surface with surfels about `spacing` apart. `jitter` (0..1,
    /// a fraction of the spacing) moves each one randomly within the surface,
    /// so the regular pattern doesn't show; `seed` picks the random numbers.
    pub fn surfels(&self, spacing: f32, jitter: f32, seed: u64) -> Vec<Surfel> {
        let spacing = spacing.max(1e-6);
        let mut out = Vec::with_capacity(self.estimate_count(spacing));
        // The rotation laying a splat's XY (Z = normal) into the XZ plane, facing +Y.
        let face_up = Quat::from_rotation_x(-PI / 2.0);
        match *self {
            Self::Plane { width, depth } => {
                grid(&mut out, Vec2::new(width, depth), spacing, |p| {
                    (Vec3::new(p.x, 0.0, p.y), face_up)
                });
            }
            Self::Disc { radius } => disc(&mut out, radius, spacing, Vec3::ZERO, face_up),
            Self::Box { size } => {
                let h = size * 0.5;
                // Each face: its normal, two in-face axes (right-handed with
                // the normal) and their lengths.
                let faces = [
                    (Vec3::X, Vec3::Y, Vec3::Z, size.y, size.z, h.x),
                    (Vec3::NEG_X, Vec3::Z, Vec3::Y, size.z, size.y, h.x),
                    (Vec3::Y, Vec3::Z, Vec3::X, size.z, size.x, h.y),
                    (Vec3::NEG_Y, Vec3::X, Vec3::Z, size.x, size.z, h.y),
                    (Vec3::Z, Vec3::X, Vec3::Y, size.x, size.y, h.z),
                    (Vec3::NEG_Z, Vec3::Y, Vec3::X, size.y, size.x, h.z),
                ];
                for (n, u, v, lu, lv, offset) in faces {
                    let rotation = Quat::from_mat3(&glam::Mat3::from_cols(u, v, n));
                    grid(&mut out, Vec2::new(lu, lv), spacing, |p| {
                        (n * offset + u * p.x + v * p.y, rotation)
                    });
                }
            }
            Self::Sphere { radius } => {
                // A Fibonacci sphere spreads points evenly with no poles.
                let n = self.estimate_count(spacing).max(4);
                let step = (4.0 * PI / n as f32).sqrt() * radius;
                for i in 0..n {
                    let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
                    let r = (1.0 - y * y).sqrt();
                    let theta = PI * (3.0 - 5f32.sqrt()) * i as f32;
                    let normal = Vec3::new(r * theta.cos(), y, r * theta.sin());
                    out.push(Surfel {
                        position: normal * radius,
                        rotation: facing(normal),
                        spacing: Vec2::splat(step),
                    });
                }
            }
            Self::Cylinder { radius, height } => {
                let around = (TAU * radius / spacing).ceil().max(3.0) as usize;
                let rows = (height / spacing).ceil().max(1.0) as usize;
                let step = Vec2::new(TAU * radius / around as f32, height / rows as f32);
                for row in 0..rows {
                    // Offset every other row by half a step: a staggered,
                    // more even pattern.
                    let shift = if row % 2 == 0 { 0.0 } else { 0.5 };
                    for k in 0..around {
                        let a = (k as f32 + shift) * TAU / around as f32;
                        let normal = Vec3::new(a.cos(), 0.0, a.sin());
                        let y = (row as f32 + 0.5) * step.y - height * 0.5;
                        // Local X around the cylinder, Y along it.
                        let tangent = Vec3::new(-a.sin(), 0.0, a.cos());
                        let rotation = Quat::from_mat3(&glam::Mat3::from_cols(
                            tangent,
                            normal.cross(tangent),
                            normal,
                        ));
                        out.push(Surfel {
                            position: normal * radius + Vec3::Y * y,
                            rotation,
                            spacing: step,
                        });
                    }
                }
                let top = Vec3::Y * height * 0.5;
                disc(&mut out, radius, spacing, top, face_up);
                disc(
                    &mut out,
                    radius,
                    spacing,
                    -top,
                    Quat::from_rotation_x(PI / 2.0),
                );
            }
        }
        if jitter > 0.0 {
            let mut rng = Rng::new(seed);
            for s in &mut out {
                let offset = Vec2::new(rng.signed(), rng.signed()) * s.spacing * (0.5 * jitter);
                let shift = s.rotation * Vec3::new(offset.x, offset.y, 0.0);
                s.position = self.project(s.position + shift, s.rotation * Vec3::Z);
            }
        }
        out
    }

    /// Moves `p`, jittered from a surfel with this `normal`, back onto curved
    /// surfaces (the sphere and the cylinder's side), so jitter doesn't lift
    /// splats off them. Flat surfaces keep it as it is.
    fn project(&self, p: Vec3, normal: Vec3) -> Vec3 {
        match *self {
            Self::Sphere { radius } => p.normalize_or(Vec3::Y) * radius,
            Self::Cylinder { radius, .. } if normal.y.abs() < 0.5 => {
                let r = Vec2::new(p.x, p.z).normalize_or(Vec2::X) * radius;
                Vec3::new(r.x, p.y, r.y)
            }
            _ => p,
        }
    }
}

/// A rotation whose Z axis is `normal`.
fn facing(normal: Vec3) -> Quat {
    Quat::from_rotation_arc(Vec3::Z, normal)
}

/// Surfels on an `extent.x` × `extent.y` rectangle centered on the origin,
/// placed by `place` (rectangle point → position and rotation).
fn grid(out: &mut Vec<Surfel>, extent: Vec2, spacing: f32, place: impl Fn(Vec2) -> (Vec3, Quat)) {
    let nx = (extent.x / spacing).ceil().max(1.0) as usize;
    let ny = (extent.y / spacing).ceil().max(1.0) as usize;
    // Stretch the spacing a little so the grid fills the rectangle exactly.
    let step = Vec2::new(extent.x / nx as f32, extent.y / ny as f32);
    for j in 0..ny {
        for i in 0..nx {
            let p = (Vec2::new(i as f32, j as f32) + 0.5) * step - extent * 0.5;
            let (position, rotation) = place(p);
            out.push(Surfel {
                position,
                rotation,
                spacing: step,
            });
        }
    }
}

/// Surfels on a disc of `radius` in the XZ plane around `center`, in a
/// sunflower (Vogel) spiral: even spacing without rings or a grid pattern.
fn disc(out: &mut Vec<Surfel>, radius: f32, spacing: f32, center: Vec3, rotation: Quat) {
    let n = (PI * radius * radius / (spacing * spacing)).ceil().max(1.0) as usize;
    let step = (PI / n as f32).sqrt() * radius;
    let golden = PI * (3.0 - 5f32.sqrt());
    for i in 0..n {
        let r = radius * ((i as f32 + 0.5) / n as f32).sqrt();
        let a = i as f32 * golden;
        out.push(Surfel {
            position: center + Vec3::new(r * a.cos(), 0.0, r * a.sin()),
            rotation,
            spacing: Vec2::splat(step),
        });
    }
}

/// Where generated splats get their colors.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorSource {
    /// One color (RGB, 0..1).
    Solid(Vec3),
    /// Each splat takes a random one of these, e.g. colors sampled from the
    /// splats around a hole, so the patch gets a similar texture.
    Palette(Vec<Vec3>),
}

/// One color per splat from `source`, each brightness scaled by a random
/// factor in `1 ± variation`.
pub fn colors(source: &ColorSource, count: usize, variation: f32, seed: u64) -> Vec<Vec3> {
    // A different stream from the positions' jitter.
    let mut rng = Rng::new(seed ^ 0x9e37_79b9_7f4a_7c15);
    (0..count)
        .map(|_| {
            let base = match source {
                ColorSource::Solid(c) => *c,
                ColorSource::Palette(p) if p.is_empty() => Vec3::splat(0.5),
                ColorSource::Palette(p) => p[rng.below(p.len())],
            };
            base * (1.0 + variation * rng.signed())
        })
        .collect()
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
    /// Outliers don't count: floaters, splats far behind a box selection, or
    /// big splats that only touch the selection with their edge would make a
    /// plain bounding box much too large. So this takes the 2nd–98th
    /// percentile on each axis, widened to where an evenly filled box with
    /// those percentiles would end.
    pub fn bounds_in(&self, rotation: Quat) -> (Vec3, Vec3) {
        let inverse = rotation.inverse();
        let local: Vec<Vec3> = self.positions.iter().map(|&p| inverse * p).collect();
        let (mut min, mut max) = (Vec3::ZERO, Vec3::ZERO);
        for axis in 0..3 {
            let mut values: Vec<f32> = local.iter().map(|p| p[axis]).collect();
            if let Some((lo, hi)) = even_range(&mut values) {
                min[axis] = lo;
                max[axis] = hi;
            }
        }
        (min, max)
    }

    /// Samples up to `max` points of the selection: selected splats, and
    /// points spread evenly over the selected mesh faces (half each when
    /// both are selected); `None` if nothing is selected.
    pub fn new(doc: &Document, max: usize, seed: u64) -> Option<Self> {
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
            let mid = sizes.len() / 2;
            out.median_size = *sizes.select_nth_unstable_by(mid, f32::total_cmp).1;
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

/// A small, fast pseudo-random generator (SplitMix64): reproducible from its
/// seed, which is all generation needs.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in 0..1.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in -1..1.
    pub fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }

    /// Uniform in 0..n.
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) const SHAPES: [Shape; 5] = [
        Shape::Plane {
            width: 2.0,
            depth: 1.0,
        },
        Shape::Disc { radius: 1.0 },
        Shape::Box {
            size: Vec3::new(1.0, 2.0, 0.5),
        },
        Shape::Sphere { radius: 1.0 },
        Shape::Cylinder {
            radius: 0.5,
            height: 2.0,
        },
    ];

    /// Signed distance-like test: how far `p` is from the shape's surface.
    pub(super) fn off_surface(shape: &Shape, p: Vec3) -> f32 {
        match *shape {
            Shape::Plane { .. } | Shape::Disc { .. } => p.y.abs(),
            Shape::Box { size } => {
                // On a box surface, at least one coordinate is at its face.
                let d = p.abs() - size * 0.5;
                d.max_element().abs()
            }
            Shape::Sphere { radius } => (p.length() - radius).abs(),
            Shape::Cylinder { radius, height } => {
                let side = (Vec2::new(p.x, p.z).length() - radius).abs();
                let cap = (p.y.abs() - height * 0.5).abs();
                side.min(cap)
            }
        }
    }

    #[test]
    fn surfels_lie_on_the_surface_and_match_the_estimate() {
        let spacing = 0.05;
        for shape in SHAPES {
            for jitter in [0.0, 0.5] {
                let surfels = shape.surfels(spacing, jitter, 7);
                let estimate = shape.estimate_count(spacing) as f32;
                let n = surfels.len() as f32;
                assert!(
                    (n - estimate).abs() < estimate * 0.15,
                    "{shape:?}: {n} vs {estimate}"
                );
                for s in &surfels {
                    assert!(off_surface(&shape, s.position) < 1e-4, "{shape:?} {s:?}");
                    // Splats are spaced about as asked.
                    assert!(s.spacing.min_element() > spacing * 0.7, "{shape:?} {s:?}");
                    assert!(s.spacing.max_element() < spacing * 1.3, "{shape:?} {s:?}");
                }
            }
        }
    }

    #[test]
    fn normals_point_outwards() {
        for shape in SHAPES {
            for s in shape.surfels(0.1, 0.0, 1) {
                let normal = s.rotation * Vec3::Z;
                let outward = match shape {
                    Shape::Plane { .. } | Shape::Disc { .. } => Vec3::Y,
                    _ => s.position,
                };
                assert!(normal.dot(outward) > 0.0, "{shape:?} {s:?}");
            }
        }
    }

    #[test]
    fn a_plane_is_covered_evenly() {
        // Sum each splat's footprint at test points between the splats: with
        // the default size there are no gaps and no strong ripples.
        let shape = Shape::Plane {
            width: 1.0,
            depth: 1.0,
        };
        let style = SplatStyle::default();
        let surfels = shape.surfels(0.1, 0.0, 0);
        let mut values = Vec::new();
        for i in 0..20 {
            for j in 0..20 {
                // Keep away from the borders, which are softer by design.
                let p = Vec2::new(-0.3, -0.3) + Vec2::new(i as f32, j as f32) * 0.03;
                let mut transmittance = 1.0;
                for s in &surfels {
                    let sigma = s.spacing * style.size;
                    let d = (Vec2::new(s.position.x, s.position.z) - p) / sigma;
                    transmittance *= 1.0 - style.opacity * (-0.5 * d.length_squared()).exp();
                }
                values.push(1.0 - transmittance);
            }
        }
        let min = values.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(min > 0.97, "coverage {min}");
    }

    #[test]
    fn cloud_has_the_requested_colors_and_shape() {
        let surfels = Shape::Plane {
            width: 1.0,
            depth: 1.0,
        }
        .surfels(0.5, 0.0, 0);
        let red = Vec3::new(1.0, 0.0, 0.0);
        let cols = colors(&ColorSource::Solid(red), surfels.len(), 0.0, 0);
        let style = SplatStyle::default();
        let cloud = surfels_to_cloud(&surfels, &cols, &style);
        assert_eq!(cloud.len(), 4);
        assert_eq!(cloud.sh_rest_count, 0);
        assert!(sh_dc_to_rgb(cloud.sh_dc[0]).abs_diff_eq(red, 1e-6));
        assert!((sigmoid(cloud.opacities[0]) - style.opacity).abs() < 1e-5);
        // Thin along the plane's normal (world Y), wide in it.
        let [w, x, y, z] = cloud.rotations[0];
        let r = Quat::from_xyzw(x, y, z, w);
        let scale = Vec3::from(cloud.scales[0]).exp();
        let thin = r * Vec3::Z;
        assert!(thin.abs_diff_eq(Vec3::Y, 1e-5), "{thin}");
        assert!((scale.x - 0.35).abs() < 1e-5 && (scale.z - 0.035).abs() < 1e-5);
    }

    #[test]
    fn palette_colors_vary_and_are_reproducible() {
        let palette = ColorSource::Palette(vec![Vec3::ZERO, Vec3::ONE]);
        let a = colors(&palette, 100, 0.0, 3);
        assert_eq!(a, colors(&palette, 100, 0.0, 3));
        assert!(a.contains(&Vec3::ZERO) && a.contains(&Vec3::ONE));
        let varied = colors(&ColorSource::Solid(Vec3::splat(0.5)), 100, 0.2, 3);
        assert!(varied.iter().all(|c| (c.x - 0.5).abs() <= 0.1 + 1e-6));
        assert!(varied.iter().any(|c| (c.x - 0.5).abs() > 0.05));
    }

    #[test]
    fn bounds_ignore_outliers() {
        // A 4 × 2 patch in the XZ plane, evenly filled, plus 2 % floaters far off.
        let mut rng = Rng::new(5);
        let mut positions: Vec<Vec3> = (0..2000)
            .map(|_| Vec3::new(rng.unit() * 4.0, 0.0, rng.unit() * 2.0))
            .collect();
        positions.extend((0..40).map(|i| Vec3::new(20.0 + i as f32, 5.0, -15.0)));
        let sample = SelectionSample {
            colors: vec![Vec3::ZERO; positions.len()],
            positions,
            mean_color: Vec3::ZERO,
            median_size: 0.01,
        };
        let (min, max) = sample.bounds_in(Quat::IDENTITY);
        assert!(min.abs_diff_eq(Vec3::ZERO, 0.1), "{min}");
        assert!(max.abs_diff_eq(Vec3::new(4.0, 0.0, 2.0), 0.1), "{max}");
        // In a turned frame, the same box turned.
        let turn = Quat::from_rotation_y(0.5);
        let turned = SelectionSample {
            positions: sample.positions.iter().map(|&p| turn * p).collect(),
            ..sample.clone()
        };
        let (tmin, tmax) = turned.bounds_in(turn);
        assert!(tmin.abs_diff_eq(min, 1e-4) && tmax.abs_diff_eq(max, 1e-4));
    }

    #[test]
    fn selection_sample_covers_selected_faces() {
        use crate::faces::FaceChange;
        use crate::mesh::{Material, Mesh, MeshScene};
        use crate::{Layer, Trs};
        use std::sync::Arc;
        // A 4 × 2 plane in a dark orange, in a layer turned to stand upright.
        let material = Material {
            base_color: [0.5, 0.2, 0.0, 1.0],
            ..Material::default()
        };
        let plane = Shape::Plane {
            width: 4.0,
            depth: 2.0,
        }
        .triangles(MeshDetail::default(), Arc::new(material));
        let mut layer = Layer::mesh("m", MeshScene::single(Mesh::new("m", vec![plane])));
        let turn = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        layer.transform = Trs {
            translation: Vec3::new(0.0, 5.0, 0.0),
            rotation: turn,
            scale: Vec3::ONE,
        };
        let mut doc = Document::with_layer(layer);
        assert!(SelectionSample::new(&doc, 1000, 0).is_none());
        let mut all = FaceChange::select_all(&doc).unwrap();
        crate::Command::apply(&mut all, &mut doc);
        let sample = SelectionSample::new(&doc, 1000, 0).unwrap();
        assert_eq!(sample.positions.len(), 1000);
        // In the layer's frame: the plane's extent, flat in Y.
        let (min, max) = sample.bounds_in(turn);
        let center = turn.inverse() * Vec3::new(0.0, 5.0, 0.0);
        assert!(
            (min - center).abs_diff_eq(Vec3::new(-2.0, 0.0, -1.0), 0.1),
            "{min}"
        );
        assert!(
            (max - center).abs_diff_eq(Vec3::new(2.0, 0.0, 1.0), 0.1),
            "{max}"
        );
        // The material's color as shown (display, sRGB).
        let orange = Vec3::new(0.735, 0.485, 0.0);
        assert!(
            sample.mean_color.abs_diff_eq(orange, 0.01),
            "{}",
            sample.mean_color
        );
        assert!(sample.median_size > 0.0);
    }

    #[test]
    fn selection_sample_reads_world_colors_and_sizes() {
        use crate::{Layer, SelectionChange};
        let mut cloud = SplatCloud::with_capacity(4, 0);
        for i in 0..4 {
            cloud.positions.push([i as f32, 0.0, 0.0]);
            cloud.scales.push([0.2f32.ln(), 0.2f32.ln(), 0.01f32.ln()]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(5.0);
            cloud.sh_dc.push(rgb_to_sh_dc(Vec3::new(0.8, 0.4, 0.2)));
        }
        let mut doc = Document::new(cloud, "a");
        assert!(SelectionSample::new(&doc, 100, 0).is_none());
        *doc.layer_mut(0) = Layer {
            transform: crate::Trs {
                scale: Vec3::splat(2.0),
                ..crate::Trs::IDENTITY
            },
            ..doc.layers()[0].clone()
        };
        let mut select = SelectionChange::select_all(&doc).unwrap();
        crate::Command::apply(&mut select, &mut doc);
        let sample = SelectionSample::new(&doc, 100, 0).unwrap();
        assert!(!sample.colors.is_empty());
        assert!(
            sample
                .mean_color
                .abs_diff_eq(Vec3::new(0.8, 0.4, 0.2), 1e-4)
        );
        // The layer's scale applies.
        assert!(
            (sample.median_size - 0.4).abs() < 1e-4,
            "{}",
            sample.median_size
        );
    }
}
