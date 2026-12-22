//! Helpers for drawing over the viewport with the 2D painter
//! ([`ToolContext::painter`](gw_plugin_api::ToolContext::painter) or
//! [`OverlayContext::painter`](gw_plugin_api::OverlayContext::painter)).
//! To draw in the 3D scene, depth tested, use
//! [`ScenePainter`](gw_plugin_api::ScenePainter).

use glam::{Vec3, Vec4, Vec4Swizzles as _};
use gw_plugin_api::ViewInfo;
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, pos2};

const LABEL_BG: Color32 = Color32::from_black_alpha(170);

/// How near (in points) the pointer must come to a handle (a dot over the
/// viewport, a range's end) to grab it.
pub const HANDLE_REACH: f32 = 9.0;

/// Where the world point `p` shows in the viewport `rect`; `None` behind
/// the camera.
pub fn to_screen(view: &ViewInfo, rect: Rect, p: Vec3) -> Option<Pos2> {
    let clip = view.proj * view.view * p.extend(1.0);
    (clip.w > 1e-6).then(|| on_screen(rect, clip))
}

/// The segment from the world point `a` to `b` as it shows in the viewport
/// `rect`, cut where it comes nearer to the camera than `near`: a point
/// just in front of the eye projects ever further out. `None` if all of
/// it is nearer, or behind. A thousandth of the distance to what the camera
/// looks at (`ctx.camera().pose().distance()`) is the viewport's own near
/// plane.
pub fn segment_to_screen(
    view: &ViewInfo,
    rect: Rect,
    near: f32,
    a: Vec3,
    b: Vec3,
) -> Option<[Pos2; 2]> {
    let clip = |p: Vec3| view.proj * view.view * p.extend(1.0);
    let ends = clip_segment(clip(a), clip(b), near)?;
    Some(ends.map(|end| on_screen(rect, end)))
}

/// Where a point in clip space, in front of the camera, shows in `rect`.
fn on_screen(rect: Rect, clip: Vec4) -> Pos2 {
    let ndc = clip.xyz() / clip.w;
    pos2(
        rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
        rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
    )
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

/// The line through the scene under `pos` in the viewport `rect`: a
/// point on it and its unit direction, away from the camera. Works for
/// orthographic views too, where the point may be anywhere along the
/// view; `None` for a projection that can't be inverted.
pub fn pointer_ray(view: &ViewInfo, rect: Rect, pos: Pos2) -> Option<(Vec3, Vec3)> {
    let ndc = glam::vec2(
        (pos.x - rect.left()) / rect.width() * 2.0 - 1.0,
        1.0 - (pos.y - rect.top()) / rect.height() * 2.0,
    );
    let inverse = (view.proj * view.view).inverse();
    // Two points on it, whatever depth range the projection maps to.
    let a = inverse.project_point3(ndc.extend(0.25));
    let b = inverse.project_point3(ndc.extend(0.75));
    let forward = -view.view.inverse().z_axis.truncate();
    let mut along = (b - a).normalize_or_zero();
    if along.dot(forward) < 0.0 {
        along = -along;
    }
    (a.is_finite() && along != Vec3::ZERO).then_some((a, along))
}

/// Where the pointer at `pos` is on the plane facing the camera through
/// `through`: where a point dragged across the screen at its depth goes.
/// `None` if the pointer's ray runs along that plane.
pub fn across_screen(view: &ViewInfo, rect: Rect, pos: Pos2, through: Vec3) -> Option<Vec3> {
    let (a, along) = pointer_ray(view, rect, pos)?;
    let forward = -view.view.inverse().z_axis.truncate();
    let across = along.dot(forward);
    if across.abs() < 1e-9 {
        return None;
    }
    let at = a + along * ((through - a).dot(forward) / across);
    at.is_finite().then_some(at)
}

/// `text` on a dark backing, centered at `pos`.
pub fn label(painter: &egui::Painter, pos: Pos2, text: &str) {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
    let rect = egui::Align2::CENTER_CENTER.anchor_size(pos, galley.size());
    painter.rect_filled(rect.expand(3.0), 3.0, LABEL_BG);
    painter.galley(rect.min, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_pointer_crosses_the_plane_through_the_point() {
        let view = ViewInfo {
            view: glam::camera::rh::view::look_to_mat4(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z, Vec3::Y),
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let through = Vec3::new(0.5, 0.0, 1.0);
        let at = across_screen(&view, rect, Pos2::new(50.0, 50.0), through).unwrap();
        // The view's center, at the point's depth.
        assert!(at.abs_diff_eq(Vec3::new(0.0, 0.0, 1.0), 1e-4), "{at}");
        let on = to_screen(&view, rect, through).unwrap();
        let back = across_screen(&view, rect, on, Vec3::ZERO).unwrap();
        assert!((back.z).abs() < 1e-4 && back.x > 0.0, "{back}");
    }
}
