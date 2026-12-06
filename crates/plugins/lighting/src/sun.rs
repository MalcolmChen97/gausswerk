//! The sun's handle: the sun on a dome around the orbit point, shown
//! while the Scene is active and the sun shines, and dragged to point it.

use gw_plugin_api::egui::{self, Color32, Pos2, Shape, Stroke};
use gw_plugin_api::glam::{Quat, Vec3};
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::{CameraFocus, LightingSettings, ToolContext, ViewInfo};
use gw_plugin_kit::overlay::{pointer_ray, to_screen};

/// How near the sun, in points, a press grabs it.
const HANDLE_REACH: f32 = 10.0;
/// The dome's radius on screen, as a share of half the viewport's height.
const DOME_SHARE: f32 = 0.6;
const SUN: Color32 = Color32::from_rgb(255, 196, 64);

/// The sun being dragged.
#[derive(Default)]
pub(crate) struct SunHandle {
    drag: Option<Drag>,
    /// The lighting with the sun where it's dragged to, shown until the
    /// drag ends and it becomes an edit.
    held: Option<LightingSettings>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    /// On the dome's far half.
    far: bool,
    /// The pointer is past the dome's outline.
    outside: bool,
}

/// The dome as the view shows it: around the orbit point, the same size on
/// screen however far the camera is.
#[derive(Clone, Copy, Debug)]
struct Dome {
    center: Vec3,
    radius: f32,
    /// The camera's position; `None` in an orthographic view, which looks
    /// along `forward` from everywhere.
    eye: Option<Vec3>,
    forward: Vec3,
}

impl Dome {
    fn new(camera: &CameraFocus, view: &ViewInfo) -> Self {
        // 1 / tan(half the field of view) in perspective, 1 / half the
        // height in view in orthographic.
        let scale = view.proj.y_axis.y.abs().max(1e-6);
        let depth = if camera.orthographic {
            1.0
        } else {
            camera.distance
        };
        Self {
            center: camera.target,
            radius: DOME_SHARE * depth / scale,
            eye: (!camera.orthographic).then_some(camera.eye),
            forward: -view.view.inverse().z_axis.truncate().normalize(),
        }
    }

    fn point(&self, direction: Vec3) -> Vec3 {
        self.center + direction * self.radius
    }

    /// Whether the dome's point towards `direction` faces away from the camera.
    fn is_far(&self, direction: Vec3) -> bool {
        let toward_camera = match self.eye {
            Some(eye) => eye - self.point(direction),
            None => -self.forward,
        };
        direction.dot(toward_camera) < 0.0
    }

    /// The direction from the center to where the line `(origin, along)`
    /// (`along` a unit vector away from the camera) crosses the dome, on
    /// the far half or the near one; `None` if it misses the dome.
    fn crossing(&self, origin: Vec3, along: Vec3, far: bool) -> Option<Vec3> {
        let to_origin = origin - self.center;
        let b = to_origin.dot(along);
        let gap = b * b - (to_origin.length_squared() - self.radius * self.radius);
        if gap < 0.0 {
            return None;
        }
        let t = if far {
            -b + gap.sqrt()
        } else {
            -b - gap.sqrt()
        };
        Some((origin + along * t - self.center).normalize())
    }

    /// The direction to the dome's outline on the side of the line
    /// `(origin, along)`, which misses it. In perspective the outline is
    /// where lines from the eye touch the dome, a little towards the eye
    /// from the plane through its center.
    fn edge(&self, origin: Vec3, along: Vec3) -> Option<Vec3> {
        let (toward_camera, cos) = match self.eye {
            Some(eye) => (
                (eye - self.center).normalize(),
                (self.radius / eye.distance(self.center)).min(1.0),
            ),
            None => (-self.forward, 0.0),
        };
        let nearest = origin + along * (self.center - origin).dot(along);
        let side = (nearest - self.center)
            .reject_from_normalized(toward_camera)
            .normalize_or_zero();
        (side != Vec3::ZERO).then(|| toward_camera * cos + side * (1.0 - cos * cos).sqrt())
    }

    /// The dome's outline: the radius, in world units in the plane through
    /// its center facing the camera, that the edge shows at.
    fn outline_radius(&self) -> f32 {
        match self.eye {
            Some(eye) => {
                let distance = eye.distance(self.center);
                self.radius * distance
                    / (distance * distance - self.radius * self.radius)
                        .max(1e-12)
                        .sqrt()
            }
            None => self.radius,
        }
    }
}

impl SunHandle {
    /// Drags the sun and draws it on its dome; returns whether the pointer
    /// is on the sun or dragging it.
    pub(crate) fn update(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        if !ctx.lighting().sun {
            self.drag = None;
            self.held = None;
            return false;
        }
        let camera = ctx.camera();
        let (view, rect) = (ctx.view(), ctx.response().rect);
        let dome = Dome::new(&camera, &view);
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let mut settings = self
            .held
            .take()
            .unwrap_or_else(|| ctx.document().lighting().clone());
        let sun = settings.sun_direction(camera.up_frame);
        // Edits held back (a job runs): the sun shows, but doesn't move.
        let near = ctx.can_edit()
            && pointer.is_some_and(|pos| {
                to_screen(&view, rect, dome.point(sun))
                    .is_some_and(|at| at.distance(pos) <= HANDLE_REACH)
            });
        if self.drag.is_none() && pressed && near && ctx.response().hovered() {
            self.drag = Some(Drag {
                far: dome.is_far(sun),
                outside: false,
            });
        }
        if let Some(drag) = self.drag.as_mut() {
            if down {
                if let Some(pos) = pointer
                    && let Some((origin, along)) = pointer_ray(&view, rect, pos)
                    && let Some(to) = follow(&dome, drag, origin, along)
                {
                    settings.point_sun(to, camera.up_frame);
                }
                ctx.preview_lighting(settings.clone());
                self.held = Some(settings.clone());
            } else {
                // Let go: one undo step for the whole drag.
                self.drag = None;
                if settings != *ctx.document().lighting() {
                    let lighting = settings.clone();
                    ctx.edit("Move Sun", Edit::SetLighting { lighting });
                }
            }
        }
        let sun = settings.sun_direction(camera.up_frame);
        draw(ctx.painter(), &view, rect, &dome, camera.up_frame, sun);
        self.drag.is_some() || (near && ctx.response().hovered())
    }
}

/// Where the sun goes for the pointer's line `(origin, along)`: the
/// crossing on the half it's on; past the outline, along the edge; back
/// inside, onto the other half.
fn follow(dome: &Dome, drag: &mut Drag, origin: Vec3, along: Vec3) -> Option<Vec3> {
    match dome.crossing(origin, along, drag.far) {
        Some(_) if drag.outside => {
            drag.outside = false;
            drag.far = !drag.far;
            dome.crossing(origin, along, drag.far)
        }
        Some(to) => Some(to),
        None => {
            drag.outside = true;
            dome.edge(origin, along)
        }
    }
}

/// The dome's outline and horizon, and the sun on it with a line to the
/// center: fainter, the line dashed, on the far half.
fn draw(
    painter: &egui::Painter,
    view: &ViewInfo,
    rect: egui::Rect,
    dome: &Dome,
    up_frame: Quat,
    sun: Vec3,
) {
    let screen = |p: Vec3| to_screen(view, rect, p);
    let faint = Color32::from_white_alpha(60);
    let Some(center) = screen(dome.center) else {
        return;
    };
    let right = view.view.inverse().x_axis.truncate().normalize();
    if let Some(edge) = screen(dome.center + right * dome.outline_radius()) {
        painter.circle_stroke(center, center.distance(edge), Stroke::new(1.0, faint));
    }
    // The horizon: its near half solid, its far half faint.
    let (x, z) = (up_frame * Vec3::X, up_frame * Vec3::Z);
    let around: Vec<(Vec3, Option<Pos2>)> = (0..=64)
        .map(|k| {
            let a = k as f32 / 64.0 * std::f32::consts::TAU;
            let d = x * a.cos() + z * a.sin();
            (d, screen(dome.point(d)))
        })
        .collect();
    for pair in around.windows(2) {
        if let [(d, Some(a)), (_, Some(b))] = pair {
            let color = if dome.is_far(*d) {
                faint
            } else {
                Color32::from_white_alpha(140)
            };
            painter.line_segment([*a, *b], Stroke::new(1.0, color));
        }
    }
    let Some(at) = screen(dome.point(sun)) else {
        return;
    };
    if dome.is_far(sun) {
        let stroke = Stroke::new(1.5, SUN.gamma_multiply(0.5));
        painter.extend(Shape::dashed_line(&[center, at], stroke, 4.0, 4.0));
        painter.circle(at, 6.0, SUN.gamma_multiply(0.4), stroke);
    } else {
        painter.line_segment([center, at], Stroke::new(1.5, SUN));
        painter.circle(
            at,
            7.0,
            SUN,
            Stroke::new(1.5, Color32::from_black_alpha(160)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dome of radius 1 at the origin, seen from +Z, 5 away.
    fn dome() -> Dome {
        Dome {
            center: Vec3::ZERO,
            radius: 1.0,
            eye: Some(Vec3::new(0.0, 0.0, 5.0)),
            forward: Vec3::NEG_Z,
        }
    }

    /// The line from the eye towards `target`.
    fn line(target: Vec3) -> (Vec3, Vec3) {
        let eye = Vec3::new(0.0, 0.0, 5.0);
        (eye, (target - eye).normalize())
    }

    #[test]
    fn the_sun_crosses_the_half_it_is_on() {
        let dome = dome();
        let (origin, along) = line(Vec3::ZERO);
        let near = dome.crossing(origin, along, false).unwrap();
        let far = dome.crossing(origin, along, true).unwrap();
        assert!(near.abs_diff_eq(Vec3::Z, 1e-5), "{near}");
        assert!(far.abs_diff_eq(Vec3::NEG_Z, 1e-5), "{far}");
        assert!(!dome.is_far(near) && dome.is_far(far));
    }

    #[test]
    fn past_the_outline_it_slides_then_comes_back_on_the_other_half() {
        let dome = dome();
        let mut drag = Drag {
            far: false,
            outside: false,
        };
        let (origin, along) = line(Vec3::new(0.5, 0.0, 0.0));
        let first = follow(&dome, &mut drag, origin, along).unwrap();
        assert!(first.z > 0.0 && first.x > 0.0);
        // Past the edge: on it, towards the pointer.
        let (origin, along) = line(Vec3::new(3.0, 0.0, 0.0));
        let edge = follow(&dome, &mut drag, origin, along).unwrap();
        assert!(drag.outside);
        assert!(edge.y.abs() < 1e-6 && edge.x > 0.9, "{edge}");
        // On the outline: square to the line from the eye.
        let eye = Vec3::new(0.0, 0.0, 5.0);
        assert!(edge.dot(eye - dome.point(edge)).abs() < 1e-5);
        // Back inside: the far half.
        let (origin, along) = line(Vec3::new(0.5, 0.0, 0.0));
        let back = follow(&dome, &mut drag, origin, along).unwrap();
        assert!(drag.far && back.z < 0.0 && back.x > 0.0, "{back}");
    }

    #[test]
    fn the_outline_is_where_lines_stop_crossing() {
        let dome = dome();
        let r = dome.outline_radius();
        let (origin, along) = line(Vec3::new(r * 0.999, 0.0, 0.0));
        assert!(dome.crossing(origin, along, false).is_some());
        let (origin, along) = line(Vec3::new(r * 1.001, 0.0, 0.0));
        assert!(dome.crossing(origin, along, false).is_none());
    }
}
