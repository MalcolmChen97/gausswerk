//! Helpers for drawing tool overlays over the viewport.

use glam::{Vec3, Vec4Swizzles as _};
use gw_plugin_api::ViewInfo;
use gw_plugin_api::egui::{Pos2, Rect, pos2};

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
