//! A training view's camera as a pinhole in OpenCV's conventions (x right,
//! y down, z forward, pixel centers at half-integers), which the
//! projection's maths are written in.

use glam::{Mat3, Vec2, Vec3};
use gw_core::views::ViewCamera;

#[derive(Clone, Copy, Debug)]
pub(super) struct Camera {
    /// World to camera.
    pub rotation: Mat3,
    pub translation: Vec3,
    /// Focal lengths and principal point, in pixels.
    pub focal: Vec2,
    pub center: Vec2,
    pub width: u32,
    pub height: u32,
    /// The camera's position in world space.
    pub eye: Vec3,
}

impl Camera {
    /// `view`'s camera, or `None` for an orthographic one.
    pub(super) fn new(view: &ViewCamera) -> Option<Self> {
        let proj = view.proj;
        if proj.w_axis.w != 0.0 {
            return None;
        }
        // The renderer's camera space looks along -z with y up: flipping y
        // and z turns it into OpenCV's.
        let flip = Mat3::from_diagonal(Vec3::new(1.0, -1.0, -1.0));
        let rotation = flip * Mat3::from_mat4(view.view);
        let translation = flip * view.view.w_axis.truncate();
        let size = Vec2::new(view.width as f32, view.height as f32);
        // ndc.x = P00·X/Z - P02 and ndc.y = -P11·Y/Z - P12 in OpenCV's
        // camera space; pixels run from the top-left, half the size per
        // NDC unit.
        let focal = Vec2::new(proj.x_axis.x, proj.y_axis.y) * size * 0.5;
        let center = Vec2::new(1.0 - proj.z_axis.x, 1.0 + proj.z_axis.y) * size * 0.5;
        Some(Self {
            rotation,
            translation,
            focal,
            center,
            width: view.width,
            height: view.height,
            eye: view.view.inverse().w_axis.truncate(),
        })
    }

    /// Where world point `p` lands, in pixels, and its depth.
    #[cfg(test)]
    pub(super) fn project(&self, p: Vec3) -> (Vec2, f32) {
        let c = self.rotation * p + self.translation;
        (self.focal * Vec2::new(c.x, c.y) / c.z + self.center, c.z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_projects_as_the_view_matrices_do() {
        let view = ViewCamera::look_to(
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(-0.2, -0.3, -1.0),
            Vec3::Y,
            0.8,
            320,
            200,
        );
        let camera = Camera::new(&view).unwrap();
        let p = Vec3::new(0.7, 1.4, -1.0);
        let clip = view.proj * view.view * p.extend(1.0);
        let ndc = clip.truncate() / clip.w;
        let expected = Vec2::new((ndc.x + 1.0) * 160.0, (1.0 - ndc.y) * 100.0);
        let (pixel, depth) = camera.project(p);
        assert!((pixel - expected).length() < 1e-3, "{pixel} vs {expected}");
        let view_z = (view.view * p.extend(1.0)).z;
        assert!((depth + view_z).abs() < 1e-5);
        let eye = camera.eye;
        assert!((eye - Vec3::new(1.0, 2.0, 3.0)).length() < 1e-4, "{eye}");
    }
}
