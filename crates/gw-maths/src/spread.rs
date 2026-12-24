//! Where the bulk of values and points is, outliers left out.

use glam::{Quat, Vec3};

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

/// The box (min, max) holding the bulk of `points` (as [`even_range`] on each
/// axis), in a frame turned by `rotation` (so in the coordinates
/// `rotation⁻¹ · point`). Zero with no points.
pub fn even_bounds(points: &[Vec3], rotation: Quat) -> (Vec3, Vec3) {
    let inverse = rotation.inverse();
    let local: Vec<Vec3> = points.iter().map(|&p| inverse * p).collect();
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
