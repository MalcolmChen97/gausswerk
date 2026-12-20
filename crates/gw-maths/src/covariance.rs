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
