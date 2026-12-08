//! Drawing cameras in the viewport: saved views and camera paths' keys,
//! each as a pyramid from its eye to a frame, and paths as lines.
//!
//! Lines are clipped at the viewport's near plane, as the GPU clips what it
//! draws: a point just in front of the eye projects ever further out. And
//! egui joins a polyline's or a polygon's corners with an unlimited miter,
//! so a sharp corner on screen (a path's curve seen from its side, the
//! camera's top triangle seen edge-on) would shoot out as a long line: a
//! line breaks at a sharp turn, and the triangle fades out before it's a
//! sliver.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::{Mat4, Vec3, Vec4};
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::{OverlayContext, ToolContext, ViewInfo};
use gw_plugin_kit::overlay::label;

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
    /// The depth lines are clipped at: the viewport's near plane's, a
    /// thousandth of the way to what it looks at.
    near: f32,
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
            near: camera.pose().distance() * 1e-3,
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
            near: camera.pose().distance() * 1e-3,
        }
    }

    fn clip(&self, p: Vec3) -> Vec4 {
        self.view.proj * self.view.view * p.extend(1.0)
    }

    fn screen(&self, clip: Vec4) -> Pos2 {
        let ndc = clip.truncate() / clip.w;
        let rect = self.rect;
        Pos2::new(
            rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
            rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
        )
    }

    /// The segment from `a` to `b` on screen, cut where it goes behind the
    /// near plane; `None` if it's all behind.
    fn segment(&self, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
        let [a, b] = clip_segment(self.clip(a), self.clip(b), self.near)?;
        Some([self.screen(a), self.screen(b)])
    }

    /// `p` on screen, if it's in front of the near plane.
    pub fn point(&self, p: Vec3) -> Option<Pos2> {
        let clip = self.clip(p);
        (clip.w >= self.near).then(|| self.screen(clip))
    }

    /// Whether [`Self::camera`] draws `pose`: a camera, not seen from its
    /// own eye (where it would only outline the viewport).
    pub fn shows(&self, pose: &ViewPose) -> bool {
        pose.is_valid() && pose.eye.distance(self.eye) >= pose.distance() * 1e-3
    }

    /// Draws `pose` as a camera: a pyramid from its eye (a box, for an
    /// orthographic one) to a frame of the viewport's shape, with a
    /// triangle over the frame's top.
    pub fn camera(&self, pose: &ViewPose, look: &Look<'_>) {
        if !self.shows(pose) {
            return;
        }
        let glyph = camera_glyph(pose, self.up, self.rect.aspect_ratio(), look.size);
        let color = shade(look);
        let stroke = Stroke::new(if look.active { 2.0 } else { 1.25 }, color);
        for [a, b] in glyph.edges() {
            if let Some(segment) = self.segment(a, b) {
                self.painter.line_segment(segment, stroke);
            }
        }
        let top: Option<Vec<Pos2>> = glyph.top.iter().map(|p| self.point(*p)).collect();
        if let Some(top) = top {
            let shown = open_corners(&top);
            if shown > 0.0 {
                let fill = color.gamma_multiply(shown);
                self.painter
                    .add(egui::Shape::convex_polygon(top, fill, Stroke::NONE));
            }
        }
        if let (Some(name), Some(at)) = (look.name, self.point(pose.eye)) {
            label(self.painter, at + egui::vec2(0.0, 16.0), name);
        }
    }

    /// How far `pos` is from the line through `points` as drawn, in points;
    /// `None` when none of it is in front of the viewport.
    pub fn line_distance(&self, points: &[Vec3], pos: Pos2) -> Option<f32> {
        points
            .windows(2)
            .filter_map(|p| self.segment(p[0], p[1]))
            .map(|[a, b]| segment_distance(pos, a, b))
            .min_by(f32::total_cmp)
    }

    /// How far `pos` is from the camera `pose` as [`Self::camera`] draws it
    /// `size` of the way to its target, in points; `None` when it isn't
    /// drawn.
    pub fn camera_distance(&self, pose: &ViewPose, size: f32, pos: Pos2) -> Option<f32> {
        if !self.shows(pose) {
            return None;
        }
        let glyph = camera_glyph(pose, self.up, self.rect.aspect_ratio(), size);
        glyph
            .edges()
            .into_iter()
            .filter_map(|[a, b]| self.segment(a, b))
            .map(|[a, b]| segment_distance(pos, a, b))
            .min_by(f32::total_cmp)
    }

    /// Draws a handle at `p`: a dot, or a ring for one that aims (where a
    /// camera looks), larger while the pointer is on it.
    pub fn handle(&self, p: Vec3, color: Color32, ring: bool, hovered: bool) {
        let Some(at) = self.point(p) else {
            return;
        };
        let r = if hovered { 6.5 } else { 5.0 };
        let dark = Stroke::new(1.5, Color32::from_black_alpha(160));
        if ring {
            self.painter
                .circle_stroke(at, r, Stroke::new(3.5, dark.color));
            self.painter.circle_stroke(at, r, Stroke::new(2.0, color));
        } else {
            self.painter.circle(at, r, color, dark);
        }
    }

    /// Draws a line through `points`, cut at the near plane and broken at
    /// sharp turns.
    pub fn line(&self, points: &[Vec3], look: &Look<'_>) {
        let stroke = Stroke::new(if look.active { 2.0 } else { 1.25 }, shade(look));
        let segments = points.windows(2).map(|p| self.segment(p[0], p[1]));
        for run in runs(segments) {
            self.painter.add(egui::Shape::line(run, stroke));
        }
    }
}

/// How far `p` is from the segment from `a` to `b`.
fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let along = b - a;
    let t = ((p - a).dot(along) / along.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + along * t)
}

/// The part of the segment from `a` to `b` (in clip space) in front of the
/// plane `w = near`; `None` if none of it is.
fn clip_segment(a: Vec4, b: Vec4, near: f32) -> Option<[Vec4; 2]> {
    match (a.w >= near, b.w >= near) {
        (true, true) => Some([a, b]),
        (false, false) => None,
        (a_in, _) => {
            let cut = a.lerp(b, (near - a.w) / (b.w - a.w));
            Some(if a_in { [a, cut] } else { [cut, b] })
        }
    }
}

/// The polylines that draw `segments` (`None` where one isn't drawn): one
/// goes on while each segment starts where the last ended and doesn't turn
/// back sharply from it, and segments of no length are left out.
fn runs(segments: impl Iterator<Item = Option<[Pos2; 2]>>) -> Vec<Vec<Pos2>> {
    /// The turn (the cosine between the directions) past which a line
    /// breaks: over 120°.
    const SHARPEST: f32 = -0.5;
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut run: Vec<Pos2> = Vec::new();
    for segment in segments {
        let Some([a, b]) = segment else {
            runs.push(std::mem::take(&mut run));
            continue;
        };
        if a.distance(b) < 0.01 {
            continue;
        }
        let goes_on = match run.as_slice() {
            [.., before, last] => {
                *last == a && (*last - *before).normalized().dot((b - a).normalized()) > SHARPEST
            }
            [last] => *last == a,
            [] => false,
        };
        if !goes_on {
            runs.push(std::mem::take(&mut run));
            run.push(a);
        }
        run.push(b);
    }
    runs.push(run);
    runs.retain(|r| r.len() > 1);
    runs
}

/// How much of a filled triangle `corners` (on screen) shows: none once a
/// corner opens past 160° (a sliver, which egui's feathering would shoot
/// out from), all below 140°.
fn open_corners(corners: &[Pos2]) -> f32 {
    let n = corners.len();
    if (0..n).any(|k| corners[k].distance(corners[(k + 1) % n]) < 0.5) {
        return 0.0;
    }
    let widest = (0..n)
        .map(|k| {
            let (at, before, after) = (corners[k], corners[(k + n - 1) % n], corners[(k + 1) % n]);
            let (u, v) = ((before - at).normalized(), (after - at).normalized());
            u.dot(v).clamp(-1.0, 1.0).acos().to_degrees()
        })
        .fold(0.0f32, f32::max);
    ((160.0 - widest) / 20.0).clamp(0.0, 1.0)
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
    fn segments_are_cut_at_the_near_plane() {
        let (a, b) = (
            Vec4::new(0.0, 0.0, 0.0, 2.0),
            Vec4::new(4.0, 0.0, 0.0, -2.0),
        );
        let [from, to] = clip_segment(a, b, 1.0).unwrap();
        assert_eq!((from, to), (a, Vec4::new(1.0, 0.0, 0.0, 1.0)));
        assert_eq!(clip_segment(b, a, 1.0).unwrap()[1], a);
        assert!(clip_segment(b, b, 1.0).is_none());
    }

    #[test]
    fn distances_are_to_the_nearest_point_of_a_segment() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0));
        assert_eq!(segment_distance(Pos2::new(5.0, 3.0), a, b), 3.0);
        assert_eq!(segment_distance(Pos2::new(13.0, 4.0), a, b), 5.0);
        assert_eq!(segment_distance(Pos2::new(3.0, 4.0), a, a), 5.0);
    }

    #[test]
    fn lines_break_where_they_turn_back_or_are_cut() {
        let p = |x: f32, y: f32| Pos2::new(x, y);
        let segments = [
            Some([p(0.0, 0.0), p(10.0, 0.0)]),
            // A right angle goes on.
            Some([p(10.0, 0.0), p(10.0, 10.0)]),
            // Nearly back the way it came: a new line.
            Some([p(10.0, 10.0), p(10.5, 0.0)]),
            None,
            Some([p(20.0, 0.0), p(30.0, 0.0)]),
            // Not where the last ended (cut at the near plane).
            Some([p(31.0, 0.0), p(40.0, 0.0)]),
        ];
        let runs = runs(segments.into_iter());
        assert_eq!(runs.len(), 4, "{runs:?}");
        assert_eq!(runs[0], [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0)]);
        assert_eq!(runs[1], [p(10.0, 10.0), p(10.5, 0.0)]);
    }

    #[test]
    fn a_triangle_seen_edge_on_isnt_filled() {
        let p = |x: f32, y: f32| Pos2::new(x, y);
        assert_eq!(open_corners(&[p(0.0, 0.0), p(10.0, 0.0), p(5.0, 8.0)]), 1.0);
        assert_eq!(open_corners(&[p(0.0, 0.0), p(10.0, 0.0), p(5.0, 0.2)]), 0.0);
        assert_eq!(open_corners(&[p(0.0, 0.0), p(0.0, 0.0), p(5.0, 1.0)]), 0.0);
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
