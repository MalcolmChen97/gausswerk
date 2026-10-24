//! Primitives as triangle meshes: the same [`Shape`]s, for stand-ins that
//! should be solid surfaces (such as blockers over a scan's windows) rather
//! than splats.

use std::f32::consts::TAU;
use std::sync::Arc;

use glam::{Vec2, Vec3};

use super::Shape;
use crate::mesh::{Material, Primitive};

/// How finely [`Shape::triangles`] divides a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshDetail {
    /// Quads along each edge of a plane or box face.
    pub subdivisions: usize,
    /// Vertices around round shapes (discs, spheres, cylinders).
    pub segments: usize,
}

impl Default for MeshDetail {
    fn default() -> Self {
        Self {
            subdivisions: 1,
            segments: 32,
        }
    }
}

/// Vertices and triangles being built.
#[derive(Default)]
struct Builder {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl Builder {
    fn vertex(&mut self, position: Vec3, normal: Vec3, uv: Vec2) -> u32 {
        self.positions.push(position.into());
        self.normals.push(normal.into());
        self.uvs.push(uv.into());
        self.positions.len() as u32 - 1
    }

    /// A triangle, wound counter-clockwise seen from where its vertex
    /// normals point. Degenerate ones (at a sphere's poles) are left out.
    fn triangle(&mut self, a: u32, b: u32, c: u32) {
        let p = |i: u32| Vec3::from(self.positions[i as usize]);
        let face = (p(b) - p(a)).cross(p(c) - p(a));
        if face == Vec3::ZERO {
            return;
        }
        let normal: Vec3 = [a, b, c]
            .iter()
            .map(|&i| Vec3::from(self.normals[i as usize]))
            .sum();
        if face.dot(normal) < 0.0 {
            self.indices.extend([a, c, b]);
        } else {
            self.indices.extend([a, b, c]);
        }
    }

    /// A rectangle `origin + s·u + t·v` (s, t in 0..1) facing `u × v`, in
    /// `n` × `n` quads.
    fn grid(&mut self, origin: Vec3, u: Vec3, v: Vec3, n: usize) {
        let normal = u.cross(v).normalize_or(Vec3::Y);
        let first = self.positions.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                let st = Vec2::new(i as f32, j as f32) / n as f32;
                self.vertex(origin + u * st.x + v * st.y, normal, st);
            }
        }
        let at = |i: usize, j: usize| first + (j * (n + 1) + i) as u32;
        for j in 0..n {
            for i in 0..n {
                self.triangle(at(i, j), at(i + 1, j), at(i + 1, j + 1));
                self.triangle(at(i, j), at(i + 1, j + 1), at(i, j + 1));
            }
        }
    }

    /// A disc of `radius` around `center` in a plane of constant Y, facing
    /// `normal` (±Y): rings of `segments` vertices, so faces stay about as
    /// wide as they are long rather than thin slivers from the center.
    fn disc(&mut self, center: Vec3, normal: Vec3, radius: f32, segments: usize) {
        let rings = (segments / 8).max(1);
        let middle = self.vertex(center, normal, Vec2::splat(0.5));
        let first = self.positions.len() as u32;
        for ring in 1..=rings {
            let r = ring as f32 / rings as f32;
            for k in 0..segments {
                let a = k as f32 * TAU / segments as f32;
                let (sin, cos) = a.sin_cos();
                let uv = Vec2::new(0.5 + 0.5 * r * cos, 0.5 + 0.5 * r * sin);
                self.vertex(center + Vec3::new(cos, 0.0, sin) * radius * r, normal, uv);
            }
        }
        let at = |ring: usize, k: usize| first + ((ring - 1) * segments + k % segments) as u32;
        for k in 0..segments {
            self.triangle(middle, at(1, k), at(1, k + 1));
            for ring in 1..rings {
                self.triangle(at(ring, k), at(ring + 1, k), at(ring + 1, k + 1));
                self.triangle(at(ring, k), at(ring + 1, k + 1), at(ring, k + 1));
            }
        }
    }
}

impl Shape {
    /// The shape's surface as triangles facing outwards (planes and discs:
    /// up, +Y), with smooth normals on curved parts and sharp edges between
    /// flat ones, and texture coordinates in set 0.
    pub fn triangles(&self, detail: MeshDetail, material: Arc<Material>) -> Primitive {
        let n = detail.subdivisions.max(1);
        let segments = detail.segments.max(3);
        let mut b = Builder::default();
        match *self {
            Self::Plane { width, depth } => {
                let origin = Vec3::new(-width, 0.0, -depth) * 0.5;
                b.grid(origin, Vec3::Z * depth, Vec3::X * width, n);
            }
            Self::Disc { radius } => b.disc(Vec3::ZERO, Vec3::Y, radius, segments),
            Self::Box { size } => {
                let h = size * 0.5;
                // Each face: its normal and two in-face axes with u × v = n.
                let faces = [
                    (Vec3::X, Vec3::Y, Vec3::Z),
                    (Vec3::NEG_X, Vec3::Z, Vec3::Y),
                    (Vec3::Y, Vec3::Z, Vec3::X),
                    (Vec3::NEG_Y, Vec3::X, Vec3::Z),
                    (Vec3::Z, Vec3::X, Vec3::Y),
                    (Vec3::NEG_Z, Vec3::Y, Vec3::X),
                ];
                for (normal, u, v) in faces {
                    let (u, v) = (u * size, v * size);
                    let origin = normal * h - (u + v) * 0.5;
                    b.grid(origin, u, v, n);
                }
            }
            Self::Sphere { radius } => {
                let rings = (segments / 2).max(2);
                let first = b.positions.len() as u32;
                for i in 0..=rings {
                    // Exactly at the poles, so the triangles there that
                    // collapse to a point are left out.
                    let (sin, cos) = match i {
                        0 => (0.0, 1.0),
                        _ if i == rings => (0.0, -1.0),
                        _ => (i as f32 / rings as f32 * TAU * 0.5).sin_cos(),
                    };
                    for j in 0..=segments {
                        let a = j as f32 / segments as f32 * TAU;
                        let normal = Vec3::new(sin * a.cos(), cos, sin * a.sin());
                        let uv = Vec2::new(j as f32 / segments as f32, i as f32 / rings as f32);
                        b.vertex(normal * radius, normal, uv);
                    }
                }
                let at = |i: usize, j: usize| first + (i * (segments + 1) + j) as u32;
                for i in 0..rings {
                    for j in 0..segments {
                        b.triangle(at(i, j), at(i + 1, j), at(i + 1, j + 1));
                        b.triangle(at(i, j), at(i + 1, j + 1), at(i, j + 1));
                    }
                }
            }
            Self::Cylinder { radius, height } => {
                // Rows about as tall as the faces are wide.
                let width = TAU * radius / segments as f32;
                let rows = ((height / width).round() as usize).clamp(1, 4 * segments);
                let first = b.positions.len() as u32;
                for row in 0..=rows {
                    let t = row as f32 / rows as f32;
                    for k in 0..=segments {
                        let a = k as f32 / segments as f32 * TAU;
                        let normal = Vec3::new(a.cos(), 0.0, a.sin());
                        let position = normal * radius + Vec3::Y * (t - 0.5) * height;
                        b.vertex(position, normal, Vec2::new(k as f32 / segments as f32, t));
                    }
                }
                let at = |row: usize, k: usize| first + (row * (segments + 1) + k) as u32;
                for row in 0..rows {
                    for k in 0..segments {
                        b.triangle(at(row, k), at(row + 1, k), at(row + 1, k + 1));
                        b.triangle(at(row, k), at(row + 1, k + 1), at(row, k + 1));
                    }
                }
                let top = Vec3::Y * height * 0.5;
                b.disc(top, Vec3::Y, radius, segments);
                b.disc(-top, Vec3::NEG_Y, radius, segments);
            }
        }
        let mut primitive = Primitive::new(b.positions, Some(b.normals), b.indices, material);
        primitive.uvs[0] = Some(b.uvs);
        primitive
    }

    /// Roughly how many triangles [`Shape::triangles`] makes.
    pub fn triangle_count(&self, detail: MeshDetail) -> usize {
        let n = detail.subdivisions.max(1);
        let s = detail.segments.max(3);
        let disc = s * (2 * (s / 8).max(1) - 1);
        match *self {
            Self::Plane { .. } => 2 * n * n,
            Self::Box { .. } => 12 * n * n,
            Self::Disc { .. } => disc,
            Self::Sphere { .. } => 2 * s * ((s / 2).max(2) - 1),
            Self::Cylinder { radius, height } => {
                let width = std::f32::consts::TAU * radius / s as f32;
                let rows = ((height / width).round() as usize).clamp(1, 4 * s);
                2 * s * rows + 2 * disc
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitive::tests::{SHAPES, off_surface};

    #[test]
    fn triangles_lie_on_the_surface_and_face_outwards() {
        for detail in [
            MeshDetail::default(),
            MeshDetail {
                subdivisions: 3,
                segments: 7,
            },
        ] {
            for shape in SHAPES {
                let p = shape.triangles(detail, Arc::new(Material::default()));
                assert_eq!(
                    p.triangle_count(),
                    shape.triangle_count(detail),
                    "{shape:?}"
                );
                for &v in &p.positions {
                    // Curved surfaces are cut by flat faces: the vertices
                    // are on them.
                    assert!(off_surface(&shape, v.into()) < 1e-4, "{shape:?} {v:?}");
                }
                for t in p.indices.as_chunks::<3>().0 {
                    let [a, b, c] = t.map(|i| Vec3::from(p.positions[i as usize]));
                    let normal = (b - a).cross(c - a);
                    let center = (a + b + c) / 3.0;
                    let outward = match shape {
                        Shape::Plane { .. } | Shape::Disc { .. } => Vec3::Y,
                        _ => center,
                    };
                    assert!(normal.dot(outward) > 0.0, "{shape:?} {t:?}");
                }
                assert!(
                    p.uvs[0]
                        .as_ref()
                        .is_some_and(|uv| uv.len() == p.positions.len())
                );
            }
        }
    }

    #[test]
    fn a_box_has_sharp_edges() {
        let shape = Shape::Box { size: Vec3::ONE };
        let p = shape.triangles(MeshDetail::default(), Arc::new(Material::default()));
        // 4 vertices per face, each with the face's normal.
        assert_eq!(p.positions.len(), 24);
        assert!(
            p.normals
                .iter()
                .all(|n| Vec3::from(*n).abs().max_element() == 1.0)
        );
        assert_eq!(p.min, Vec3::splat(-0.5));
        assert_eq!(p.max, Vec3::splat(0.5));
    }
}
