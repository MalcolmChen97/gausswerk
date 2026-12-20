//! Planes: a point and a normal, the plane through points, and the normal
//! of a flat point set.

use glam::{Mat3, Vec3};

use crate::decompose_covariance;

/// An infinite plane: a point on it and its unit normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub point: Vec3,
    pub normal: Vec3,
}

impl Plane {
    /// The plane through `point` square to `normal` (any length but zero).
    pub fn new(point: Vec3, normal: Vec3) -> Self {
        Self {
            point,
            normal: normal.normalize(),
        }
    }

    /// The least-squares plane through three or more points, as
    /// [`plane_through`]; `None` if they don't make one.
    pub fn through(points: &[Vec3]) -> Option<Self> {
        let (point, normal) = plane_through(points)?;
        Some(Self::new(point, normal))
    }

    /// How far `p` is from the plane, positive on the normal's side.
    pub fn distance(&self, p: Vec3) -> f32 {
        (p - self.point).dot(self.normal)
    }

    /// The point of the plane nearest `p` (the foot of the perpendicular).
    pub fn project(&self, p: Vec3) -> Vec3 {
        p - self.normal * self.distance(p)
    }

    /// The angle between the two planes in degrees, 0 to 90 (the normals'
    /// signs don't matter).
    pub fn angle_degrees(&self, other: &Plane) -> f32 {
        self.normal
            .dot(other.normal)
            .abs()
            .min(1.0)
            .acos()
            .to_degrees()
    }

    /// How far it's tilted from level, in degrees, as `up` (unit) says.
    pub fn tilt_degrees(&self, up: Vec3) -> f32 {
        self.normal.dot(up).abs().min(1.0).acos().to_degrees()
    }

    /// The same plane with its normal on `side`'s side (unchanged if square
    /// to it).
    pub fn facing(self, side: Vec3) -> Self {
        if self.normal.dot(side) < 0.0 {
            Self {
                normal: -self.normal,
                ..self
            }
        } else {
            self
        }
    }
}

/// The normal of a flat point set with this `covariance` (unit length, sign
/// arbitrary), or `None` if the shape isn't clearly flat. Flat means at most
/// half as thick as it is wide, as gw-core's `bounds::principal_frame` takes it.
pub fn flat_normal(covariance: Mat3) -> Option<Vec3> {
    let (rotation, spread) = decompose_covariance(covariance);
    let m = Mat3::from_quat(rotation);
    let mut axes = [
        (spread.x, m.x_axis),
        (spread.y, m.y_axis),
        (spread.z, m.z_axis),
    ];
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [_, (mid, _), (thin, normal)] = axes;
    (mid > thin * 2.0 + 1e-9).then(|| normal.normalize())
}

/// The plane through `points` (three or more, least squares): its centroid
/// and normal (sign arbitrary). `None` for fewer than three points, points
/// along a line (the plane would be anyone's guess), or a cloud too thick
/// to call a plane.
pub fn plane_through(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f32;
    let centroid = points.iter().sum::<Vec3>() / n;
    let mut covariance = Mat3::ZERO;
    for p in points {
        let d = *p - centroid;
        covariance += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    covariance *= 1.0 / n;
    let (_, spread) = decompose_covariance(covariance);
    let mut s = spread.to_array();
    s.sort_by(|a, b| b.total_cmp(a));
    // Wide in two directions, not a line.
    if s[1] < s[0] * 0.05 {
        return None;
    }
    Some((centroid, flat_normal(covariance)?))
}

#[cfg(test)]
mod tests {
    use glam::Quat;

    use super::*;

    /// Covariance of an evenly spread `w` × `h` patch (thickness `t`) in
    /// the plane square to Y, turned by `rotation`.
    fn patch_covariance(w: f32, h: f32, t: f32, rotation: Quat) -> Mat3 {
        let r = Mat3::from_quat(rotation);
        r * Mat3::from_diagonal(Vec3::new(w * w, t * t, h * h)) * r.transpose()
    }

    #[test]
    fn a_tilted_floor_gives_its_normal() {
        let tilt = Quat::from_euler(glam::EulerRot::XYZ, 0.2, 0.5, -0.1);
        let n = flat_normal(patch_covariance(3.0, 2.0, 0.05, tilt)).unwrap();
        assert!(n.dot(tilt * Vec3::Y).abs() > 0.9999, "{n}");
    }

    #[test]
    fn a_blob_or_a_stick_has_no_normal() {
        assert_eq!(flat_normal(Mat3::IDENTITY), None);
        assert_eq!(
            flat_normal(Mat3::from_diagonal(Vec3::new(9.0, 1.0, 1.0))),
            None
        );
    }

    #[test]
    fn three_points_or_more_give_a_plane() {
        let tilt = Quat::from_rotation_z(0.2);
        let floor = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 1.5),
            Vec3::new(2.0, 0.01, 1.5),
        ]
        .map(|p| tilt * p + Vec3::new(5.0, 1.0, 0.0));
        let (center, normal) = plane_through(&floor[..3]).unwrap();
        assert!(normal.dot(tilt * Vec3::Y).abs() > 0.9999, "{normal}");
        assert!(center.abs_diff_eq((floor[0] + floor[1] + floor[2]) / 3.0, 1e-5));
        // A fourth, slightly off the plane, is fitted too.
        let (_, normal) = plane_through(&floor).unwrap();
        assert!(normal.dot(tilt * Vec3::Y).abs() > 0.999, "{normal}");
        assert!(plane_through(&floor[..2]).is_none());
        let line = [Vec3::ZERO, Vec3::X, Vec3::X * 2.0 + Vec3::Y * 1e-3];
        assert!(plane_through(&line).is_none());
    }
}
