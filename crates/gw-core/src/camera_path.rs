//! Camera paths: a camera's way through the scene, for a fly-through. A
//! path is keyed: a camera ([`ViewPose`]) at each of some times, which a
//! player goes between. Paths are objects of the scene, kept in the document
//! like saved views ([`crate::saved_view`]): listed, drawn in the viewport
//! while visible, saved with the project and changed by edits
//! ([`crate::Edit::AddPath`] and its kin), so undo takes changes back. In
//! world space, they move with the whole scene ([`crate::Edit::MoveScene`]).

use crate::Command;
use crate::Document;
use crate::saved_view::ViewPose;
use crate::scene_setup::SceneMove;

/// A camera on a path at a time. Build one with [`PathKey::new`] (and
/// `..` from it), as later versions may add fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathKey {
    /// Seconds from the path's start.
    pub time: f32,
    pub pose: ViewPose,
    /// How the camera moves through it.
    pub motion: KeyMotion,
}

impl PathKey {
    /// A key of `pose` at `time`, passed through smoothly.
    pub fn new(time: f32, pose: ViewPose) -> Self {
        Self {
            time,
            pose,
            motion: KeyMotion::default(),
        }
    }
}

/// How a path's camera moves through a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyMotion {
    /// On along a curve through the keys before and after, without
    /// stopping; at the path's first and last key, it comes to rest.
    #[default]
    Smooth,
    /// It slows down to a stop at the key, and starts off again from it.
    Stop,
    /// Straight on to the keys on either side, at a steady speed: between
    /// two such keys the camera moves in a straight line.
    Linear,
}

/// A camera path.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraPath {
    pub name: String,
    /// Drawn in the viewport.
    pub visible: bool,
    /// How long it takes, in seconds: from 0 to here, its last key at or
    /// before it (the camera holds still after it).
    pub duration: f32,
    /// In time order, one at least.
    pub keys: Vec<PathKey>,
}

impl CameraPath {
    /// Whether an edit can keep it: a key at least, at times from 0 to its
    /// duration (finite and more than 0), each later than the one before,
    /// each a valid camera ([`ViewPose::is_valid`]).
    pub fn is_valid(&self) -> bool {
        let times_rise = self.keys.windows(2).all(|w| w[0].time < w[1].time);
        let in_time = |k: &PathKey| k.time >= 0.0 && k.time <= self.duration;
        !self.keys.is_empty()
            && self.duration.is_finite()
            && self.duration > 0.0
            && times_rise
            && self.keys.iter().all(|k| in_time(k) && k.pose.is_valid())
    }

    /// When its last key is.
    pub fn last_key_time(&self) -> f32 {
        self.keys.last().map_or(0.0, |k| k.time)
    }

    /// Where `scene_move` takes it.
    #[must_use]
    pub fn moved(&self, scene_move: &SceneMove) -> Self {
        Self {
            keys: self
                .keys
                .iter()
                .map(|k| PathKey {
                    pose: k.pose.moved(scene_move),
                    ..*k
                })
                .collect(),
            ..self.clone()
        }
    }
}

/// Sets the document's camera paths: the edits that add, change and remove
/// one, and a scene's move, swap the whole list (it's small).
pub(crate) struct SetPaths {
    pub name: String,
    pub old: Vec<CameraPath>,
    pub new: Vec<CameraPath>,
}

impl Command for SetPaths {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        *doc.paths_mut() = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        *doc.paths_mut() = self.old.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn key(time: f32) -> PathKey {
        PathKey::new(
            time,
            ViewPose {
                eye: Vec3::new(time, 1.0, 5.0),
                target: Vec3::ZERO,
                fov_y: 1.0,
                orthographic: false,
            },
        )
    }

    fn path(times: &[f32]) -> CameraPath {
        CameraPath {
            name: "p".into(),
            visible: true,
            duration: 5.0,
            keys: times.iter().map(|&t| key(t)).collect(),
        }
    }

    #[test]
    fn a_path_needs_keys_in_time_order() {
        assert!(path(&[0.0]).is_valid());
        assert!(path(&[0.5, 2.0, 4.0]).is_valid());
        assert_eq!(path(&[0.5, 2.0, 4.0]).last_key_time(), 4.0);
        assert!(!path(&[0.0, 6.0]).is_valid(), "a key after the end");
        assert!(
            !CameraPath {
                duration: 0.0,
                ..path(&[0.0])
            }
            .is_valid()
        );
        assert!(!path(&[]).is_valid());
        assert!(!path(&[2.0, 1.0]).is_valid());
        assert!(!path(&[1.0, 1.0]).is_valid(), "two keys at one time");
        assert!(!path(&[-1.0, 1.0]).is_valid());
        assert!(!path(&[0.0, f32::INFINITY]).is_valid());
        let mut bad = path(&[0.0, 1.0]);
        bad.keys[1].pose.target = bad.keys[1].pose.eye;
        assert!(!bad.is_valid());
    }
}
