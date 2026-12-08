//! Handles of cameras in the viewport, for saved views and camera paths'
//! keys: a dot at a camera's eye, which moves it (still looking at what it
//! did), and a ring where it looks, which aims it.
//!
//! The dot moves across the viewport, in the plane through where it was
//! that faces the viewport's camera: a camera goes in open space, where
//! there's nothing to point at, and stays as far away as it was. The ring
//! goes onto the surface under the pointer (splats or meshes, picked on the
//! GPU), so the camera looks at what's pointed at; over nothing solid, it
//! moves across the viewport in the plane through where it is.

use gw_plugin_api::egui::{Color32, CursorIcon, Pos2};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::{Answer, RequestId, ToolContext};
use gw_plugin_kit::SurfacePicker;
use gw_plugin_kit::overlay::pointer_ray;

use crate::draw::{Canvas, Look};

/// How near (in points) the pointer catches a handle.
const REACH: f32 = 8.0;

/// The part of a camera a handle moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Where it is, looking at what it did.
    Eye,
    /// What it looks at.
    Target,
}

/// What a handle did once let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// Camera `.0`'s dot was clicked, not dragged.
    Clicked(usize),
    /// Camera `camera` is `pose` now, its `part` moved.
    Moved {
        camera: usize,
        part: Part,
        pose: ViewPose,
    },
}

/// A camera dragged by a handle: `owner`'s camera `camera` (a path's key,
/// say), as it was at the press (`start`) and is now, and where the press
/// was; `moved` once the pointer has gone a few points from it (a press
/// let go before that is a click).
#[derive(Clone, Copy, Debug)]
struct Drag {
    owner: usize,
    camera: usize,
    part: Part,
    start: ViewPose,
    now: ViewPose,
    press: Pos2,
    moved: bool,
}

/// The handles of some cameras, and the one being dragged.
#[derive(Default)]
pub struct CameraHandles {
    drag: Option<Drag>,
    /// The surface under the pointer, for the ring.
    picker: SurfacePicker,
}

impl CameraHandles {
    /// The camera of `owner`'s being dragged, as it is now: its index and
    /// pose.
    pub fn dragged(&self, owner: usize) -> Option<(usize, ViewPose)> {
        self.drag
            .filter(|d| d.owner == owner)
            .map(|d| (d.camera, d.now))
    }

    /// Drops a drag and the picks under way (the handles went).
    pub fn reset(&mut self) {
        self.drag = None;
        self.picker.reset();
    }

    /// Takes the answer to one of its picks: `false` if `id` isn't one.
    pub fn answered(&mut self, id: RequestId, answer: &Answer) -> bool {
        self.picker.answered(id, answer)
    }

    /// Draws the handles of `cameras` (`owner`'s, a path's index say), a
    /// ring for those `aims` picks, and drags them. Returns whether the
    /// pointer is on one or dragging one, and what one did when let go.
    pub fn run(
        &mut self,
        ctx: &mut ToolContext<'_>,
        owner: usize,
        cameras: &[ViewPose],
        aims: impl Fn(usize) -> bool,
        color: Color32,
    ) -> (bool, Option<Outcome>) {
        let canvas = Canvas::of_tool(ctx);
        let handles = handles(&canvas, cameras, aims, color);
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        // The nearest within reach; rings drawn last, so over dots.
        let hovered = pointer.and_then(|pos| {
            handles
                .iter()
                .rev()
                .filter_map(|&(i, part, p)| Some((i, part, canvas.point(p)?.distance(pos))))
                .filter(|(.., d)| *d <= REACH)
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(i, part, _)| (i, part))
        });
        let held = self
            .drag
            .filter(|d| d.owner == owner)
            .map(|d| (d.camera, d.part));
        for &(i, part, p) in &handles {
            let on = held.map_or(hovered == Some((i, part)), |h| h == (i, part));
            canvas.handle(p, color, part == Part::Target, on);
        }
        if self.drag.is_none()
            && pressed
            && ctx.response().hovered()
            && ctx.can_edit()
            && let (Some((camera, part)), Some(press)) = (hovered, pointer)
        {
            self.picker.reset();
            let pose = cameras[camera];
            self.drag = Some(Drag {
                owner,
                camera,
                part,
                start: pose,
                now: pose,
                press,
                moved: false,
            });
        }
        let Some(mut drag) = self.drag.filter(|d| d.owner == owner) else {
            if hovered.is_some() {
                ctx.ui().ctx().set_cursor_icon(CursorIcon::Grab);
            }
            return (hovered.is_some() && ctx.can_edit(), None);
        };
        ctx.ui().ctx().set_cursor_icon(CursorIcon::Grabbing);
        if down {
            if let Some(pos) = pointer {
                drag.moved |= pos.distance(drag.press) > 3.0;
                if drag.moved {
                    drag.now = self.dragged_pose(ctx, &drag, pos).unwrap_or(drag.now);
                }
            }
            self.drag = Some(drag);
            return (true, None);
        }
        self.reset();
        let outcome = if !drag.moved {
            Outcome::Clicked(drag.camera)
        } else {
            Outcome::Moved {
                camera: drag.camera,
                part: drag.part,
                pose: drag.now,
            }
        };
        (true, Some(outcome))
    }

    /// The camera `drag` makes with the pointer at `pos` (see the module's
    /// docs); `None` for one that isn't a camera (an eye on its target).
    fn dragged_pose(
        &mut self,
        ctx: &mut ToolContext<'_>,
        drag: &Drag,
        pos: Pos2,
    ) -> Option<ViewPose> {
        let camera = ctx.camera();
        let facing = (camera.target - camera.eye).normalize_or_zero();
        let view = ctx.view();
        let rect = ctx.response().rect;
        let across = |p: Pos2, through: Vec3| {
            let (origin, direction) = pointer_ray(&view, rect, p)?;
            on_plane(origin, direction, through, facing)
        };
        let pose = match drag.part {
            Part::Eye => {
                let from = drag.start.eye;
                ViewPose {
                    eye: from + across(pos, from)? - across(drag.press, from)?,
                    ..drag.start
                }
            }
            Part::Target => {
                let _ = self.picker.update(ctx);
                let target = match self.picker.hover() {
                    Some(surface) => surface,
                    None => across(pos, drag.now.target)?,
                };
                ViewPose {
                    target,
                    ..drag.start
                }
            }
        };
        pose.is_valid().then_some(pose)
    }
}

/// The handles of `cameras`, drawn by `canvas` (but for those it doesn't
/// draw, seen from their own eye), with a line from each eye `aims` picks
/// to where it looks: each one's camera, part and place.
fn handles(
    canvas: &Canvas<'_>,
    cameras: &[ViewPose],
    aims: impl Fn(usize) -> bool,
    color: Color32,
) -> Vec<(usize, Part, Vec3)> {
    let shown = || cameras.iter().enumerate().filter(|(_, c)| canvas.shows(c));
    let mut handles: Vec<_> = shown().map(|(i, c)| (i, Part::Eye, c.eye)).collect();
    for (i, camera) in shown().filter(|(i, _)| aims(*i)) {
        let look = Look {
            color,
            active: false,
            size: 0.0,
            name: None,
        };
        canvas.line(&[camera.eye, camera.target], &look);
        handles.push((i, Part::Target, camera.target));
    }
    handles
}

/// Where the line from `origin` along `direction` meets the plane through
/// `point` facing `normal`; `None` along it.
fn on_plane(origin: Vec3, direction: Vec3, point: Vec3, normal: Vec3) -> Option<Vec3> {
    let along = direction.dot(normal);
    if along.abs() < 1e-6 {
        return None;
    }
    Some(origin + direction * ((point - origin).dot(normal) / along))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_meets_a_plane_facing_it() {
        let hit = on_plane(
            Vec3::new(1.0, 2.0, 10.0),
            Vec3::NEG_Z,
            Vec3::new(0.0, 0.0, 3.0),
            Vec3::Z,
        );
        assert_eq!(hit, Some(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(
            on_plane(Vec3::ZERO, Vec3::X, Vec3::Z, Vec3::Z),
            None,
            "along it"
        );
    }
}
