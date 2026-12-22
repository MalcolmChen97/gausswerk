//! A covariance's axes: the directions it spreads along, and how far.

use glam::{Mat3, Quat, Vec3};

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

/// The eigenvalues, largest first, of the symmetric matrix with the upper
/// triangle `xx, xy, xz, yy, yz, zz`: a covariance's variances along its
/// axes. In f64, as the smallest of a flat one is many orders of magnitude
/// below the others.
pub fn symmetric_eigenvalues([xx, xy, xz, yy, yz, zz]: [f64; 6]) -> [f64; 3] {
    let off = xy * xy + xz * xz + yz * yz;
    let q = (xx + yy + zz) / 3.0;
    let (dx, dy, dz) = (xx - q, yy - q, zz - q);
    let p2 = dx * dx + dy * dy + dz * dz + 2.0 * off;
    if p2 <= 1e-30 * q * q {
        return [q; 3];
    }
    // The trigonometric solution of the characteristic cubic.
    let p = (p2 / 6.0).sqrt();
    let det = dx * (dy * dz - yz * yz) - xy * (xy * dz - yz * xz) + xz * (xy * yz - dy * xz);
    let r = (det / (2.0 * p * p * p)).clamp(-1.0, 1.0);
    let phi = r.acos() / 3.0;
    let largest = q + 2.0 * p * phi.cos();
    let smallest = q + 2.0 * p * (phi + 2.0 * std::f64::consts::FRAC_PI_3).cos();
    [largest, 3.0 * q - largest - smallest, smallest]
}

#[cfg(test)]
mod tests {
    use glam::{DMat3, DVec3};

    use super::*;

    #[test]
    fn eigenvalues_are_found_largest_first() {
        let m = DMat3::from_cols(
            DVec3::new(4.0, 1.0, 0.0),
            DVec3::new(1.0, 3.0, 0.5),
            DVec3::new(0.0, 0.5, 1.0),
        );
        let found = symmetric_eigenvalues([4.0, 1.0, 0.0, 3.0, 0.5, 1.0]);
        assert!(found.is_sorted_by(|a, b| a >= b));
        for l in found {
            let det = (m - DMat3::from_diagonal(DVec3::splat(l))).determinant();
            assert!(det.abs() < 1e-9, "{l} gives {det}");
        }
        assert_eq!(symmetric_eigenvalues([0.0; 6]), [0.0; 3]);
        assert_eq!(
            symmetric_eigenvalues([2.0, 0.0, 0.0, 2.0, 0.0, 2.0]),
            [2.0; 3]
        );
    }
}
