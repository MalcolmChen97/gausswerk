//! Bounds of point sets.

use glam::{Mat3, Mat4, Quat, Vec3};
use gw_maths::decompose_covariance;

/// The corners of the box `min`..`max`. Corner `k` takes `max`'s x when
/// bit 1 of `k` is set, its y with bit 2 and its z with bit 4, so corners
/// one bit apart share an edge.
pub fn box_corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|k| {
        Vec3::select(
            glam::BVec3::new(k & 1 != 0, k & 2 != 0, k & 4 != 0),
            max,
            min,
        )
    })
}

/// The axis-aligned box around `points`, as its low and high corner. Without
/// any, the low corner is at infinity and the high one at minus infinity: a
/// box that holds nothing and grows to whatever it's joined with.
pub fn points_box<P: Into<Vec3>>(points: impl IntoIterator<Item = P>) -> (Vec3, Vec3) {
    points
        .into_iter()
        .map(Into::into)
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p), hi.max(p))
        })
}

/// The axis-aligned box around the box `min`..`max` placed by `m`.
pub fn transformed_box(m: Mat4, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    points_box(box_corners(min, max).map(|c| m.transform_point3(c)))
}

/// Center and radius of the 2nd–98th percentile box of `points` on each axis.
/// Splat scenes often have far-away floaters that would make a plain AABB useless.
pub fn robust_bounds(points: &[[f32; 3]]) -> Option<(Vec3, f32)> {
    if points.is_empty() {
        return None;
    }
    // A strided sample is plenty for percentiles and keeps this fast.
    let step = (points.len() / 100_000).max(1);
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for axis in 0..3 {
        let mut values: Vec<f32> = points
            .iter()
            .step_by(step)
            .map(|p| p[axis])
            .filter(|v| v.is_finite())
            .collect();
        if values.is_empty() {
            return None;
        }
        let n = values.len();
        let (lo_i, hi_i) = (n * 2 / 100, (n * 98 / 100).min(n - 1));
        lo[axis] = *values.select_nth_unstable_by(lo_i, f32::total_cmp).1;
        hi[axis] = *values.select_nth_unstable_by(hi_i, f32::total_cmp).1;
    }
    let (lo, hi) = (Vec3::from(lo), Vec3::from(hi));
    Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length().max(1e-3)))
}

/// The range covered by the bulk of `values` (reordered in place): the 2nd to
/// 98th percentile, widened to where an even spread with those percentiles
/// would end. Outliers don't count. `None` if `values` is empty.
pub fn even_range(values: &mut [f32]) -> Option<(f32, f32)> {
    let n = values.len();
    if n == 0 {
        return None;
    }
    // Too few values for percentiles to mean much: the plain range.
    let (lo_i, hi_i) = if n < 50 {
        (0, n - 1)
    } else {
        (n * 2 / 100, n * 98 / 100)
    };
    let lo = *values.select_nth_unstable_by(lo_i, f32::total_cmp).1;
    let hi = *values.select_nth_unstable_by(hi_i, f32::total_cmp).1;
    // In an even spread, the 2nd and 98th percentiles lie 2 % of the extent
    // inside its ends.
    let pad = if n < 50 { 0.0 } else { (hi - lo) * 0.02 / 0.96 };
    Some((lo - pad, hi + pad))
}

/// The box around the bulk of `points`, leaving out far-off floaters (see
/// [`even_range`]). `None` if there are none.
pub fn bulk_box(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    // A strided sample is plenty for percentiles.
    let step = (points.len() / 200_000).max(1);
    let mut lo = Vec3::ZERO;
    let mut hi = Vec3::ZERO;
    for axis in 0..3 {
        let mut values: Vec<f32> = points
            .iter()
            .step_by(step)
            .map(|p| p[axis])
            .filter(|v| v.is_finite())
            .collect();
        (lo[axis], hi[axis]) = even_range(&mut values)?;
    }
    Some((lo, hi))
}

/// A frame (as a rotation) for a point set's shape, from its `covariance`,
/// meant to be predictable: X along the longest extent, Y the reference's Y
/// (the scene's up) turned to stand square to X. So a car gets X along its
/// length and Y up, whatever its width and height.
///
/// Only a clearly flat shape (a patch of floor or wall) is different: its Y
/// is the surface normal. Directions the shape doesn't pin down (the in-plane
/// axes of a round patch, or every axis of a blob) are taken from
/// `reference`, and each axis points the same way as the reference's.
pub fn principal_frame(covariance: Mat3, reference: Quat) -> Quat {
    let (rotation, spread) = decompose_covariance(covariance);
    let m = Mat3::from_quat(rotation);
    let mut axes = [
        (spread.x, m.x_axis),
        (spread.y, m.y_axis),
        (spread.z, m.z_axis),
    ];
    // Longest first.
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [(long, e_long), (mid, _), (thin, e_thin)] = axes;
    // Spreads within 10 % of each other don't single out a direction.
    let distinct = |a: f32, b: f32| a > b * 1.1 + 1e-9;
    // Flat: at most half as thick as it is wide.
    let flat = mid > thin * 2.0 + 1e-9;
    let r = Mat3::from_quat(reference);
    let refs = [r.x_axis, r.y_axis, r.z_axis];
    let (x, y) = match (flat, distinct(long, mid)) {
        (true, true) => (e_long, e_thin),
        // Flat and round: the reference's X, laid into the plane.
        (true, false) => (perpendicular(&refs, e_thin), e_thin),
        // Long: the reference's Y (or Z if X stands upright), turned to
        // stand square to X.
        (false, true) => (e_long, perpendicular(&[refs[1], refs[2], refs[0]], e_long)),
        (false, false) => return reference,
    };
    let x = same_way(x, &refs);
    let y = same_way(y, &[refs[1], refs[2], refs[0]]);
    Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y))).normalize()
}

/// The first of `candidates` that isn't (nearly) parallel to the unit
/// vector `n`, made perpendicular to it.
fn perpendicular(candidates: &[Vec3; 3], n: Vec3) -> Vec3 {
    candidates
        .iter()
        .map(|c| *c - n * c.dot(n))
        .find(|v| v.length() > 0.3)
        .unwrap_or_else(|| n.any_orthonormal_vector())
        .normalize()
}

/// `v` or `-v`, whichever points along the first of `refs` that isn't
/// (nearly) perpendicular to it.
fn same_way(v: Vec3, refs: &[Vec3; 3]) -> Vec3 {
    let d = refs
        .iter()
        .map(|r| v.dot(*r))
        .find(|d| d.abs() > 0.1)
        .unwrap_or(1.0);
    if d < 0.0 { -v } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covariance_of(points: &[Vec3]) -> Mat3 {
        let mean = points.iter().sum::<Vec3>() / points.len() as f32;
        let mut c = Mat3::ZERO;
        for p in points {
            let d = *p - mean;
            c += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
        }
        c * (1.0 / points.len() as f32)
    }

    /// A `w` × `h` grid of points in the XZ plane, turned by `rotation`.
    fn patch(w: f32, h: f32, rotation: Quat) -> Vec<Vec3> {
        let mut points = Vec::new();
        for i in 0..=10 {
            for j in 0..=10 {
                let p = Vec3::new(
                    w * (i as f32 / 10.0 - 0.5),
                    0.0,
                    h * (j as f32 / 10.0 - 0.5),
                );
                points.push(rotation * p);
            }
        }
        points
    }

    #[test]
    fn frame_follows_the_shape() {
        let tilt = Quat::from_euler(glam::EulerRot::XYZ, 0.5, 0.3, -0.2);
        let frame = principal_frame(covariance_of(&patch(4.0, 2.0, tilt)), Quat::IDENTITY);
        // Y is the patch's normal, X its long side, both up to sign.
        assert!((frame * Vec3::Y).dot(tilt * Vec3::Y).abs() > 0.999);
        assert!((frame * Vec3::X).dot(tilt * Vec3::X).abs() > 0.999);
        // The signs follow the reference.
        assert!((frame * Vec3::Y).dot(Vec3::Y) > 0.0);
    }

    #[test]
    fn long_bulky_shapes_stand_up() {
        // A car-like box, 4.5 × 1.5 × 1.8 (length, height, width), turned
        // about the up axis and tipped a little: X along its length, Y up.
        let mut points = Vec::new();
        for i in 0..=8 {
            for j in 0..=4 {
                for k in 0..=4 {
                    let t = Vec3::new(i as f32 / 8.0, j as f32 / 4.0, k as f32 / 4.0) - 0.5;
                    points.push(t * Vec3::new(4.5, 1.5, 1.8));
                }
            }
        }
        let turn = Quat::from_rotation_y(1.1) * Quat::from_rotation_x(0.05);
        let points: Vec<Vec3> = points.iter().map(|p| turn * *p).collect();
        let frame = principal_frame(covariance_of(&points), Quat::IDENTITY);
        assert!((frame * Vec3::X).dot(turn * Vec3::X).abs() > 0.999);
        // Square to the length and as close to straight up as that allows.
        let y = frame * Vec3::Y;
        assert!(y.dot(frame * Vec3::X).abs() < 1e-5);
        assert!(y.dot(Vec3::Y) > 0.99, "{y}");
    }

    #[test]
    fn round_shapes_borrow_axes_from_the_reference() {
        // A square patch: the normal comes from the shape, X from the reference.
        let tilt = Quat::from_rotation_x(0.4);
        let frame = principal_frame(covariance_of(&patch(2.0, 2.0, tilt)), Quat::IDENTITY);
        assert!((frame * Vec3::Y).dot(tilt * Vec3::Y) > 0.999);
        assert!((frame * Vec3::X).dot(Vec3::X) > 0.999);
        // A blob: just the reference.
        let reference = Quat::from_rotation_z(0.3);
        let blob = principal_frame(Mat3::IDENTITY, reference);
        assert!(blob.abs_diff_eq(reference, 1e-6));
    }
}
