//! Shapes such as planes and boxes, covered with flat splats or as triangles.
//!
//! A [`Shape`] is sampled into [`Surfel`]s (surface elements: a point, an
//! orientation and a footprint), each of which is a splat once it has a color
//! ([`Surfel::splat`]). [`Shape::triangles`] makes the same shapes as triangle
//! meshes instead.

use std::f32::consts::{PI, TAU};

use glam::{Quat, Vec2, Vec3};

use crate::encoding::{logit, rgb_to_sh_dc};
use crate::sampling::{GOLDEN_ANGLE, Rng};

mod mesh;

pub use self::mesh::{MeshDetail, Triangles};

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

/// A splat's values as they're stored: log scales, the rotation's w, x, y, z,
/// the opacity before its sigmoid and the color's SH DC coefficients.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoredSplat {
    pub position: [f32; 3],
    pub scale: [f32; 3],
    pub rotation: [f32; 4],
    pub opacity: f32,
    pub sh_dc: [f32; 3],
}

impl Surfel {
    /// The splat over it, colored `color` (RGB, 0..1).
    pub fn splat(&self, color: Vec3, style: &SplatStyle) -> StoredSplat {
        let sigma = self.spacing * style.size;
        let normal = sigma.x.min(sigma.y) * style.thickness;
        let q = self.rotation.normalize();
        StoredSplat {
            position: self.position.into(),
            scale: [sigma.x.ln(), sigma.y.ln(), normal.max(1e-7).ln()],
            rotation: [q.w, q.x, q.y, q.z],
            opacity: logit(style.opacity),
            sh_dc: rgb_to_sh_dc(color.clamp(Vec3::ZERO, Vec3::ONE)),
        }
    }
}

/// A surface to cover with splats, centered on the origin. Planar shapes lie
/// in the XZ plane with +Y as their front (the way gw-core's
/// `bounds::principal_frame` orients a flat selection), so a plane fitted to a patch of ground faces up.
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
                for normal in crate::sampling::sphere_directions(n) {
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
    for i in 0..n {
        let r = radius * ((i as f32 + 0.5) / n as f32).sqrt();
        let a = i as f32 * GOLDEN_ANGLE;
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

#[cfg(test)]
mod tests;
