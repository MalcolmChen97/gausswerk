//! Drawing cameras in the viewport: saved views and camera paths' keys,
//! each as a pyramid from its eye to a frame, and paths as lines.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::{OverlayContext, ToolContext, ViewInfo};
use gw_plugin_kit::overlay::{label, to_screen};

/// The color saved views are drawn in.
pub const VIEW: Color32 = Color32::from_rgb(255, 196, 92);
/// The color camera paths are drawn in.
pub const PATH: Color32 = Color32::from_rgb(120, 205, 255);

/// Whether a camera path is playing, which the views' section and the
/// paths' share: while one plays the viewport is the path's camera, a
/// preview of its shot, so neither draws its cameras over it. An atomic,
/// as the panels may live on different threads; a lock would make the web
/// build's UI thread wait.
#[derive(Clone, Default)]
pub struct Playing(Arc<AtomicBool>);

impl Playing {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn set(&self, playing: bool) {
        self.0.store(playing, Ordering::Relaxed);
    }
}

/// Where cameras are drawn: the viewport's painter and camera, and the
/// scene's up direction.
pub struct Canvas<'a> {
    painter: &'a egui::Painter,
    view: ViewInfo,
    rect: egui::Rect,
    /// The viewport camera's eye: a camera seen from there isn't drawn, as
    /// it would only outline the viewport.
    eye: Vec3,
    up: Vec3,
}

/// How a camera is drawn.
pub struct Look<'a> {
    pub color: Color32,
    /// Brighter, wider, and named.
    pub active: bool,
    /// How far its frame is from its eye, as a share of the distance to
    /// what it looks at.
    pub size: f32,
    pub name: Option<&'a str>,
}

impl<'a> Canvas<'a> {
    pub fn of_overlay(ctx: &OverlayContext<'a>) -> Self {
        let camera = ctx.camera();
        Self {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.rect(),
            eye: camera.eye,
            up: camera.up_frame * Vec3::Y,
        }
    }

    pub fn of_tool(ctx: &ToolContext<'a>) -> Self {
        let camera = ctx.camera();
        Self {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.response().rect,
            eye: camera.eye,
            up: camera.up_frame * Vec3::Y,
        }
    }

    fn screen(&self, p: Vec3) -> Option<Pos2> {
        to_screen(&self.view, self.rect, p)
    }

    /// Draws `pose` as a camera: a pyramid from its eye (a box, for an
    /// orthographic one) to a frame of the viewport's shape, with a
    /// triangle over the frame's top.
    pub fn camera(&self, pose: &ViewPose, look: &Look<'_>) {
        if !pose.is_valid() || pose.eye.distance(self.eye) < pose.distance() * 1e-3 {
            return;
        }
        let glyph = camera_glyph(pose, self.up, self.rect.aspect_ratio(), look.size);
        let color = shade(look);
        let stroke = Stroke::new(if look.active { 2.0 } else { 1.25 }, color);
        for [a, b] in glyph.edges() {
            if let (Some(a), Some(b)) = (self.screen(a), self.screen(b)) {
                self.painter.line_segment([a, b], stroke);
            }
        }
        let top: Option<Vec<Pos2>> = glyph.top.iter().map(|p| self.screen(*p)).collect();
        if let Some(top) = top {
            self.painter
                .add(egui::Shape::convex_polygon(top, color, Stroke::NONE));
        }
        if let (Some(name), Some(at)) = (look.name, self.screen(pose.eye)) {
            label(self.painter, at + egui::vec2(0.0, 16.0), name);
        }
    }

    /// Draws a line through `points`, broken where it goes behind the eye.
    pub fn line(&self, points: &[Vec3], look: &Look<'_>) {
        let stroke = Stroke::new(if look.active { 2.0 } else { 1.25 }, shade(look));
        let mut run: Vec<Pos2> = Vec::new();
        for p in points {
            match self.screen(*p) {
                Some(s) => run.push(s),
                None => self.end_line(&mut run, stroke),
            }
        }
        self.end_line(&mut run, stroke);
    }

    fn end_line(&self, run: &mut Vec<Pos2>, stroke: Stroke) {
        if run.len() > 1 {
            self.painter
                .add(egui::Shape::line(std::mem::take(run), stroke));
        }
        run.clear();
    }
}

/// The color `look` draws in: dimmer unless active.
fn shade(look: &Look<'_>) -> Color32 {
    if look.active {
        look.color
    } else {
        look.color.gamma_multiply(0.6)
    }
}

/// A camera's outline in world space.
struct Glyph {
    /// The frame's corners near the eye (all the eye, in perspective) and
    /// away from it, each top left, top right, bottom right, bottom left.
    near: [Vec3; 4],
    far: [Vec3; 4],
    /// A triangle over the far frame's top edge, showing which way is up.
    top: [Vec3; 3],
}

impl Glyph {
    fn edges(&self) -> Vec<[Vec3; 2]> {
        let mut edges = Vec::with_capacity(12);
        for k in 0..4 {
            let next = (k + 1) % 4;
            edges.push([self.far[k], self.far[next]]);
            edges.push([self.near[k], self.far[k]]);
            if self.near[k] != self.near[next] {
                edges.push([self.near[k], self.near[next]]);
            }
        }
        edges
    }
}

/// The outline of the camera `pose` (with `up` up, a frame `aspect` times
/// as wide as high), its frame `size` of the way to its target, so it's
/// drawn at the scale of what it looks at.
fn camera_glyph(pose: &ViewPose, up: Vec3, aspect: f32, size: f32) -> Glyph {
    let to_world: Mat4 = pose.view_matrix(up).inverse();
    let right = to_world.x_axis.truncate();
    let up = to_world.y_axis.truncate();
    let forward = -to_world.z_axis.truncate();
    let depth = pose.distance() * size;
    let half_height = depth * (pose.fov_y * 0.5).tan();
    let half_width = half_height * aspect;
    let frame = |center: Vec3| {
        [
            center - right * half_width + up * half_height,
            center + right * half_width + up * half_height,
            center + right * half_width - up * half_height,
            center - right * half_width - up * half_height,
        ]
    };
    let far = frame(pose.eye + forward * depth);
    let near = if pose.orthographic {
        frame(pose.eye)
    } else {
        [pose.eye; 4]
    };
    let lift = half_height * 0.25;
    let mid = (far[0] + far[1]) * 0.5;
    let top = [
        mid - right * half_width * 0.3 + up * lift,
        mid + up * (lift + half_height * 0.35),
        mid + right * half_width * 0.3 + up * lift,
    ];
    Glyph { near, far, top }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose() -> ViewPose {
        ViewPose {
            eye: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            fov_y: 1.0,
            orthographic: false,
        }
    }

    #[test]
    fn the_glyph_points_where_the_camera_looks_with_its_top_up() {
        let glyph = camera_glyph(&pose(), Vec3::Y, 2.0, 0.2);
        // A fifth of the way to the target, twice as wide as high.
        for p in glyph.far {
            assert!((p.z - 4.0).abs() < 1e-5, "{p}");
        }
        let width = glyph.far[0].distance(glyph.far[1]);
        let height = glyph.far[1].distance(glyph.far[2]);
        assert!((width - 2.0 * height).abs() < 1e-4);
        assert!(glyph.top[1].y > glyph.far[0].y);
        assert_eq!(glyph.edges().len(), 8, "a pyramid: no near frame");
        let ortho = ViewPose {
            orthographic: true,
            ..pose()
        };
        assert_eq!(camera_glyph(&ortho, Vec3::Y, 2.0, 0.2).edges().len(), 12);
    }
}
