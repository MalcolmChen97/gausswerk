//! How splats' values are stored (gw-core's `SplatCloud`), as 3DGS PLY files
//! do: opacity before a sigmoid, and the view-independent color as the
//! zeroth spherical-harmonic band (scales are natural logs).

use glam::Vec3;

/// The zeroth spherical-harmonic band's basis constant: SH DC coefficients
/// times it, plus 0.5, are the color.
pub const SH_C0: f32 = 0.282_094_8;

/// The SH DC coefficients that render as `rgb` (0..1, as stored in images).
pub fn rgb_to_sh_dc(rgb: Vec3) -> [f32; 3] {
    ((rgb - Vec3::splat(0.5)) / SH_C0).into()
}

/// The color that SH DC coefficients `dc` render as, view-independent part only.
pub fn sh_dc_to_rgb(dc: [f32; 3]) -> Vec3 {
    Vec3::splat(0.5) + Vec3::from(dc) * SH_C0
}

/// Opacity `p` (0..1) as stored: before the sigmoid. Clamped, so fully
/// opaque and transparent splats stay finite.
pub fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// A stored opacity `x` as the opacity it renders with (0..1).
pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_round_trip() {
        for p in [0.0, 0.01, 0.5, 0.99, 1.0] {
            assert!((sigmoid(logit(p)) - p).abs() < 1e-5, "{p}");
        }
        assert!(logit(0.0).is_finite() && logit(1.0).is_finite());
        let rgb = Vec3::new(0.8, 0.4, 0.2);
        assert!(sh_dc_to_rgb(rgb_to_sh_dc(rgb)).abs_diff_eq(rgb, 1e-6));
    }
}
