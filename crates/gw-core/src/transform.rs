//! Moving, rotating and scaling splats.
//!
//! Transforming a whole layer only changes its [`crate::Layer::transform`].
//! Transforming a selection bakes the change into the selected splats:
//! positions move, each Gaussian's covariance `A Σ Aᵀ` is split back into a
//! rotation and scales, and SH colors are rotated to match.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat3, Mat4, Quat, Vec3};

use crate::sh::ShRotation;
use crate::soft::{DeformBand, SoftField};
use crate::{Command, Document, SetLayer, SplatsEdit, SplatsMut};

/// The smallest scale factor a transform may have. Flattening something
/// (scale 0) can't be undone by an inverse, and gives infinities later.
pub const MIN_SCALE: f32 = 1e-6;

/// Whether `m` is finite and doesn't flatten space: each axis is scaled by
/// at least [`MIN_SCALE`], and they don't (nearly) collapse into a plane.
pub fn is_invertible(m: Mat4) -> bool {
    let a = Mat3::from_mat4(m);
    let lengths = Vec3::new(a.x_axis.length(), a.y_axis.length(), a.z_axis.length());
    m.is_finite()
        && lengths.min_element() >= MIN_SCALE
        // The volume relative to an unsheared box with the same axes.
        && a.determinant().abs() >= lengths.element_product() * 1e-6
}

/// Translation, rotation and scale, applied as scale → rotate → translate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trs {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Trs {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }

    /// Decomposes `m`. Shear (from non-uniform scale along rotated axes) is lost.
    /// A mirror comes back as a negative X scale.
    pub fn from_matrix(m: Mat4) -> Self {
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        Self {
            translation,
            rotation: rotation.normalize(),
            scale,
        }
    }

    /// Decomposes `m` as [`Trs::from_matrix`] does, with the scale's signs
    /// taken from `like` where `m` mirrors as it does: a layer mirrored along
    /// Y, then moved, stays scaled by −1 along Y, rather than coming back
    /// mirrored along X and turned half a turn.
    pub fn from_matrix_like(m: Mat4, like: &Trs) -> Self {
        let signs = like.scale.signum();
        let mirrors = Mat3::from_mat4(m).determinant() < 0.0;
        if !signs.is_finite() || (signs.element_product() < 0.0) != mirrors {
            return Self::from_matrix(m);
        }
        // m F (F the signs on the diagonal) doesn't mirror, so it splits into
        // positive scales S: m F = T R S, so m = T R (S F), since F F = I.
        let mut trs = Self::from_matrix(m * Mat4::from_scale(signs));
        trs.scale *= signs;
        trs
    }

    /// Finite, with no scale near zero: a transform that can be inverted (and
    /// so undone, and edited further).
    pub fn is_valid(&self) -> bool {
        self.translation.is_finite()
            && self.rotation.is_finite()
            && self.scale.is_finite()
            && self.scale.abs().min_element() >= MIN_SCALE
    }
}

impl Default for Trs {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Applies affine transforms to some splats, each group in its layer's local
/// space. Reverting applies the inverses, so undo is exact up to float rounding.
pub(crate) struct TransformSplats {
    name: String,
    groups: Vec<(Vec<u32>, Mat4)>,
}

impl Command for TransformSplats {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        for (indices, local) in &self.groups {
            transform_splats(&mut doc.edit_splats(indices).splats, indices, *local);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        for (indices, local) in &self.groups {
            transform_splats(
                &mut doc.edit_splats(indices).splats,
                indices,
                local.inverse(),
            );
        }
    }
}

/// The command that applies `world_delta` (a world-space transform) to the
/// selection (splats and mesh faces), or to the active layer if nothing is
/// selected, with soft selection if `soft` is given: the splats and mesh
/// vertices near the selection move too, less the farther they are
/// ([`crate::soft`]). `soft` must be the field around `doc`'s selection.
pub(crate) fn transform_command_soft(
    doc: &Document,
    world_delta: Mat4,
    name: impl Into<String>,
    soft: Option<&Arc<SoftField>>,
) -> Option<Box<dyn Command>> {
    let name = name.into();
    if world_delta.abs_diff_eq(Mat4::IDENTITY, 1e-7) || !is_invertible(world_delta) {
        return None;
    }
    let indices = doc.selected_indices();
    let band = soft
        .filter(|_| !indices.is_empty() || doc.selected_face_count() > 0)
        .and_then(|field| DeformBand::new(doc, Arc::clone(field), world_delta, name.clone()));
    let mut faces =
        crate::faces::transform_selected_faces(doc, world_delta, &name, soft.map(|f| &**f));
    if !faces.is_empty() || band.is_some() {
        if !indices.is_empty() {
            faces.push(splats_command(doc, indices, world_delta, name.clone()));
        }
        faces.extend(band.map(|b| Box::new(b) as Box<dyn Command>));
        return Some(Box::new(crate::Batch {
            name,
            commands: faces,
        }));
    }
    if indices.is_empty() {
        let index = doc.active_layer();
        let old = doc.layers()[index].clone();
        let mut new = old.clone();
        new.transform = Trs::from_matrix_like(world_delta * old.transform.matrix(), &old.transform);
        if !new.transform.is_valid() {
            return None;
        }
        return Some(Box::new(SetLayer {
            name,
            index,
            old,
            new,
        }));
    }
    Some(splats_command(doc, indices, world_delta, name))
}

/// Applies `world_delta` to the splats at `indices`.
fn splats_command(
    doc: &Document,
    indices: Vec<u32>,
    world_delta: Mat4,
    name: String,
) -> Box<dyn Command> {
    // Splat data is in each layer's local space: conjugate the world delta by
    // the layer's transform M, since world = M · local.
    let mut by_layer: Vec<Vec<u32>> = vec![Vec::new(); doc.layers().len()];
    for i in indices {
        by_layer[doc.layer_of()[i as usize] as usize].push(i);
    }
    let groups = by_layer
        .into_iter()
        .enumerate()
        .filter(|(_, indices)| !indices.is_empty())
        .map(|(layer, indices)| {
            let m = doc.layer_matrix(layer);
            (indices, m.inverse() * world_delta * m)
        })
        .collect();
    Box::new(TransformSplats { name, groups })
}

/// Applies `m` to the splats at `indices`.
pub fn transform_splats(cloud: &mut SplatsMut<'_>, indices: &[u32], m: Mat4) {
    let a = Mat3::from_mat4(m);
    let det = a.determinant();
    if det.abs() < 1e-12 {
        return;
    }
    let translation_only = a.abs_diff_eq(Mat3::IDENTITY, 1e-7);
    let similarity = similarity_parts(a);
    // A mirror's orthogonal part is improper (determinant −1), which
    // `ShRotation` takes as it takes a rotation.
    let sh_rotation = (cloud.sh_rest_count >= 3 && !translation_only).then(|| {
        ShRotation::new(similarity.map_or_else(|| orthogonal_part(a), |(r, _)| Mat3::from_quat(r)))
    });

    for &i in indices {
        let i = i as usize;
        cloud.positions[i] = m.transform_point3(cloud.positions[i].into()).into();
        if !translation_only {
            reshape_splat(cloud, i, a, similarity, sh_rotation.as_ref());
        }
    }
}

/// Bends the splats at `indices` by a deformation of world space: `f`
/// maps a world point to where it goes and the deformation's Jacobian
/// there. Each splat's center moves through `f` and its shape by the
/// Jacobian (`J Σ Jᵀ`, exact where `f` is affine), SH colors turned by its
/// rotation part.
pub(crate) fn deform_splats_by(
    doc: &mut Document,
    indices: &[u32],
    f: impl Fn(Vec3) -> (Vec3, Mat3),
) {
    let matrices: Vec<(Mat4, Mat4)> = (0..doc.layers().len())
        .map(|l| {
            let m = doc.layer_matrix(l);
            (m, m.inverse())
        })
        .collect();
    // Building an SH rotation is slow next to everything else here, and nearby
    // splats turn by nearly the same amount, so rotations are rounded (to
    // about half a degree) and each one is built once. A mirrored splat's
    // orthogonal part is −R for a rotation R (the polar part of −A): R is
    // what's rounded, keyed with the mirror.
    let mut sh_rotations: HashMap<([i16; 4], bool), ShRotation> = HashMap::new();
    let SplatsEdit {
        splats: mut cloud,
        layer_of,
        ..
    } = doc.edit_splats(indices);
    let has_sh = cloud.sh_rest_count >= 3;
    for &i in indices {
        let i = i as usize;
        let (m, inv) = &matrices[layer_of[i] as usize];
        let world = m.transform_point3(cloud.positions[i].into());
        let (moved, jacobian) = f(world);
        cloud.positions[i] = inv.transform_point3(moved).into();
        // Splat data is in its layer's space: local → world → bent → local.
        let a = Mat3::from_mat4(*inv) * jacobian * Mat3::from_mat4(*m);
        if a.abs_diff_eq(Mat3::IDENTITY, 1e-7) {
            continue;
        }
        let similarity = similarity_parts(a);
        let det = a.determinant();
        let sh = if has_sh && det.abs() >= 1e-12 {
            let mirrored = det < 0.0;
            let proper = if mirrored { -a } else { a };
            let rotation = similarity.map_or_else(|| polar_rotation(proper), |(r, _)| r);
            let key = (quantize(rotation), mirrored);
            Some(&*sh_rotations.entry(key).or_insert_with(|| {
                let r = Mat3::from_quat(dequantize(key.0));
                ShRotation::new(if mirrored { -r } else { r })
            }))
        } else {
            None
        };
        reshape_splat(&mut cloud, i, a, similarity, sh);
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

/// Applies the linear map `a` to splat `i`'s shape (but not its position):
/// rotation and scales from the covariance `A Σ Aᵀ`, SH colors rotated by
/// `sh` and the Mip-Splatting filter scaled with the volume. `similarity` is
/// [`similarity_parts`] of `a`, passed in so callers can compute it once.
pub(crate) fn reshape_splat(
    cloud: &mut SplatsMut<'_>,
    i: usize,
    a: Mat3,
    similarity: Option<(Quat, f32)>,
    sh: Option<&ShRotation>,
) {
    let det = a.determinant();
    if det.abs() < 1e-12 {
        return;
    }
    let [w, x, y, z] = cloud.rotations[i];
    let q = Quat::from_xyzw(x, y, z, w).normalize();
    let (new_q, new_log_scale) = if let Some((r, s)) = similarity {
        // Rotation and uniform scale: no need to re-decompose.
        (r * q, Vec3::from(cloud.scales[i]) + Vec3::splat(s.ln()))
    } else {
        let s = Vec3::from(cloud.scales[i]).exp();
        let rs = Mat3::from_quat(q) * Mat3::from_diagonal(s);
        let ars = a * rs;
        let (rot, scales) = decompose_covariance(ars * ars.transpose());
        (rot, scales.max(Vec3::splat(1e-12)).ln())
    };
    let new_q = new_q.normalize();
    cloud.rotations[i] = [new_q.w, new_q.x, new_q.y, new_q.z];
    cloud.scales[i] = new_log_scale.into();
    if let Some(sh) = sh {
        let n = cloud.sh_rest_count;
        sh.apply(&mut cloud.sh_rest[i * n..(i + 1) * n]);
    }
    if let Some(filter) = cloud.filter_3d.as_deref_mut() {
        // Volume scale, for the Mip-Splatting filter size.
        filter[i] *= det.abs().cbrt();
    }
}

/// The rotation in the linear map `a` (with scale and shear taken out), for
/// `det a > 0`.
pub fn rotation_part(a: Mat3) -> Quat {
    similarity_parts(a).map_or_else(|| polar_rotation(a), |(r, _)| r)
}

/// If `a` is a rotation times a positive uniform scale, returns both.
pub(crate) fn similarity_parts(a: Mat3) -> Option<(Quat, f32)> {
    let ata = a.transpose() * a;
    let s2 = ata.x_axis.x;
    let is_similarity =
        a.determinant() > 0.0 && ata.abs_diff_eq(Mat3::from_diagonal(Vec3::splat(s2)), s2 * 1e-5);
    is_similarity.then(|| {
        let s = s2.sqrt();
        (Quat::from_mat3(&(a * (1.0 / s))).normalize(), s)
    })
}

/// The rotation part `R` of the polar decomposition `A = R S` (for `det A > 0`).
pub(crate) fn polar_rotation(a: Mat3) -> Quat {
    Quat::from_mat3(&orthogonal_part(a)).normalize()
}

/// The orthogonal part `Q` of the polar decomposition `A = Q S` of an
/// invertible `A`, by Newton iteration `X ← (X + X⁻ᵀ) / 2`: a rotation, or
/// for a mirroring `A`, a rotation times a mirror.
pub(crate) fn orthogonal_part(a: Mat3) -> Mat3 {
    let mut x = a;
    for _ in 0..30 {
        let next = (x + x.inverse().transpose()) * 0.5;
        let converged = next.abs_diff_eq(x, 1e-7);
        x = next;
        if converged {
            break;
        }
    }
    x
}

/// Splits a symmetric positive semi-definite covariance into a rotation and
/// standard deviations, using Jacobi eigenvalue iteration.
pub fn decompose_covariance(cov: Mat3) -> (Quat, Vec3) {
    let mut m = cov.to_cols_array_2d().map(|c| c.map(f64::from));
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f64]];
    for _ in 0..20 {
        let off = m[0][1].powi(2) + m[0][2].powi(2) + m[1][2].powi(2);
        if off < 1e-30 {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if m[p][q].abs() < 1e-300 {
                continue;
            }
            // Rotate in the (p, q) plane to zero out m[p][q].
            let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            // M ← Jᵀ M J: rotate columns p and q, then rows p and q.
            for row in &mut m {
                let (mp, mq) = (row[p], row[q]);
                row[p] = c * mp - s * mq;
                row[q] = s * mp + c * mq;
            }
            let (row_p, row_q) = (m[p], m[q]);
            for k in 0..3 {
                m[p][k] = c * row_p[k] - s * row_q[k];
                m[q][k] = s * row_p[k] + c * row_q[k];
            }
            for row in &mut v {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    // Columns of `v` are the eigenvectors; make them a proper rotation.
    let col = |j: usize| Vec3::new(v[0][j] as f32, v[1][j] as f32, v[2][j] as f32);
    let (x, y, mut z) = (col(0), col(1), col(2));
    if x.cross(y).dot(z) < 0.0 {
        z = -z;
    }
    let scales = Vec3::new(m[0][0] as f32, m[1][1] as f32, m[2][2] as f32)
        .max(Vec3::ZERO)
        .sqrt();
    (
        Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize(),
        scales,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, SelectionChange, SplatCloud};

    fn covariance(log_scale: [f32; 3], rot: [f32; 4]) -> Mat3 {
        let [w, x, y, z] = rot;
        let r = Mat3::from_quat(Quat::from_xyzw(x, y, z, w));
        let rs = r * Mat3::from_diagonal(Vec3::from(log_scale).exp());
        rs * rs.transpose()
    }

    fn cloud() -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(3, 0);
        for i in 0..3 {
            cloud.positions.push([i as f32, 1.0, 2.0]);
            cloud.scales.push([0.1f32.ln(), 0.2f32.ln(), 0.05f32.ln()]);
            let q = Quat::from_euler(glam::EulerRot::XYZ, 0.3 * i as f32, 0.2, -0.4);
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        cloud
    }

    #[test]
    fn general_affine_transforms_covariance() {
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 1.5),
            Quat::from_rotation_y(0.7),
            Vec3::new(1.0, 2.0, 3.0),
        ) * Mat4::from_rotation_x(0.4);
        let mirror = Mat4::from_scale(Vec3::new(1.0, -1.0, 1.0));
        for m in [m, m * mirror] {
            transforms_covariance(m);
        }
    }

    fn transforms_covariance(m: Mat4) {
        let mut c = cloud();
        let a = Mat3::from_mat4(m);
        let before: Vec<Mat3> = (0..3)
            .map(|i| covariance(c.scales[i], c.rotations[i]))
            .collect();
        transform_splats(&mut c.slices_mut(), &[0, 1, 2], m);
        for (i, cov) in before.iter().enumerate() {
            let expected = a * *cov * a.transpose();
            let got = covariance(c.scales[i], c.rotations[i]);
            assert!(
                got.abs_diff_eq(expected, 1e-4 * expected.x_axis.length()),
                "{got} vs {expected}"
            );
        }
        // And back again.
        transform_splats(&mut c.slices_mut(), &[0, 1, 2], m.inverse());
        for (i, cov) in before.iter().enumerate() {
            assert!(covariance(c.scales[i], c.rotations[i]).abs_diff_eq(*cov, 1e-5));
        }
    }

    /// A mirror turns view-dependent color with the splat: mirrored along X,
    /// a splat brighter towards −X is brighter towards +X.
    #[test]
    fn mirroring_mirrors_view_dependent_color() {
        let mut c = SplatCloud::with_capacity(1, 9);
        c.positions.push([1.0, 2.0, 3.0]);
        c.scales.push([0.1f32.ln(), 0.2f32.ln(), 0.05f32.ln()]);
        let q = Quat::from_euler(glam::EulerRot::XYZ, 0.3, 0.2, -0.4);
        c.rotations.push([q.w, q.x, q.y, q.z]);
        c.opacities.push(0.0);
        c.sh_dc.push([0.0; 3]);
        // Degree 1 per channel, in the shader's order: −y, z, −x.
        c.sh_rest.extend([1.0, 2.0, 3.0].repeat(3));
        let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        transform_splats(&mut c.slices_mut(), &[0], mirror);
        assert_eq!(c.positions[0], [-1.0, 2.0, 3.0]);
        for (got, want) in c.sh_rest.iter().zip([1.0, 2.0, -3.0].repeat(3)) {
            assert!((got - want).abs() < 1e-4, "{:?}", c.sh_rest);
        }
        // A mirror with a stretch and a turn goes back exactly.
        let m = Mat4::from_rotation_z(0.6) * Mat4::from_scale(Vec3::new(2.0, -1.0, 0.5));
        let before = c.sh_rest.clone();
        transform_splats(&mut c.slices_mut(), &[0], m);
        transform_splats(&mut c.slices_mut(), &[0], m.inverse());
        for (got, want) in c.sh_rest.iter().zip(&before) {
            assert!((got - want).abs() < 1e-4, "{:?} vs {before:?}", c.sh_rest);
        }
    }

    /// A layer mirrored along one axis keeps its mirror on that axis when
    /// it's moved, turned or scaled.
    #[test]
    fn moved_mirrors_keep_their_axis() {
        let like = Trs {
            translation: Vec3::new(1.0, 0.0, 0.0),
            rotation: Quat::from_rotation_z(0.3),
            scale: Vec3::new(2.0, -1.0, 1.0),
        };
        let moved = Mat4::from_rotation_x(0.5) * Mat4::from_translation(Vec3::Y) * like.matrix();
        let trs = Trs::from_matrix_like(moved, &like);
        assert!(trs.scale.abs_diff_eq(like.scale, 1e-5), "{}", trs.scale);
        assert!(trs.matrix().abs_diff_eq(moved, 1e-5));
        // A move that undoes the mirror leaves no negative scale.
        let unmirrored = Mat4::from_scale(Vec3::new(1.0, -1.0, 1.0)) * like.matrix();
        let trs = Trs::from_matrix_like(unmirrored, &like);
        assert!(trs.scale.min_element() > 0.0, "{}", trs.scale);
        assert!(trs.matrix().abs_diff_eq(unmirrored, 1e-5));
    }

    #[test]
    fn layer_vs_selection() {
        let mut doc = Document::new(cloud(), "base");
        let mut history = History::default();
        let delta = Mat4::from_translation(Vec3::X);

        // Nothing selected: only the active layer's transform changes.
        let cmd = transform_command_soft(&doc, delta, "Move", None).unwrap();
        history.execute(&mut doc, cmd);
        assert_eq!(doc.layers()[0].transform.translation, Vec3::X);
        assert_eq!(doc.splats().positions[0], [0.0, 1.0, 2.0]);

        // Select splat 1, then move it: data changes, in local space.
        let select = SelectionChange::from_fn("t", &doc, |i, _| i == 1).unwrap();
        history.execute(&mut doc, Box::new(select));
        assert_eq!(doc.selection_center(), Some(Vec3::new(2.0, 1.0, 2.0)));
        let cmd =
            transform_command_soft(&doc, Mat4::from_translation(Vec3::Y), "Move", None).unwrap();
        history.execute(&mut doc, cmd);
        assert_eq!(doc.splats().positions[1], [1.0, 2.0, 2.0]);
        assert_eq!(doc.splats().positions[0], [0.0, 1.0, 2.0]);
        assert!(!doc.dirty().splats.is_empty());

        history.undo(&mut doc);
        assert_eq!(doc.splats().positions[1], [1.0, 1.0, 2.0]);
    }

    #[test]
    fn flattening_transforms_are_refused() {
        let mut doc = Document::new(cloud(), "base");
        let flat = Mat4::from_scale(Vec3::new(1.0, 0.0, 1.0));
        let nan = Mat4::from_translation(Vec3::splat(f32::NAN));
        // Columns that collapse into a plane, though none is zero.
        let sheared = Mat4::from_mat3(Mat3::from_cols(Vec3::X, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)));
        for m in [flat, nan, sheared, Mat4::from_scale(Vec3::splat(1e-7))] {
            assert!(!is_invertible(m), "{m}");
            // On the layer, and on a selection.
            assert!(
                transform_command_soft(&doc, m, "Scale", None).is_none(),
                "{m}"
            );
        }
        assert!(is_invertible(Mat4::from_scale(Vec3::new(-1.0, 1e-3, 5.0))));

        // Scaling a layer down step by step stops before its scale gets
        // too small to undo, rather than going to zero.
        let mut history = History::default();
        let shrink = Mat4::from_scale(Vec3::splat(0.01));
        while let Some(cmd) = transform_command_soft(&doc, shrink, "Scale", None) {
            history.execute(&mut doc, cmd);
        }
        let scale = doc.layers()[0].transform.scale;
        assert!(
            doc.layers()[0].transform.is_valid() && scale.x >= MIN_SCALE,
            "{scale}"
        );
        assert!(scale.x < 1e-3, "{scale}");

        let select = SelectionChange::from_fn("t", &doc, |i, _| i == 1).unwrap();
        history.execute(&mut doc, Box::new(select));
        assert!(transform_command_soft(&doc, flat, "Scale", None).is_none());
    }
}
