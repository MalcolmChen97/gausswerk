//! What the app says about the scene besides the document: its state of the
//! editor (the active object, the view, the camera, what transforms act on),
//! lent to calls and jobs with it, and read through `document.active-object`
//! and the `app-control` interface.

use gw_plugin_api::glam::{Quat, Vec3};
use gw_plugin_api::{ActiveObject, EditorContext};

use crate::bindings::gausswerk::plugin::app_control::{HostCameraFocus, HostTransformTarget};
use crate::bindings::gausswerk::plugin::types::Quaternion;
use crate::cause::Cause;
use crate::engine::{self, Resource};
use crate::host::State;
use crate::settings::shared::Shared;
use crate::settings::view::View;

/// What the app says about the scene, as a call or job is lent it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seen {
    pub active: ActiveObject,
    pub view: View,
    pub shared: Shared,
    /// `None` before a scene is open.
    pub focus: Option<Focus>,
    pub target: Option<Target>,
    /// What had the call made: with the rest, so that a job the call starts
    /// has it too.
    pub cause: Cause,
}

impl Default for Seen {
    fn default() -> Self {
        Self {
            active: ActiveObject::Scene,
            view: View::default(),
            shared: Shared::default(),
            focus: None,
            target: None,
            cause: Cause::User,
        }
    }
}

impl Seen {
    pub(crate) fn of(ctx: &EditorContext<'_>) -> Self {
        Self {
            active: ctx.active_object(),
            view: View::of(ctx),
            shared: Shared::of(ctx),
            focus: Some(Focus::of(ctx)),
            target: Target::of(ctx),
            cause: Cause::User,
        }
    }

    /// Whether what a plugin shows may differ from what it showed with
    /// `before`, of the same document as it was if `same_document`: a
    /// changed one has it asked again already. The camera doesn't count, or
    /// panels would be asked every frame it moves.
    pub(crate) fn shows_anew(&self, before: &Self, same_document: bool) -> bool {
        let picked = self.active != before.active || self.target != before.target;
        self.view != before.view || self.shared != before.shared || (same_document && picked)
    }
}

/// Where the camera looks (`app-control.focus`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Focus {
    pub(crate) eye: Vec3,
    pub(crate) target: Vec3,
    pub(crate) distance: f32,
    pub(crate) fov_y: f32,
}

impl Focus {
    fn of(ctx: &EditorContext<'_>) -> Self {
        let camera = ctx.camera();
        Self {
            eye: camera.eye,
            target: camera.target,
            distance: camera.distance,
            fov_y: camera.fov_y,
        }
    }
}

/// What transforms act on (`app-control.target`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Target {
    pub(crate) pivot: Vec3,
    /// The axes to move, turn and scale along, by the user's orientation.
    pub(crate) axes: Quat,
    pub(crate) local_axes: Quat,
    pub(crate) splats: usize,
    pub(crate) faces: usize,
    pub(crate) soft: Option<f32>,
}

impl Target {
    /// `None` if it isn't anywhere (splats at NaN): it would never be equal
    /// to itself, and the plugin asked again every frame.
    fn of(ctx: &EditorContext<'_>) -> Option<Self> {
        let target = ctx.target();
        let axes = ctx.transform().axes(&target);
        let finite = target.pivot.is_finite() && target.orientation.is_finite();
        finite.then_some(Self {
            pivot: target.pivot,
            axes,
            local_axes: target.orientation,
            splats: target.selected,
            faces: target.faces,
            soft: target.soft,
        })
    }
}

fn to_wit(q: Quat) -> Quaternion {
    (q.w, q.x, q.y, q.z)
}

impl HostCameraFocus for State {
    fn eye(&mut self, focus: Resource<Focus>) -> engine::Result<(f32, f32, f32)> {
        Ok(self.table.get(&focus)?.eye.into())
    }

    fn target(&mut self, focus: Resource<Focus>) -> engine::Result<(f32, f32, f32)> {
        Ok(self.table.get(&focus)?.target.into())
    }

    fn distance(&mut self, focus: Resource<Focus>) -> engine::Result<f32> {
        Ok(self.table.get(&focus)?.distance)
    }

    fn field_of_view(&mut self, focus: Resource<Focus>) -> engine::Result<f32> {
        Ok(self.table.get(&focus)?.fov_y)
    }

    fn drop(&mut self, focus: Resource<Focus>) -> engine::Result<()> {
        self.table.delete(focus)?;
        Ok(())
    }
}

impl HostTransformTarget for State {
    fn pivot(&mut self, target: Resource<Target>) -> engine::Result<(f32, f32, f32)> {
        Ok(self.table.get(&target)?.pivot.into())
    }

    fn axes(&mut self, target: Resource<Target>) -> engine::Result<Quaternion> {
        Ok(to_wit(self.table.get(&target)?.axes))
    }

    fn local_axes(&mut self, target: Resource<Target>) -> engine::Result<Quaternion> {
        Ok(to_wit(self.table.get(&target)?.local_axes))
    }

    fn splats(&mut self, target: Resource<Target>) -> engine::Result<u32> {
        Ok(self.table.get(&target)?.splats as u32)
    }

    fn faces(&mut self, target: Resource<Target>) -> engine::Result<u32> {
        Ok(self.table.get(&target)?.faces as u32)
    }

    fn soft_radius(&mut self, target: Resource<Target>) -> engine::Result<Option<f32>> {
        Ok(self.table.get(&target)?.soft)
    }

    fn drop(&mut self, target: Resource<Target>) -> engine::Result<()> {
        self.table.delete(target)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_asked_again_for_the_view_and_the_target_but_not_the_camera() {
        let before = Seen::default();
        let target = Target {
            pivot: Vec3::ONE,
            axes: Quat::IDENTITY,
            local_axes: Quat::IDENTITY,
            splats: 1,
            faces: 0,
            soft: None,
        };
        let moved = Seen {
            target: Some(target),
            ..before
        };
        assert!(moved.shows_anew(&before, true));
        assert!(!moved.shows_anew(&before, false), "asked by the edit");
        let looked = Seen {
            focus: Some(Focus {
                eye: Vec3::Z,
                target: Vec3::ZERO,
                distance: 1.0,
                fov_y: 1.0,
            }),
            ..before
        };
        assert!(!looked.shows_anew(&before, true));
    }
}
