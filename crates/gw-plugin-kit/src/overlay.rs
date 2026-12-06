//! Helpers for drawing over the viewport with the 2D painter
//! ([`ToolContext::painter`](gw_plugin_api::ToolContext::painter) or
//! [`OverlayContext::painter`](gw_plugin_api::OverlayContext::painter)).
//! To draw in the 3D scene, depth tested, use
//! [`ScenePainter`](gw_plugin_api::ScenePainter).

use glam::{Vec3, Vec4Swizzles as _};
use gw_plugin_api::ViewInfo;
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, pos2};

const LABEL_BG: Color32 = Color32::from_black_alpha(170);

/// Where the world point `p` shows in the viewport `rect`; `None` behind
/// the camera.
pub fn to_screen(view: &ViewInfo, rect: Rect, p: Vec3) -> Option<Pos2> {
    let clip = view.proj * view.view * p.extend(1.0);
    (clip.w > 1e-6).then(|| {
        let ndc = clip.xyz() / clip.w;
        pos2(
            rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
            rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
        )
    })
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
