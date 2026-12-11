//! Rotating spherical-harmonic color coefficients, so view-dependent color
//! turns with a splat when it is rotated.

use glam::{DVec3, Mat3};

/// Real SH basis functions of degree `l` (1..=3) at unit direction `d`, with the
/// same forms and order as `eval_sh` in the render shader (constant factors
/// don't matter here: they cancel out of the rotation matrices).
fn basis(l: usize, d: DVec3) -> Vec<f64> {
    let (x, y, z) = (d.x, d.y, d.z);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    match l {
        1 => vec![-y, z, -x],
        2 => vec![x * y, -y * z, 2.0 * zz - xx - yy, -x * z, xx - yy],
        3 => vec![
            -y * (3.0 * xx - yy),
            x * y * z,
            -y * (4.0 * zz - xx - yy),
            z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
            -x * (4.0 * zz - xx - yy),
            z * (xx - yy),
            -x * (xx - 3.0 * yy),
        ],
        _ => unreachable!("SH degree {l} not supported"),
    }
}

/// Rotation matrices for SH degrees 1–3.
///
/// A rotated splat's color seen from world direction `d` must equal the old
/// color seen from `Rᵀ d`. Each degree's coefficients mix only among
/// themselves, so each degree takes the (2l+1)² matrix `D` with
/// `Σ (D a)_k Y_k(d) = Σ a_k Y_k(Rᵀ d)` for all `d`. It's found numerically,
/// by least squares over sample directions, which avoids long Wigner-D
/// formulas.
pub(crate) struct ShRotation {
    /// `matrices[l - 1]` is row-major, (2l+1) × (2l+1).
    matrices: [Vec<f32>; 3],
}

impl ShRotation {
    pub(crate) fn new(rotation: Mat3) -> Self {
        let r_inv = rotation.as_dmat3().transpose();
        // Fibonacci sphere: many well-spread directions, so the fit is well posed.
        let samples: Vec<DVec3> = crate::sampling::sphere_directions(32)
            .map(|d| d.as_dvec3())
            .collect();

        let matrices = [1, 2, 3].map(|l| {
            let n = 2 * l + 1;
            // Normal equations (YᵀY) D = Yᵀ Y_rot, solved column by column.
            let mut yty = vec![0.0; n * n];
            let mut yt_yrot = vec![0.0; n * n];
            for &d in &samples {
                let y = basis(l, d);
                let y_rot = basis(l, r_inv * d);
                for a in 0..n {
                    for b in 0..n {
                        yty[a * n + b] += y[a] * y[b];
                        yt_yrot[a * n + b] += y[a] * y_rot[b];
                    }
                }
            }
            solve(n, &mut yty, &mut yt_yrot);
            yt_yrot.iter().map(|&v| v as f32).collect()
        });
        Self { matrices }
    }

    /// Rotates one splat's coefficients in place. `rest` holds `rest.len() / 3`
    /// coefficients per channel, in PLY order (channel-major).
    pub(crate) fn apply(&self, rest: &mut [f32]) {
        let per_channel = rest.len() / 3;
        let mut tmp = [0f32; 7];
        for channel in rest.chunks_exact_mut(per_channel) {
            let mut offset = 0;
            for (l, d) in self.matrices.iter().enumerate() {
                let n = 2 * (l + 1) + 1;
                if offset + n > per_channel {
                    break;
                }
                let a = &mut channel[offset..offset + n];
                for (row, out) in tmp[..n].iter_mut().enumerate() {
                    *out = (0..n).map(|col| d[row * n + col] * a[col]).sum();
                }
                a.copy_from_slice(&tmp[..n]);
                offset += n;
            }
        }
    }
}

/// Solves `A X = B` for `n × n` row-major matrices, overwriting `b` with `X`
/// (Gaussian elimination with partial pivoting).
fn solve(n: usize, a: &mut [f64], b: &mut [f64]) {
    for col in 0..n {
        let pivot = (col..n)
            .max_by(|&i, &j| a[i * n + col].abs().total_cmp(&a[j * n + col].abs()))
            .unwrap();
        for k in 0..n {
            a.swap(col * n + k, pivot * n + k);
            b.swap(col * n + k, pivot * n + k);
        }
        let p = a[col * n + col];
        for row in 0..n {
            if row == col {
                continue;
            }
            let f = a[row * n + col] / p;
            for k in 0..n {
                a[row * n + k] -= f * a[col * n + k];
                b[row * n + k] -= f * b[col * n + k];
            }
        }
    }
    for row in 0..n {
        let p = a[row * n + row];
        for k in 0..n {
            b[row * n + k] /= p;
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::{Quat, Vec3};

    use super::*;

    /// Color contribution of degrees 1..3 for one channel at direction `d`.
    fn eval(coeffs: &[f32], d: DVec3) -> f64 {
        let mut offset = 0;
        let mut sum = 0.0;
        for l in 1..=3 {
            for (k, y) in basis(l, d).into_iter().enumerate() {
                sum += coeffs[offset + k] as f64 * y;
            }
            offset += 2 * l + 1;
        }
        sum
    }

    #[test]
    fn rotated_coefficients_match_rotated_directions() {
        let rotation = Quat::from_axis_angle(Vec3::new(0.3, -0.8, 0.5).normalize(), 1.1);
        let r = Mat3::from_quat(rotation);
        // A rotation, and a rotation times a mirror.
        let mirror = Mat3::from_diagonal(Vec3::new(1.0, -1.0, 1.0));
        for r in [r, r * mirror] {
            transformed_coefficients_match(r);
        }
    }

    fn transformed_coefficients_match(r: Mat3) {
        let rot = ShRotation::new(r);
        // Three channels of 15 coefficients each.
        let original: Vec<f32> = (0..45)
            .map(|i| ((i * 37 % 17) as f32 - 8.0) * 0.1)
            .collect();
        let mut rotated = original.clone();
        rot.apply(&mut rotated);
        for d in [
            DVec3::X,
            DVec3::new(0.2, 0.9, -0.4).normalize(),
            DVec3::new(-0.7, 0.1, 0.7).normalize(),
        ] {
            let r_inv = r.as_dmat3().transpose();
            for c in 0..3 {
                let before = eval(&original[c * 15..][..15], r_inv * d);
                let after = eval(&rotated[c * 15..][..15], d);
                assert!((before - after).abs() < 1e-4, "{before} vs {after}");
            }
        }
    }

    #[test]
    fn partial_degrees() {
        // Degree 1 only: 3 coefficients per channel.
        let rot = ShRotation::new(Mat3::from_rotation_z(0.5));
        let mut coeffs = vec![1.0, 2.0, 3.0, 0.5, 0.5, 0.5, 0.0, 0.0, 1.0];
        rot.apply(&mut coeffs);
        assert!(coeffs.iter().all(|v| v.is_finite()));
    }
}
