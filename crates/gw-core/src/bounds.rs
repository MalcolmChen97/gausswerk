//! Bounds of point sets.

use glam::Vec3;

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
