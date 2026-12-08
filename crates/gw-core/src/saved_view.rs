//! Saved views: cameras kept in the document as objects of the scene, to go
//! back to and to render from. Each is listed, drawn in the viewport while
//! it's visible, saved with the project and changed by edits
//! ([`crate::Edit::AddView`] and its kin), so undo takes changes back. Like
//! measurements they're in world space: moving a layer leaves them where
//! they are, moving the whole scene ([`crate::Edit::MoveScene`]) moves them
//! along.

use glam::camera::rh::{proj, view};
use glam::{Mat4, Vec3};

use crate::Command;
use crate::Document;
use crate::scene_setup::SceneMove;

/// Where a camera is and what it sees: the viewport's orbit camera, as it
/// can be put back. It looks from `eye` at `target` (the point it orbits
/// around) with the scene's up axis up on screen, so it has no roll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPose {
    pub eye: Vec3,
    pub target: Vec3,
    /// The vertical field of view, in radians. An orthographic view shows
    /// what a perspective one shows at the target's depth, so it sets its
    /// scale too.
    pub fov_y: f32,
    pub orthographic: bool,
}

impl ViewPose {
    /// Whether an edit can keep it: finite, the eye apart from the target,
    /// and a field of view between 0 and 180°.
    pub fn is_valid(&self) -> bool {
        self.eye.is_finite()
            && self.target.is_finite()
            && self.distance() > 1e-6
            && self.fov_y > 0.0
            && self.fov_y < std::f32::consts::PI
    }

    /// From the eye to the target.
    pub fn distance(&self) -> f32 {
        self.eye.distance(self.target)
    }

    /// Where `scene_move` takes it.
    #[must_use]
    pub fn moved(&self, scene_move: &SceneMove) -> Self {
        Self {
            eye: scene_move.point(self.eye),
            target: scene_move.point(self.target),
            ..*self
        }
    }

    /// World to camera (right-handed, looking down -Z), with `up` (the
    /// scene's up direction) up on screen. Looking straight along it, the
    /// screen's up is a direction square to it.
    pub fn view_matrix(&self, up: Vec3) -> Mat4 {
        let forward = (self.target - self.eye).normalize_or(Vec3::NEG_Z);
        let up = if forward.cross(up).length_squared() < 1e-10 {
            forward.any_orthonormal_vector()
        } else {
            up
        };
        view::look_to_mat4(self.eye, forward, up)
    }

    /// Camera to clip space (reversed depth's DirectX convention, as the
    /// viewport's) for a view `aspect` times as wide as high. The depth
    /// range scales with the distance to the target, as the viewport's.
    pub fn projection(&self, aspect: f32) -> Mat4 {
        let distance = self.distance();
        let far = distance * 1000.0 + 1000.0;
        if self.orthographic {
            let half_height = distance * (self.fov_y * 0.5).tan();
            let half_width = half_height * aspect;
            // The shaders don't cull by depth in orthographic views (they
            // draw what's behind the eye too), so the range is symmetric.
            proj::directx::orthographic(
                -half_width,
                half_width,
                -half_height,
                half_height,
                -far,
                far,
            )
        } else {
            let near = (distance * 0.001).max(1e-4);
            proj::directx::perspective(self.fov_y, aspect, near, far)
        }
    }
}

/// A saved view.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedView {
    pub name: String,
    /// Drawn in the viewport.
    pub visible: bool,
    pub pose: ViewPose,
}

impl SavedView {
    /// Whether an edit can keep it: [`ViewPose::is_valid`].
    pub fn is_valid(&self) -> bool {
        self.pose.is_valid()
    }
}

/// Sets the document's saved views: the edits that add, change and remove
/// one, and a scene's move, swap the whole list (it's small).
pub(crate) struct SetViews {
    pub name: String,
    pub old: Vec<SavedView>,
    pub new: Vec<SavedView>,
}

impl Command for SetViews {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        *doc.views_mut() = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        *doc.views_mut() = self.old.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec4Swizzles as _};

    fn pose() -> ViewPose {
        ViewPose {
            eye: Vec3::new(0.0, 1.0, 5.0),
            target: Vec3::new(0.0, 1.0, 0.0),
            fov_y: 1.0,
            orthographic: false,
        }
    }

    #[test]
    fn the_target_is_ahead_in_the_middle_of_the_view() {
        for orthographic in [false, true] {
            let p = ViewPose {
                orthographic,
                ..pose()
            };
            let clip = p.projection(1.5) * p.view_matrix(Vec3::Y) * p.target.extend(1.0);
            let ndc = clip.xyz() / clip.w;
            assert!(ndc.x.abs() < 1e-5 && ndc.y.abs() < 1e-5, "{ndc}");
            assert!(ndc.z > 0.0 && ndc.z < 1.0, "{ndc}");
            // Up is up on screen.
            let above = p.view_matrix(Vec3::Y) * (p.target + Vec3::Y).extend(1.0);
            assert!(above.y > 0.0);
        }
        // Looking straight down still makes a view.
        let down = ViewPose {
            eye: Vec3::new(0.0, 5.0, 0.0),
            target: Vec3::ZERO,
            ..pose()
        };
        assert!(down.view_matrix(Vec3::Y).is_finite());
    }

    #[test]
    fn a_scene_move_takes_the_view_along() {
        let m = SceneMove {
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: 2.0,
            translation: Vec3::X,
        };
        let moved = pose().moved(&m);
        assert!((moved.distance() - 10.0).abs() < 1e-5);
        assert_eq!(moved.fov_y, pose().fov_y);
        assert!(moved.target.abs_diff_eq(Vec3::new(1.0, 2.0, 0.0), 1e-5));
    }

    #[test]
    fn a_view_needs_an_eye_apart_from_its_target_and_a_field_of_view() {
        assert!(pose().is_valid());
        let p = pose();
        assert!(!ViewPose { eye: p.target, ..p }.is_valid());
        assert!(!ViewPose { fov_y: 0.0, ..p }.is_valid());
        assert!(
            !ViewPose {
                fov_y: f32::NAN,
                ..p
            }
            .is_valid()
        );
        assert!(
            !ViewPose {
                eye: Vec3::NAN,
                ..p
            }
            .is_valid()
        );
    }
}
