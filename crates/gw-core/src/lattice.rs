//! Free-form deformation (FFD) with a lattice: a box-shaped grid of control
//! points around the selection. Moving the points bends the space inside the
//! box, and the splats in it.
//!
//! A point `p` in the box has lattice coordinates `u ∈ [0, 1]³`. The deformed
//! point is a weighted sum of the control points, `F(p) = Σ wᵢⱼₖ(u) Pᵢⱼₖ`:
//! - [`Interpolation::Smooth`]: Bernstein polynomials, i.e. a Bézier volume as
//!   in Sederberg and Parry's FFD. Every point pulls on the whole box, and
//!   the result bends smoothly.
//! - [`Interpolation::Linear`]: trilinear interpolation within each cell of
//!   the grid. A point only moves the cells around it, but cell borders can
//!   show as creases.
//!
//! Either way, the undeformed ("rest") grid maps every point to itself.
//!
//! A Gaussian is bent by the Jacobian `J` of `F` at its center: its covariance
//! becomes `J Σ Jᵀ`. That is exact where `F` is affine, and a close
//! approximation for splats that are small next to the lattice cells.
//!
//! `project.wgsl` in gw-render evaluates the same deformation on the GPU for
//! the live preview; keep the two in sync.

use std::collections::HashMap;

use glam::{Mat3, Mat4, Quat, Vec3};

use crate::sh::ShRotation;
use crate::transform::{polar_rotation, reshape_splat, similarity_parts};
use crate::{Command, Document, SplatCloud};

/// Most control points per axis.
pub const MAX_RESOLUTION: usize = 6;

/// How the control points' positions are blended inside the lattice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interpolation {
    #[default]
    Smooth,
    Linear,
}

impl Interpolation {
    pub const ALL: [Self; 2] = [Self::Smooth, Self::Linear];

    pub fn label(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Linear => "Linear",
        }
    }
}

/// A grid of control points over a box in the world, which may be turned.
#[derive(Clone, Debug, PartialEq)]
pub struct Lattice {
    /// The box's minimum corner in world space, where the rest grid starts.
    pub origin: Vec3,
    /// The box's orientation: its edges run along this rotation's axes.
    pub rotation: Quat,
    /// The box's size along its own axes; every component is positive.
    pub size: Vec3,
    resolution: [usize; 3],
    pub interpolation: Interpolation,
    /// Control point positions in world space, x varying fastest, then y,
    /// then z (see [`Lattice::index`]).
    pub points: Vec<Vec3>,
}

impl Lattice {
    /// An undeformed lattice filling the box `min..max` of the frame turned by
    /// `rotation` (coordinates `rotation⁻¹ · world`), with `resolution`
    /// points per axis (each clamped to `2..=MAX_RESOLUTION`).
    pub fn new(
        min: Vec3,
        max: Vec3,
        rotation: Quat,
        resolution: [usize; 3],
        interpolation: Interpolation,
    ) -> Self {
        let mut lattice = Self {
            origin: rotation * min,
            rotation,
            size: (max - min).max(Vec3::splat(1e-6)),
            resolution: resolution.map(|n| n.clamp(2, MAX_RESOLUTION)),
            interpolation,
            points: Vec::new(),
        };
        lattice.points = lattice.rest_points();
        lattice
    }

    /// An undeformed lattice around the box `min..max` (such as the
    /// selection's bounds, in the frame turned by `rotation`): padded a
    /// little, so no splat sits right on a face, and given some thickness if
    /// the box is flat (like a patch of ground), so it can still be bent
    /// along that axis.
    pub fn around(
        min: Vec3,
        max: Vec3,
        rotation: Quat,
        resolution: [usize; 3],
        interpolation: Interpolation,
    ) -> Self {
        let extent = max - min;
        let largest = extent.max_element().max(1e-3);
        let padded = extent * 1.1 + Vec3::splat(largest * 0.04);
        let size = padded.max(Vec3::splat(largest * 0.15));
        let center = (min + max) * 0.5;
        Self::new(
            center - size * 0.5,
            center + size * 0.5,
            rotation,
            resolution,
            interpolation,
        )
    }

    /// Control points per axis.
    pub fn resolution(&self) -> [usize; 3] {
        self.resolution
    }

    /// Index into [`Lattice::points`] of the point at grid coordinates `x, y, z`.
    pub fn index(&self, x: usize, y: usize, z: usize) -> usize {
        x + self.resolution[0] * (y + self.resolution[1] * z)
    }

    /// Grid coordinates of point `i`.
    pub fn coords(&self, i: usize) -> [usize; 3] {
        let [nx, ny, _] = self.resolution;
        [i % nx, (i / nx) % ny, i / (nx * ny)]
    }

    /// Where point `i` is in the undeformed grid.
    pub fn rest_point(&self, i: usize) -> Vec3 {
        let c = self.coords(i);
        let t = Vec3::from_array(std::array::from_fn(|k| {
            c[k] as f32 / (self.resolution[k] - 1) as f32
        }));
        self.origin + self.rotation * (self.size * t)
    }

    pub fn rest_points(&self) -> Vec<Vec3> {
        let count = self.resolution.iter().product();
        (0..count).map(|i| self.rest_point(i)).collect()
    }

    /// Whether no point has been moved (so the deformation does nothing).
    pub fn is_rest(&self) -> bool {
        let eps = self.size.max_element() * 1e-6;
        self.points
            .iter()
            .enumerate()
            .all(|(i, p)| p.abs_diff_eq(self.rest_point(i), eps))
    }

    /// Pairs of neighbouring points, for drawing the grid.
    pub fn edges(&self) -> Vec<(usize, usize)> {
        let [nx, ny, nz] = self.resolution;
        let mut edges = Vec::new();
        for z in 0..nz {
            for y in 0..ny {
                for x in 0..nx {
                    let i = self.index(x, y, z);
                    if x + 1 < nx {
                        edges.push((i, self.index(x + 1, y, z)));
                    }
                    if y + 1 < ny {
                        edges.push((i, self.index(x, y + 1, z)));
                    }
                    if z + 1 < nz {
                        edges.push((i, self.index(x, y, z + 1)));
                    }
                }
            }
        }
        edges
    }

    /// Where world point `p` ends up, and the deformation's Jacobian there
    /// (how it stretches and turns its neighbourhood).
    pub fn deform(&self, p: Vec3) -> (Vec3, Mat3) {
        let u = (self.rotation.inverse() * (p - self.origin)) / self.size;
        let [nx, ny, nz] = self.resolution;
        let ax = axis_weights(u.x, nx, self.interpolation);
        let ay = axis_weights(u.y, ny, self.interpolation);
        let az = axis_weights(u.z, nz, self.interpolation);
        let (mut pos, mut dx, mut dy, mut dz) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        for z in az.range() {
            for y in ay.range() {
                // Weights of this row and their derivatives along y and z.
                let w_yz = ay.w[y] * az.w[z];
                let dy_yz = ay.d[y] * az.w[z];
                let dz_yz = ay.w[y] * az.d[z];
                for x in ax.range() {
                    let point = self.points[self.index(x, y, z)];
                    pos += ax.w[x] * w_yz * point;
                    dx += ax.d[x] * w_yz * point;
                    dy += ax.w[x] * dy_yz * point;
                    dz += ax.w[x] * dz_yz * point;
                }
            }
        }
        // The derivatives are per unit of `u`; the Jacobian is per world unit
        // (and `u` was measured along the box's turned axes).
        let jacobian = Mat3::from_cols(dx / self.size.x, dy / self.size.y, dz / self.size.z)
            * Mat3::from_quat(self.rotation.inverse());
        (pos, jacobian)
    }
}

/// One axis's share of the weights: `w[i]` for point `i` along the axis and
/// its derivative `d[i]`, nonzero only for `first..first + count`.
struct AxisWeights {
    w: [f32; MAX_RESOLUTION],
    d: [f32; MAX_RESOLUTION],
    first: usize,
    count: usize,
}

impl AxisWeights {
    fn range(&self) -> std::ops::Range<usize> {
        self.first..self.first + self.count
    }
}

/// Weights of `n` points along one axis at lattice coordinate `u`.
fn axis_weights(u: f32, n: usize, interpolation: Interpolation) -> AxisWeights {
    let mut a = AxisWeights {
        w: [0.0; MAX_RESOLUTION],
        d: [0.0; MAX_RESOLUTION],
        first: 0,
        count: n,
    };
    match interpolation {
        Interpolation::Linear => {
            let cells = (n - 1) as f32;
            let s = u * cells;
            // Outside the box, the outermost cells extend.
            let c = (s.floor().max(0.0) as usize).min(n - 2);
            let t = s - c as f32;
            a.first = c;
            a.count = 2;
            a.w[c] = 1.0 - t;
            a.w[c + 1] = t;
            a.d[c] = -cells;
            a.d[c + 1] = cells;
        }
        Interpolation::Smooth => {
            // Bernstein polynomials, built up one degree at a time (each step
            // is one round of de Casteljau's recurrence). `n` points need
            // degree n - 1; the derivatives come from degree n - 2:
            // B'ᵢ = (n - 1)(Bᵢ₋₁ - Bᵢ).
            let mut b = [0.0f32; MAX_RESOLUTION];
            b[0] = 1.0;
            let raise = |b: &mut [f32; MAX_RESOLUTION], degree: usize| {
                for j in (1..=degree).rev() {
                    b[j] = (1.0 - u) * b[j] + u * b[j - 1];
                }
                b[0] *= 1.0 - u;
            };
            for degree in 1..n - 1 {
                raise(&mut b, degree);
            }
            let degree = (n - 1) as f32;
            for i in 0..n {
                let below = if i > 0 { b[i - 1] } else { 0.0 };
                a.d[i] = degree * (below - b[i]);
            }
            raise(&mut b, n - 1);
            a.w = b;
        }
    }
    a
}

/// Bends the splats at `indices` with `lattice`, which is in world space.
pub fn deform_splats(doc: &mut Document, indices: &[u32], lattice: &Lattice) {
    let matrices: Vec<(Mat4, Mat4)> = (0..doc.layers.len())
        .map(|l| {
            let m = doc.layer_matrix(l);
            (m, m.inverse())
        })
        .collect();
    // Building an SH rotation is slow next to everything else here, and nearby
    // splats turn by nearly the same amount, so rotations are rounded (to
    // about half a degree) and each one is built once.
    let mut sh_rotations: HashMap<[i16; 4], ShRotation> = HashMap::new();
    let has_sh = doc.splats.sh_rest_count >= 3;
    for &i in indices {
        let i = i as usize;
        let (m, inv) = &matrices[doc.layer_of[i] as usize];
        let world = m.transform_point3(doc.splats.positions[i].into());
        let (moved, jacobian) = lattice.deform(world);
        doc.splats.positions[i] = inv.transform_point3(moved).into();
        // Splat data is in its layer's space: local → world → bent → local.
        let a = Mat3::from_mat4(*inv) * jacobian * Mat3::from_mat4(*m);
        if a.abs_diff_eq(Mat3::IDENTITY, 1e-7) {
            continue;
        }
        let similarity = similarity_parts(a);
        let sh = if has_sh && a.determinant() > 0.0 {
            let rotation = similarity.map_or_else(|| polar_rotation(a), |(r, _)| r);
            let key = quantize(rotation);
            Some(
                &*sh_rotations
                    .entry(key)
                    .or_insert_with(|| ShRotation::new(Mat3::from_quat(dequantize(key)))),
            )
        } else {
            None
        };
        reshape_splat(&mut doc.splats, i, a, similarity, sh);
    }
}

const QUANTIZE: f32 = 256.0;

fn quantize(q: Quat) -> [i16; 4] {
    // q and -q are the same rotation.
    let q = if q.w < 0.0 { -q } else { q };
    q.to_array().map(|c| (c * QUANTIZE).round() as i16)
}

fn dequantize(key: [i16; 4]) -> Quat {
    Quat::from_array(key.map(|c| c as f32 / QUANTIZE)).normalize()
}

/// Bends the selected splats with a lattice, as one undoable edit.
pub struct DeformSplats {
    name: String,
    lattice: Lattice,
    /// The splats it bends: the selection when first applied.
    indices: Option<Vec<u32>>,
    /// Their data from before, while the edit is applied. The deformation
    /// can't be inverted exactly, so undo restores this instead.
    before: Option<SplatCloud>,
}

impl DeformSplats {
    pub fn new(name: impl Into<String>, lattice: Lattice) -> Self {
        Self {
            name: name.into(),
            lattice,
            indices: None,
            before: None,
        }
    }
}

impl Command for DeformSplats {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let indices = self.indices.get_or_insert_with(|| doc.selected_indices());
        self.before = Some(doc.splats.subset(indices));
        deform_splats(doc, indices, &self.lattice);
        doc.dirty.splats.mark_indices(indices);
    }

    fn revert(&mut self, doc: &mut Document) {
        if let (Some(indices), Some(before)) = (&self.indices, self.before.take()) {
            doc.splats.set_subset(indices, &before);
            doc.dirty.splats.mark_indices(indices);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::transform_splats;
    use crate::{History, SelectionChange, Trs};

    /// A turned lattice with every point nudged.
    fn bent(interpolation: Interpolation) -> Lattice {
        let mut l = Lattice::new(
            Vec3::new(-1.0, 0.0, 2.0),
            Vec3::new(3.0, 2.0, 3.0),
            Quat::from_euler(glam::EulerRot::XYZ, 0.3, -0.5, 0.2),
            [3, 4, 2],
            interpolation,
        );
        for (i, p) in l.points.iter_mut().enumerate() {
            let f = i as f32;
            *p += Vec3::new((f * 1.3).sin(), (f * 0.7).cos(), (f * 2.1).sin()) * 0.2;
        }
        l
    }

    /// The world point at lattice coordinates `u`.
    fn at(l: &Lattice, u: Vec3) -> Vec3 {
        l.origin + l.rotation * (l.size * u)
    }

    #[test]
    fn rest_lattice_is_identity() {
        let turned = Quat::from_rotation_y(0.7);
        for (interpolation, rotation) in Interpolation::ALL
            .into_iter()
            .flat_map(|i| [(i, Quat::IDENTITY), (i, turned)])
        {
            let l = Lattice::new(
                Vec3::ZERO,
                Vec3::new(2.0, 1.0, 4.0),
                rotation,
                [4, 2, 5],
                interpolation,
            );
            assert!(l.is_rest());
            for p in [Vec3::new(0.3, 0.9, 1.1), Vec3::new(1.99, 0.0, 3.7)] {
                let (q, j) = l.deform(p);
                assert!(q.abs_diff_eq(p, 1e-5), "{interpolation:?}: {q} vs {p}");
                assert!(
                    j.abs_diff_eq(Mat3::IDENTITY, 1e-4),
                    "{interpolation:?}: {j}"
                );
            }
        }
    }

    #[test]
    fn jacobian_matches_finite_differences() {
        for interpolation in Interpolation::ALL {
            let l = bent(interpolation);
            // Inside a cell, away from the linear mode's creases.
            let p = at(&l, Vec3::new(0.4, 0.45, 0.3));
            let (_, j) = l.deform(p);
            let h = 1e-3;
            for axis in 0..3 {
                let e = Vec3::AXES[axis] * h;
                let numeric = (l.deform(p + e).0 - l.deform(p - e).0) / (2.0 * h);
                assert!(
                    numeric.abs_diff_eq(j.col(axis), 2e-3),
                    "{interpolation:?} axis {axis}: {numeric} vs {}",
                    j.col(axis)
                );
            }
        }
    }

    #[test]
    fn affine_lattice_matches_affine_transform() {
        // Moving every point by the same affine map is that affine map, so
        // it must agree with the plain transform code.
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(1.5, 0.7, 1.0),
            Quat::from_rotation_y(0.6),
            Vec3::new(0.5, -1.0, 2.0),
        );
        let mut cloud = SplatCloud::with_capacity(2, 9);
        for i in 0..2 {
            cloud.positions.push([0.2 + i as f32, 0.5, -0.3]);
            cloud.scales.push([0.1f32.ln(), 0.3f32.ln(), 0.05f32.ln()]);
            let q = Quat::from_euler(glam::EulerRot::XYZ, 0.4 * i as f32, 0.2, -0.5);
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
            cloud.sh_rest.extend((0..9).map(|k| k as f32 * 0.1 - 0.4));
        }
        let mut expected = cloud.clone();
        transform_splats(&mut expected, &[0, 1], m);

        let mut doc = Document::new(cloud, "t");
        let mut lattice = Lattice::around(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(2.0, 1.0, 0.0),
            Quat::from_rotation_z(0.4),
            [3, 3, 3],
            Interpolation::Smooth,
        );
        for p in &mut lattice.points {
            *p = m.transform_point3(*p);
        }
        deform_splats(&mut doc, &[0, 1], &lattice);
        let got = &doc.splats;
        for i in 0..2 {
            let a = Vec3::from(got.positions[i]);
            assert!(a.abs_diff_eq(expected.positions[i].into(), 1e-4));
            let s = Vec3::from(got.scales[i]);
            assert!(s.abs_diff_eq(expected.scales[i].into(), 1e-3), "{s}");
        }
        // SH is rotated with a rounded rotation, so only roughly equal.
        for (g, e) in got.sh_rest.iter().zip(&expected.sh_rest) {
            assert!((g - e).abs() < 0.02, "{g} vs {e}");
        }
    }

    #[test]
    fn deform_command_undo_restores_exactly() {
        let mut cloud = SplatCloud::with_capacity(3, 0);
        for i in 0..3 {
            cloud.positions.push([i as f32 * 0.5, 0.5, 2.5]);
            cloud.scales.push([0.05f32.ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let original = cloud.clone();
        let mut doc = Document::new(cloud, "base");
        let mut history = History::default();
        // The layer is moved: the lattice works in world space regardless.
        doc.layers[0].transform = Trs {
            translation: Vec3::new(10.0, 0.0, 0.0),
            ..Trs::IDENTITY
        };
        let select = SelectionChange::from_fn("s", &doc, |i, _| i != 1).unwrap();
        history.execute(&mut doc, Box::new(select));

        let lattice = bent(Interpolation::Smooth);
        let mut lattice = Lattice {
            origin: lattice.origin + Vec3::X * 10.0,
            ..lattice
        };
        for p in &mut lattice.points {
            *p += Vec3::X * 10.0;
        }
        history.execute(
            &mut doc,
            Box::new(DeformSplats::new("Lattice", lattice.clone())),
        );
        let world = Vec3::from(original.positions[2]) + Vec3::X * 10.0;
        let expected = lattice.deform(world).0 - Vec3::X * 10.0;
        assert!(Vec3::from(doc.splats.positions[2]).abs_diff_eq(expected, 1e-5));
        // Not selected, so untouched.
        assert_eq!(doc.splats.positions[1], original.positions[1]);

        history.undo(&mut doc);
        assert_eq!(doc.splats.positions, original.positions);
        assert_eq!(doc.splats.scales, original.scales);
        assert_eq!(doc.splats.rotations, original.rotations);
        history.redo(&mut doc);
        assert!(Vec3::from(doc.splats.positions[2]).abs_diff_eq(expected, 1e-5));
    }
}
