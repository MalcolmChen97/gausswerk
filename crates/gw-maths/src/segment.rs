//! Distances to line segments in the plane.

use glam::Vec2;

/// The distance from `p` to the segment `a`–`b` (to the point, if the two
/// are the same).
pub fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let along = b - a;
    let squared = along.length_squared();
    let t = if squared > 0.0 {
        ((p - a).dot(along) / squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + along * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_are_to_the_nearest_point_of_a_segment() {
        let (a, b) = (Vec2::ZERO, Vec2::new(10.0, 0.0));
        assert_eq!(segment_distance(Vec2::new(5.0, 3.0), a, b), 3.0);
        assert_eq!(segment_distance(Vec2::new(13.0, 4.0), a, b), 5.0);
        assert_eq!(segment_distance(Vec2::new(3.0, 4.0), a, a), 5.0);
    }
}
