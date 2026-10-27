//! Helpers for drawing overlays over the viewport (with
//! [`ToolContext::painter`](crate::ToolContext::painter) or
//! [`OverlayContext::painter`](crate::OverlayContext::painter)), and
//! [`ScenePainter`], which draws in the 3D scene instead.

use std::cell::RefCell;
use std::sync::Arc;

use glam::{Mat4, Vec3, Vec4Swizzles as _};
pub use gw_core::scene_geometry::GeometryMesh;
use gw_core::scene_geometry::{GeometryDraw, GeometryLine, GeometryMarker, SceneGeometry};

use crate::ViewInfo;
use crate::egui::{self, Color32, Pos2, Rect, Stroke, pos2};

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

/// Draws lines, markers and meshes in the 3D scene, for this frame only
/// (as [`ToolContext::scene`](crate::ToolContext::scene) and
/// [`OverlayContext::scene`](crate::OverlayContext::scene)). Unlike the
/// 2D painter's shapes they are depth tested: meshes and splats in front
/// hide them, and they hide the splats behind them. Clicks on them aren't
/// picks (a [`SurfacePicker`](crate::SurfacePicker) sees through them), and
/// they're never part of the document or a saved image.
///
/// Sizes are in points, as for the 2D painter. Colors with alpha below 255
/// are see-through, and don't hide what's behind them.
pub struct ScenePainter {
    // `RefCell` lends out the geometry mutably through a shared reference
    // (checked at run time), so overlays, which only get `&OverlayContext`,
    // can draw, as with `egui::Painter`.
    geometry: RefCell<SceneGeometry>,
    pixels_per_point: f32,
}

impl ScenePainter {
    pub fn new(pixels_per_point: f32) -> Self {
        Self {
            geometry: RefCell::default(),
            pixels_per_point,
        }
    }

    /// A straight line from `a` to `b`, `stroke.width` points wide.
    pub fn line(&self, a: Vec3, b: Vec3, stroke: impl Into<Stroke>) {
        let stroke = stroke.into();
        self.geometry.borrow_mut().lines.push(GeometryLine {
            a,
            b,
            width_px: stroke.width * self.pixels_per_point,
            color: stroke.color.to_srgba_unmultiplied(),
        });
    }

    /// Lines through `points`, and back to the first if `closed`.
    pub fn line_strip(&self, points: &[Vec3], closed: bool, stroke: impl Into<Stroke>) {
        let stroke = stroke.into();
        for pair in points.windows(2) {
            self.line(pair[0], pair[1], stroke);
        }
        if closed && points.len() > 2 {
            self.line(points[points.len() - 1], points[0], stroke);
        }
    }

    /// A round dot facing the camera, with a radius of `radius` points.
    pub fn marker(&self, center: Vec3, radius: f32, color: Color32) {
        self.geometry.borrow_mut().markers.push(GeometryMarker {
            center,
            radius_px: radius * self.pixels_per_point,
            color: color.to_srgba_unmultiplied(),
        });
    }

    /// `mesh` moved by `model`, shaded by how much each face looks at the
    /// camera. Keep the `Arc` between frames: the mesh is uploaded to the
    /// GPU once, and again only when a new one is drawn.
    pub fn mesh(&self, mesh: &Arc<GeometryMesh>, model: Mat4, color: Color32) {
        self.geometry.borrow_mut().meshes.push(GeometryDraw {
            mesh: Arc::clone(mesh),
            model,
            color: color.to_srgba_unmultiplied(),
        });
    }

    /// Everything drawn so far (for the app, which draws it).
    pub fn take(&self) -> SceneGeometry {
        self.geometry.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scene_painter_scales_points_to_pixels() {
        let painter = ScenePainter::new(2.0);
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y];
        painter.line_strip(&points, true, (1.5, Color32::RED));
        painter.marker(
            Vec3::Z,
            3.0,
            Color32::from_rgba_unmultiplied(0, 0, 255, 100),
        );
        let geometry = painter.take();
        assert_eq!(geometry.lines.len(), 3);
        assert_eq!(geometry.lines[2].b, Vec3::ZERO);
        assert_eq!(geometry.lines[0].width_px, 3.0);
        assert_eq!(geometry.markers[0].radius_px, 6.0);
        assert_eq!(geometry.markers[0].color, [0, 0, 255, 100]);
        assert!(painter.take().is_empty());
    }
}
