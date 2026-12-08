//! A camera path's motion (`gw_core::camera_path`): where its camera is
//! between keys, and the changes to its keys that the timeline and the
//! section make. How the camera moves through each key is the key's
//! [`KeyMotion`].

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_plugin_api::gw_core::saved_view::ViewPose;

/// The least time between two keys, in seconds.
pub const MIN_GAP: f32 = 0.05;

/// The camera of `path` at `time`: the keys' cameras at their times, and
/// between them a curve through them (a cubic Hermite spline of each of the
/// eye, the target and the field of view), whose slopes at each key are its
/// motion's ([`slopes`]). Before the first key and after the last, theirs.
/// An orthographic key holds until the next.
pub fn pose_at(path: &CameraPath, time: f32) -> ViewPose {
    let keys = &path.keys;
    let Some(next) = keys.iter().position(|k| k.time > time) else {
        return keys.last().map(|k| k.pose).unwrap_or_else(fallback);
    };
    if next == 0 {
        return keys[0].pose;
    }
    let (a, b) = (&keys[next - 1], &keys[next]);
    let span = b.time - a.time;
    let s = (time - a.time) / span;
    let curve = |part: fn(&ViewPose) -> Vec3| {
        let out = slopes(keys, next - 1, part)[1];
        let into = slopes(keys, next, part)[0];
        hermite([part(&a.pose), part(&b.pose)], [out * span, into * span], s)
    };
    let pose = ViewPose {
        eye: curve(|p| p.eye),
        target: curve(|p| p.target),
        fov_y: curve(|p| Vec3::splat(p.fov_y)).x,
        orthographic: a.pose.orthographic,
    };
    if pose.is_valid() {
        return pose;
    }
    // A curve that overshoots onto itself (an eye on its target): straight
    // from key to key instead, or else the key before.
    let straight = ViewPose {
        eye: a.pose.eye.lerp(b.pose.eye, s),
        target: a.pose.target.lerp(b.pose.target, s),
        fov_y: a.pose.fov_y + (b.pose.fov_y - a.pose.fov_y) * s,
        orthographic: a.pose.orthographic,
    };
    if straight.is_valid() {
        straight
    } else {
        a.pose
    }
}

/// How fast `part` of the camera changes per second at key `k` of `keys`,
/// coming in and going out:
/// - For [`KeyMotion::Smooth`], the slope from the key before to the key after
///   (Catmull-Rom over uneven times), either way, so the motion doesn't stop
///   there; zero at the first and last key, so it eases off and comes to rest.
/// - For [`KeyMotion::Stop`], zero.
/// - For [`KeyMotion::Linear`], the straight line's from the key before, and to
///   the key after (zero past the ends), so a curve between two such keys
///   is that line, at a steady speed.
fn slopes(keys: &[PathKey], k: usize, part: fn(&ViewPose) -> Vec3) -> [Vec3; 2] {
    let at = |k: usize| part(&keys[k].pose);
    let chord = |a: usize, b: usize| (at(b) - at(a)) / (keys[b].time - keys[a].time);
    let last = keys.len() - 1;
    match keys[k].motion {
        KeyMotion::Stop => [Vec3::ZERO; 2],
        KeyMotion::Smooth if k == 0 || k == last => [Vec3::ZERO; 2],
        KeyMotion::Smooth => [chord(k - 1, k + 1); 2],
        KeyMotion::Linear => [
            if k == 0 { Vec3::ZERO } else { chord(k - 1, k) },
            if k == last {
                Vec3::ZERO
            } else {
                chord(k, k + 1)
            },
        ],
    }
}

/// `path` with key `k` moving as `motion` through it.
pub fn with_motion(path: &CameraPath, k: usize, motion: KeyMotion) -> CameraPath {
    let mut path = path.clone();
    if let Some(key) = path.keys.get_mut(k) {
        key.motion = motion;
    }
    path
}

/// A camera for a path without keys, which no edit keeps.
fn fallback() -> ViewPose {
    ViewPose {
        eye: Vec3::Z,
        target: Vec3::ZERO,
        fov_y: 50f32.to_radians(),
        orthographic: false,
    }
}

/// The cubic Hermite curve from `p[0]` to `p[1]` with slopes `m` (per
/// unit of `s`), at `s` from 0 to 1.
fn hermite(p: [Vec3; 2], m: [Vec3; 2], s: f32) -> Vec3 {
    let (s2, s3) = (s * s, s * s * s);
    p[0] * (2.0 * s3 - 3.0 * s2 + 1.0)
        + m[0] * (s3 - 2.0 * s2 + s)
        + p[1] * (-2.0 * s3 + 3.0 * s2)
        + m[1] * (s3 - s2)
}

/// The key of `path` at `time`, if one is within [`MIN_GAP`] of it.
pub fn key_at(path: &CameraPath, time: f32) -> Option<usize> {
    path.keys
        .iter()
        .position(|k| (k.time - time).abs() < MIN_GAP)
}

/// `path` with `pose` as its key at `time` (in the path's time): a new
/// key, or the one already there with `pose` instead; and its index.
pub fn add_key(path: &CameraPath, time: f32, pose: ViewPose) -> (CameraPath, usize) {
    let mut path = path.clone();
    if let Some(k) = key_at(&path, time) {
        path.keys[k].pose = pose;
        return (path, k);
    }
    let time = time.clamp(0.0, path.duration);
    let index = path.keys.partition_point(|k| k.time < time);
    path.keys.insert(index, PathKey::new(time, pose));
    (path, index)
}

/// `path` with key `k` moved to `time`, kept between its neighbours and
/// within the path's time; as it is without a key `k` (an undo took it
/// while it was being moved).
pub fn retime(path: &CameraPath, k: usize, time: f32) -> CameraPath {
    let mut path = path.clone();
    if k >= path.keys.len() {
        return path;
    }
    let low = if k == 0 {
        0.0
    } else {
        path.keys[k - 1].time + MIN_GAP
    };
    let high = path
        .keys
        .get(k + 1)
        .map_or(path.duration, |n| n.time - MIN_GAP);
    path.keys[k].time = time.clamp(low, high.max(low));
    path
}

/// `path` without key `k`: `None` for its only key.
pub fn remove_key(path: &CameraPath, k: usize) -> Option<CameraPath> {
    if path.keys.len() < 2 || k >= path.keys.len() {
        return None;
    }
    let mut path = path.clone();
    path.keys.remove(k);
    Some(path)
}

/// `path` lasting `duration` seconds: its keys stay where they are, but
/// for a duration that ends before the last key, which squeezes them all
/// in alike, the last at the end. Never shorter than its keys can be kept
/// apart in.
pub fn with_duration(path: &CameraPath, duration: f32) -> CameraPath {
    let least = (MIN_GAP * path.keys.len() as f32).max(MIN_GAP);
    let duration = if duration.is_finite() {
        duration.max(least)
    } else {
        path.duration
    };
    let last = path.last_key_time();
    let mut path = path.clone();
    if duration < last {
        for key in &mut path.keys {
            key.time *= duration / last;
        }
    }
    path.duration = duration;
    path
}

/// `path` with its keys spread over its whole duration: their times
/// scaled alike, the last at the end. `None` when it's there already, or
/// the path has one key.
pub fn spread(path: &CameraPath) -> Option<CameraPath> {
    let last = path.last_key_time();
    if path.keys.len() < 2 || last <= 0.0 || (path.duration - last).abs() < 1e-4 {
        return None;
    }
    let mut path = path.clone();
    let scale = path.duration / last;
    for key in &mut path.keys {
        key.time *= scale;
    }
    Some(path)
}

/// Points along the path of its eye, from its first key to its last, for
/// drawing it.
pub fn eye_line(path: &CameraPath) -> Vec<Vec3> {
    let (Some(first), Some(last)) = (path.keys.first(), path.keys.last()) else {
        return Vec::new();
    };
    let steps = (path.keys.len() * 24).min(600);
    let span = last.time - first.time;
    (0..=steps)
        .map(|i| pose_at(path, first.time + span * i as f32 / steps as f32).eye)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time: f32, x: f32) -> PathKey {
        PathKey::new(
            time,
            ViewPose {
                eye: Vec3::new(x, 1.0, 5.0),
                target: Vec3::new(x, 0.0, 0.0),
                fov_y: 1.0,
                orthographic: false,
            },
        )
    }

    fn path(keys: &[(f32, f32)]) -> CameraPath {
        CameraPath {
            name: "p".into(),
            visible: true,
            duration: 4.0,
            keys: keys.iter().map(|&(t, x)| key(t, x)).collect(),
        }
    }

    #[test]
    fn the_camera_is_at_each_key_at_its_time_and_eases_between() {
        let p = path(&[(1.0, 0.0), (3.0, 2.0)]);
        assert_eq!(pose_at(&p, 1.0), p.keys[0].pose);
        assert_eq!(pose_at(&p, 3.0), p.keys[1].pose);
        // Before and after: held.
        assert_eq!(pose_at(&p, 0.0), p.keys[0].pose);
        assert_eq!(pose_at(&p, 9.0), p.keys[1].pose);
        // Halfway in time, halfway there; slow at the ends.
        assert!((pose_at(&p, 2.0).eye.x - 1.0).abs() < 1e-5);
        assert!(pose_at(&p, 1.2).eye.x < 0.2);
    }

    #[test]
    fn the_camera_goes_through_a_middle_key_without_stopping() {
        let p = path(&[(0.0, 0.0), (1.0, 1.0), (3.0, 3.0)]);
        let speed = |t: f32| (pose_at(&p, t + 1e-3).eye.x - pose_at(&p, t - 1e-3).eye.x) / 2e-3;
        // As fast on both sides of the key, and as fast as from the key
        // before to the key after.
        let (before, after) = (speed(1.0 - 0.01), speed(1.0 + 0.01));
        assert!((before - after).abs() < 0.05, "{before} {after}");
        assert!((after - 1.0).abs() < 0.05, "{after}");
    }

    #[test]
    fn a_stop_key_brings_the_camera_to_rest_and_linear_keys_go_straight() {
        let speed = |p: &CameraPath, t: f32| {
            (pose_at(p, t + 1e-3).eye - pose_at(p, t - 1e-3).eye).length() / 2e-3
        };
        let smooth = path(&[(0.0, 0.0), (1.0, 1.0), (3.0, 3.0)]);
        let stop = with_motion(&smooth, 1, KeyMotion::Stop);
        assert!(speed(&smooth, 1.0) > 0.9);
        assert!(speed(&stop, 1.0) < 0.01, "{}", speed(&stop, 1.0));
        assert_eq!(pose_at(&stop, 1.0), stop.keys[1].pose);

        // Every key linear: a steady speed, the same just after the start
        // as halfway.
        let mut line = path(&[(0.0, 0.0), (2.0, 2.0), (3.0, 4.0)]);
        for k in 0..3 {
            line = with_motion(&line, k, KeyMotion::Linear);
        }
        assert!((speed(&line, 0.01) - 1.0).abs() < 1e-2);
        assert!((pose_at(&line, 0.5).eye.x - 0.5).abs() < 1e-5);
        assert!((pose_at(&line, 2.5).eye.x - 3.0).abs() < 1e-5);
        // A sharp change of speed at the middle key, as a line has.
        assert!((speed(&line, 2.1) - 2.0).abs() < 1e-2);
    }

    #[test]
    fn a_key_goes_at_the_playhead_or_updates_the_one_there() {
        let p = path(&[(0.0, 0.0), (2.0, 1.0)]);
        let pose = key(0.0, 5.0).pose;
        let (between, k) = add_key(&p, 1.0, pose);
        assert_eq!((k, between.keys[1].time), (1, 1.0));
        assert!(between.is_valid());
        // Past the last key, as far as the end.
        let (after, k) = add_key(&p, 3.5, pose);
        assert_eq!((k, after.keys[2].time), (2, 3.5));
        // On a key: that key, with the new camera.
        let (updated, k) = add_key(&p, 2.01, pose);
        assert_eq!((k, updated.keys.len()), (1, 2));
        assert_eq!(updated.keys[1], PathKey::new(2.0, pose));
    }

    #[test]
    fn keys_keep_their_order_and_stay_within_the_path() {
        let p = path(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]);
        assert_eq!(retime(&p, 1, 5.0).keys[1].time, 2.0 - MIN_GAP);
        assert_eq!(retime(&p, 2, 9.0).keys[2].time, 4.0, "the end");
        assert_eq!(retime(&p, 0, -1.0).keys[0].time, 0.0);
        assert_eq!(retime(&p, 5, 0.5), p);
        assert!(remove_key(&path(&[(0.0, 0.0)]), 0).is_none());
        assert_eq!(remove_key(&p, 1).unwrap().keys.len(), 2);
        assert_eq!(eye_line(&p).len(), 73);
    }

    #[test]
    fn a_longer_path_keeps_its_keys_and_a_shorter_one_squeezes_them() {
        let times = |p: &CameraPath| p.keys.iter().map(|k| k.time).collect::<Vec<_>>();
        let p = path(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]);
        let long = with_duration(&p, 10.0);
        assert_eq!((long.duration, times(&long)), (10.0, vec![0.0, 1.0, 2.0]));
        assert_eq!(with_duration(&p, 3.0).keys, p.keys);
        let short = with_duration(&p, 1.0);
        assert_eq!((short.duration, times(&short)), (1.0, vec![0.0, 0.5, 1.0]));
        assert!(short.is_valid());
        let spread_out = spread(&long).unwrap();
        assert_eq!(times(&spread_out), [0.0, 5.0, 10.0]);
        assert!(spread(&spread_out).is_none());
    }
}
