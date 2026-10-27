//! Helpers for drawing overlays over the viewport (with
//! [`ToolContext::painter`](crate::ToolContext::painter) or
//! [`OverlayContext::painter`](crate::OverlayContext::painter)).

use glam::{Vec3, Vec4Swizzles as _};

use crate::ViewInfo;
use crate::egui::{self, Color32, Pos2, Rect, pos2};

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
