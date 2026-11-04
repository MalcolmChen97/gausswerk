//! [`ScenePainter`], which draws in the 3D scene. Helpers for the 2D
//! overlay painter (a point's place on screen, labels) are in
//! `gw_plugin_kit::overlay`.

use std::cell::RefCell;
use std::sync::Arc;

use glam::{Mat4, Vec3};
pub use gw_core::scene_geometry::GeometryMesh;
use gw_core::scene_geometry::{GeometryDraw, GeometryLine, GeometryMarker, SceneGeometry};

use crate::egui::{Color32, Stroke};

/// Draws lines, markers and meshes in the 3D scene, for this frame only
/// (as [`ToolContext::scene`](crate::ToolContext::scene) and
/// [`OverlayContext::scene`](crate::OverlayContext::scene)). Unlike the
/// 2D painter's shapes they are depth tested: meshes and splats in front
/// hide them, and they hide the splats behind them. Clicks on them aren't
/// picks (a `gw_plugin_kit::SurfacePicker` sees through them), and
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
