//! Aligning one thing to another from matching point pairs: the move
//! (rotation, uniform scale, translation) that best takes points on the
//! subject onto the matching points on the reference, in the least-squares
//! sense (Umeyama 1991, "Least-squares estimation of transformation
//! parameters between two point patterns").

use glam::{Mat3, Vec3};

use crate::scene_setup::SceneMove;
use crate::transform::decompose_covariance;

/// The fewest pairs a fit needs: two leave the turn about their line open.
pub const MIN_PAIRS: usize = 3;

/// The best move taking a subject's points onto a reference's.
#[derive(Clone, Debug, PartialEq)]
pub struct PairFit {
    pub motion: SceneMove,
    /// How far each moved subject point ends up from its reference point.
    pub residuals: Vec<f32>,
    /// The root mean square of `residuals`.
    pub rms: f32,
}

/// Why pairs can't be fitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitError {
    TooFewPairs,
    /// The subject's points (nearly) lie along a line.
    SubjectInLine,
    /// The reference's points (nearly) lie along a line.
    ReferenceInLine,
}

impl std::fmt::Display for FitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooFewPairs => "needs three or more pairs",
            Self::SubjectInLine => "the subject's points lie along a line",
            Self::ReferenceInLine => "the reference's points lie along a line",
        })
    }
}

/// Fits the move taking `subject[i]` onto `reference[i]`. Without
/// `with_scale` it only turns and moves (scale 1).
pub fn fit_pairs(
    subject: &[Vec3],
    reference: &[Vec3],
    with_scale: bool,
) -> Result<PairFit, FitError> {
    let n = subject.len().min(reference.len());
    if n < MIN_PAIRS {
        return Err(FitError::TooFewPairs);
    }
    let (subject, reference) = (&subject[..n], &reference[..n]);
    let (s_center, s_radius) = spread(subject).ok_or(FitError::SubjectInLine)?;
    let (r_center, r_radius) = spread(reference).ok_or(FitError::ReferenceInLine)?;

    // Centered and scaled to unit RMS radius, so the sums are well
    // conditioned whatever the scene's units.
    let a = |i: usize| (subject[i] - s_center) / s_radius;
    let b = |i: usize| (reference[i] - r_center) / r_radius;
    // H = Σ bᵢ aᵢᵀ. The rotation maximising Σ bᵢ · R aᵢ is U Vᵀ for the
    // SVD H = U Σ Vᵀ, kept a rotation (no mirroring) by taking u₃ = u₁ × u₂.
    let mut h = Mat3::ZERO;
    for i in 0..n {
        let (ai, bi) = (a(i), b(i));
        h += Mat3::from_cols(bi * ai.x, bi * ai.y, bi * ai.z);
    }
    // V and Σ from the eigenvectors and values of HᵀH = V Σ² Vᵀ.
    let (v_rotation, sigma) = decompose_covariance(h.transpose() * h);
    let v = Mat3::from_quat(v_rotation);
    let mut axes = [
        (sigma.x, v.x_axis),
        (sigma.y, v.y_axis),
        (sigma.z, v.z_axis),
    ];
    axes.sort_by(|p, q| q.0.total_cmp(&p.0));
    let [(s1, v1), (s2, v2), _] = axes;
    // Both point sets are spread out, but they may not correspond at all
    // (e.g. one is a line once paired up): nothing to turn by then.
    if s2 <= s1 * 1e-4 {
        return Err(FitError::SubjectInLine);
    }
    let u1 = (h * v1).normalize();
    let u2 = (h * v2).reject_from_normalized(u1).normalize();
    let rotation_matrix =
        Mat3::from_cols(u1, u2, u1.cross(u2)) * Mat3::from_cols(v1, v2, v1.cross(v2)).transpose();
    let rotation = glam::Quat::from_mat3(&rotation_matrix).normalize();

    let scale = if with_scale {
        // Least squares: Σ bᵢ · R aᵢ / Σ |aᵢ|², where Σ |aᵢ|² = n.
        let dot: f32 = (0..n).map(|i| b(i).dot(rotation * a(i))).sum();
        (dot / n as f32).max(1e-6) * r_radius / s_radius
    } else {
        1.0
    };
    let motion = SceneMove {
        rotation,
        scale,
        translation: r_center - scale * (rotation * s_center),
    };
    let residuals: Vec<f32> = (0..n)
        .map(|i| motion.point(subject[i]).distance(reference[i]))
        .collect();
    let rms = (residuals.iter().map(|r| r * r).sum::<f32>() / n as f32).sqrt();
    Ok(PairFit {
        motion,
        residuals,
        rms,
    })
}

/// The centroid and RMS distance from it of `points`, or `None` if they
/// (nearly) lie along a line, as in [`crate::scene_setup::plane_through`].
fn spread(points: &[Vec3]) -> Option<(Vec3, f32)> {
    let n = points.len() as f32;
    let centroid = points.iter().sum::<Vec3>() / n;
    let mut covariance = Mat3::ZERO;
    for p in points {
        let d = *p - centroid;
        covariance += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    covariance *= 1.0 / n;
    let (_, deviation) = decompose_covariance(covariance);
    let mut s = deviation.to_array();
    s.sort_by(|a, b| b.total_cmp(a));
    let radius = (covariance.x_axis.x + covariance.y_axis.y + covariance.z_axis.z).sqrt();
    (s[1] >= s[0] * 0.05 && radius > 1e-12).then_some((centroid, radius))
}

#[cfg(test)]
mod tests {
    use glam::Quat;

    use super::*;

    fn corners() -> Vec<Vec3> {
        vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.3, 0.4, 1.5),
            Vec3::new(1.0, 1.0, 1.0),
        ]
    }

    fn moved(points: &[Vec3], motion: &SceneMove) -> Vec<Vec3> {
        points.iter().map(|p| motion.point(*p)).collect()
    }

    #[test]
    fn finds_the_move_between_matching_points() {
        let truth = SceneMove {
            rotation: Quat::from_euler(glam::EulerRot::YXZ, 2.5, -0.7, 0.4),
            scale: 3.7,
            translation: Vec3::new(10.0, -4.0, 2.0),
        };
        let subject = corners();
        // Three pairs are enough, even though they always lie in a plane.
        for n in [3, 5] {
            let reference = moved(&subject[..n], &truth);
            let fit = fit_pairs(&subject[..n], &reference, true).unwrap();
            assert!(fit.motion.rotation.angle_between(truth.rotation) < 1e-3);
            assert!((fit.motion.scale - truth.scale).abs() < 1e-3);
            assert!(fit.motion.translation.distance(truth.translation) < 1e-3);
            assert!(fit.rms < 1e-3, "{}", fit.rms);
        }
    }

    #[test]
    fn rigid_fit_keeps_the_scale_and_reports_the_misfit() {
        let truth = SceneMove {
            rotation: Quat::from_rotation_z(1.0),
            scale: 2.0,
            translation: Vec3::X,
        };
        let subject = corners();
        let reference = moved(&subject, &truth);
        let fit = fit_pairs(&subject, &reference, false).unwrap();
        assert_eq!(fit.motion.scale, 1.0);
        assert!(fit.motion.rotation.angle_between(truth.rotation) < 1e-3);
        assert!(fit.rms > 0.1);
        assert_eq!(fit.residuals.len(), subject.len());
    }

    #[test]
    fn a_mirror_image_still_gets_a_rotation() {
        let subject = corners();
        let reference: Vec<_> = subject
            .iter()
            .map(|p| p * Vec3::new(-1.0, 1.0, 1.0))
            .collect();
        let fit = fit_pairs(&subject, &reference, true).unwrap();
        assert!(fit.motion.rotation.is_normalized());
        assert!(fit.motion.scale > 0.0);
        assert!(fit.rms > 0.0);
    }

    #[test]
    fn noisy_pairs_spread_the_error() {
        let subject = corners();
        let mut reference = subject.clone();
        reference[0] += Vec3::new(0.05, 0.0, 0.0);
        let fit = fit_pairs(&subject, &reference, true).unwrap();
        // Spread over all the points, so less than the one point's offset.
        assert!(fit.residuals[0] < 0.05 && fit.residuals[0] > 0.0);
        assert!(fit.rms < 0.05);
    }

    #[test]
    fn refuses_too_few_or_lined_up_points() {
        let subject = corners();
        assert_eq!(
            fit_pairs(&subject[..2], &subject[..2], true),
            Err(FitError::TooFewPairs)
        );
        let line: Vec<_> = (0..4).map(|i| Vec3::X * i as f32).collect();
        assert_eq!(
            fit_pairs(&line, &subject[..4], true),
            Err(FitError::SubjectInLine)
        );
        assert_eq!(
            fit_pairs(&subject[..4], &line, true),
            Err(FitError::ReferenceInLine)
        );
    }
}
