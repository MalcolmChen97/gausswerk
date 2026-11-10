use glam::camera::rh::proj;
use glam::{Mat4, Quat, Vec3};
pub use gw_core::UpAxis;
use gw_core::bounds::robust_bounds;

/// A camera that orbits around a target point.
///
/// Orbiting happens in a canonical Y-up frame; [`OrbitCamera::up`] says which
/// world axis points up and rotates the scene into that frame.
#[derive(Debug, Clone)]
pub struct OrbitCamera {
    /// Point orbited around, in world space.
    pub target: Vec3,
    /// Rotation around the up axis, in radians.
    pub yaw: f32,
    /// Elevation above the horizon, in radians.
    pub pitch: f32,
    pub distance: f32,
    /// Vertical field of view, in radians. Orthographic views show what a
    /// perspective view shows at the target's depth, so it sets their scale too.
    pub fov_y: f32,
    pub projection: Projection,
    /// Which world axis points up on screen.
    pub up: UpAxis,
    /// Fly-mode speed in orbit distances per second.
    pub fly_speed: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Projection {
    #[default]
    Perspective,
    /// Parallel projection: sizes don't change with depth. The view reaches
    /// [`OrbitCamera::distance`] `× tan(fov_y / 2)` above and below the
    /// target, so switching keeps the target the same size on screen.
    Orthographic,
}

/// A view along one of the scene's axes, relative to [`OrbitCamera::up`].
/// Front looks along −Z of the Y-up frame (along +Y in a +Z-up scene, as in
/// Blender).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandardView {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
}

impl StandardView {
    pub const ALL: [StandardView; 6] = [
        Self::Front,
        Self::Back,
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Front => "Front",
            Self::Back => "Back",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }

    /// The side this view looks from: the direction from the target to the
    /// eye, in the canonical Y-up frame (Front is +Z, Right +X, Top +Y).
    pub fn direction(self) -> Vec3 {
        let (yaw, pitch) = self.angles();
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        Vec3::new(sy * cp, sp, cy * cp)
    }

    /// Yaw and pitch of a camera looking from this side.
    fn angles(self) -> (f32, f32) {
        use std::f32::consts::{FRAC_PI_2, PI};
        match self {
            Self::Front => (0.0, 0.0),
            Self::Back => (PI, 0.0),
            Self::Left => (-FRAC_PI_2, 0.0),
            Self::Right => (FRAC_PI_2, 0.0),
            Self::Top => (0.0, FRAC_PI_2),
            Self::Bottom => (0.0, -FRAC_PI_2),
        }
    }
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.3,
            distance: 5.0,
            fov_y: Self::DEFAULT_FOV_DEGREES.to_radians(),
            projection: Projection::Perspective,
            up: UpAxis::NegY,
            fly_speed: 1.0,
        }
    }
}

impl OrbitCamera {
    /// Straight up or down. The view matrix is built from the angles, so it
    /// stays well defined there (unlike a look-at with a fixed up vector).
    const MAX_PITCH: f32 = std::f32::consts::FRAC_PI_2;
    pub const DEFAULT_FOV_DEGREES: f32 = 50.0;

    /// Rotation from world space into the canonical Y-up frame.
    fn world_to_canonical(&self) -> Quat {
        self.up.to_y_up()
    }

    /// Camera position relative to the target, in the canonical frame.
    fn offset_canonical(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(sy * cp, sp, cy * cp) * self.distance
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.world_to_canonical().inverse() * self.offset_canonical()
    }

    /// The camera's orientation in the canonical frame: pitch about X, then
    /// yaw about Y. It turns the camera's -Z (its view direction) to point
    /// from the eye at the target.
    fn rotation_canonical(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(-self.pitch)
    }

    /// World-to-camera transform (right-handed; the camera looks down -Z).
    pub fn view_matrix(&self) -> Mat4 {
        let to_canonical = Mat4::from_quat(self.world_to_canonical());
        let eye = self.world_to_canonical() * self.target + self.offset_canonical();
        let camera_to_canonical = Mat4::from_rotation_translation(self.rotation_canonical(), eye);
        camera_to_canonical.inverse() * to_canonical
    }

    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        let far = self.distance * 1000.0 + 1000.0;
        match self.projection {
            Projection::Perspective => {
                let near = (self.distance * 0.001).max(1e-4);
                proj::directx::perspective(self.fov_y, aspect, near, far)
            }
            Projection::Orthographic => {
                let half_height = self.half_height_at_target();
                let half_width = half_height * aspect;
                // The shaders don't cull by depth in orthographic views (they
                // draw what's behind the eye too), so the range is symmetric.
                proj::directx::orthographic(
                    -half_width,
                    half_width,
                    -half_height,
                    half_height,
                    -far,
                    far,
                )
            }
        }
    }

    /// Half the height of the view at the target's depth, in world units.
    fn half_height_at_target(&self) -> f32 {
        self.distance * (self.fov_y * 0.5).tan()
    }

    pub fn toggle_projection(&mut self) {
        self.projection = match self.projection {
            Projection::Perspective => Projection::Orthographic,
            Projection::Orthographic => Projection::Perspective,
        };
    }

    /// Looks at the target from one side, keeping the target and distance.
    pub fn set_standard_view(&mut self, view: StandardView) {
        (self.yaw, self.pitch) = view.angles();
    }

    /// Rotates by a drag of `dx`, `dy` radians.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx;
        self.pitch = (self.pitch + dy).clamp(-Self::MAX_PITCH, Self::MAX_PITCH);
    }

    /// Moves the target in the view plane. `dx`, `dy` are fractions of the
    /// viewport height, so the scene follows the mouse.
    pub fn pan(&mut self, dx: f32, dy: f32) {
        let view = self.view_matrix();
        // Rows of the view matrix's rotation are the camera axes in world space.
        let right = view.row(0).truncate();
        let up = view.row(1).truncate();
        let scale = 2.0 * self.half_height_at_target();
        self.target += (-right * dx + up * dy) * scale;
    }

    /// Turns the view by `dx`, `dy` radians while keeping the eye in place
    /// (first-person look). The target moves, so orbiting afterwards circles
    /// the point now in front of the camera.
    pub fn look(&mut self, dx: f32, dy: f32) {
        let eye = self.eye();
        self.orbit(dx, dy);
        let offset = self.eye() - self.target;
        self.target = eye - offset;
    }

    /// Turns to look at `point` from where the camera is, and makes it the
    /// point orbited around (and zoomed towards).
    pub fn look_at_from_eye(&mut self, point: Vec3) {
        let eye = self.eye();
        // From the new target to the eye, in the canonical Y-up frame.
        let offset = self.world_to_canonical() * (eye - point);
        let distance = offset.length();
        // (Written so that NaN fails too: a NaN angle would blank the view
        // for good, as framing sets only the target and distance.)
        if !(distance >= 1e-6 && distance.is_finite()) {
            return;
        }
        self.yaw = offset.x.atan2(offset.z);
        self.pitch = (offset.y / distance)
            .asin()
            .clamp(-Self::MAX_PITCH, Self::MAX_PITCH);
        self.distance = distance;
        self.target = point;
    }

    /// Moves eye and target together by `dir` (x = right, y = up, z = forward,
    /// in camera space) for `dt` seconds at [`OrbitCamera::fly_speed`].
    pub fn fly(&mut self, dir: Vec3, dt: f32) {
        let view = self.view_matrix();
        let right = view.row(0).truncate();
        let up = view.row(1).truncate();
        let forward = -view.row(2).truncate();
        let step = self.distance * self.fly_speed * dt;
        self.target += (right * dir.x + up * dir.y + forward * dir.z) * step;
    }

    /// Multiplies the distance by `factor` (< 1 zooms in).
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(1e-3, 1e6);
    }

    /// Zooms by `factor` about `point` rather than the target: the eye and
    /// the target both move towards it (Blender's "Zoom to Mouse Position").
    /// With `point` from [`Self::point_at_target_depth`], what's under the
    /// cursor stays under it.
    pub fn zoom_about(&mut self, factor: f32, point: Vec3) {
        let before = self.distance;
        self.zoom(factor);
        // The factor the distance's limits allowed.
        let k = self.distance / before;
        self.target = point + (self.target - point) * k;
    }

    /// The point seen at `ndc` (normalized device coordinates, y up) on the
    /// plane through the target that faces the camera, in a view of `aspect`.
    pub fn point_at_target_depth(&self, ndc: glam::Vec2, aspect: f32) -> Vec3 {
        // At the target's depth both projections show the same rectangle
        // (orthographic views are scaled to match), so no unprojection is
        // needed: that of the far plane loses too much in f32.
        let half_height = self.half_height_at_target();
        let in_camera = Vec3::new(
            ndc.x * half_height * aspect,
            ndc.y * half_height,
            -self.distance,
        );
        self.view_matrix().inverse().transform_point3(in_camera)
    }

    /// Aims at `points` (in local space, placed in the world by `model`) so that
    /// the bulk of them fills the view, ignoring outliers.
    pub fn frame_points(&mut self, points: &[[f32; 3]], model: Mat4) {
        let Some((center, radius)) = robust_bounds(points) else {
            return;
        };
        let (scale, _, _) = model.to_scale_rotation_translation();
        let radius = radius * scale.abs().max_element();
        self.frame_sphere(model.transform_point3(center), radius);
    }

    /// Orbits around `center`, far enough away that a sphere of `radius`
    /// fills the view.
    pub fn frame_sphere(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = (radius / (self.fov_y * 0.5).tan()).max(1e-2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where `point` is seen, in normalized device coordinates.
    fn ndc_of(camera: &OrbitCamera, point: Vec3, aspect: f32) -> glam::Vec2 {
        let clip = camera.projection_matrix(aspect) * camera.view_matrix() * point.extend(1.0);
        clip.truncate().truncate() / clip.w
    }

    #[test]
    fn zooming_about_a_point_keeps_it_under_the_cursor() {
        let aspect = 1.6;
        for projection in [Projection::Perspective, Projection::Orthographic] {
            let mut camera = OrbitCamera {
                target: Vec3::new(1.0, -2.0, 0.5),
                yaw: 0.7,
                pitch: 0.3,
                distance: 5.0,
                projection,
                ..Default::default()
            };
            let ndc = glam::Vec2::new(0.6, -0.4);
            let point = camera.point_at_target_depth(ndc, aspect);
            assert!((ndc_of(&camera, point, aspect) - ndc).length() < 1e-4);
            // A point nearer than the target, on the same line of sight.
            let eye = camera.eye();
            let nearer = eye + (point - eye) * 0.9;
            for factor in [0.5, 0.8, 1.7] {
                camera.zoom_about(factor, point);
                assert!(
                    (ndc_of(&camera, point, aspect) - ndc).length() < 1e-4,
                    "{projection:?} × {factor}"
                );
                if projection == Projection::Perspective {
                    // The eye moves along the line through the cursor.
                    assert!((ndc_of(&camera, nearer, aspect) - ndc).length() < 1e-3);
                }
            }
            assert!((camera.distance - 5.0 * 0.5 * 0.8 * 1.7).abs() < 1e-4);
        }
    }

    #[test]
    fn zooming_about_the_target_is_a_plain_zoom() {
        let mut camera = OrbitCamera::default();
        let target = camera.target;
        let middle = camera.point_at_target_depth(glam::Vec2::ZERO, 1.0);
        assert!((middle - target).length() < 1e-4);
        camera.zoom_about(0.5, middle);
        assert!((camera.target - target).length() < 1e-4);
    }

    #[test]
    fn standard_view_direction_points_at_the_eye() {
        for up in UpAxis::ALL {
            for view in StandardView::ALL {
                let mut cam = OrbitCamera {
                    up,
                    ..Default::default()
                };
                cam.set_standard_view(view);
                let to_eye = up.to_y_up() * (cam.eye() - cam.target).normalize();
                assert!(to_eye.abs_diff_eq(view.direction(), 1e-5), "{view:?}");
            }
        }
        assert_eq!(StandardView::Front.direction().round(), Vec3::Z);
        assert_eq!(StandardView::Right.direction().round(), Vec3::X);
    }

    #[test]
    fn view_matrix_maps_target_in_front_of_eye() {
        for up in UpAxis::ALL {
            let cam = OrbitCamera {
                target: Vec3::new(1.0, 2.0, 3.0),
                yaw: 0.7,
                pitch: -0.4,
                distance: 4.0,
                up,
                ..Default::default()
            };
            let view = cam.view_matrix();
            let t = view.transform_point3(cam.target);
            assert!(
                t.truncate().length() < 1e-4 && (t.z + 4.0).abs() < 1e-4,
                "{t}"
            );
            assert!(view.transform_point3(cam.eye()).length() < 1e-4);
        }
    }

    #[test]
    fn standard_views_look_along_the_axes() {
        // In a +Z-up scene: Front looks along +Y, Right along -X, Top down -Z
        // with +Y up on screen, as in Blender.
        let mut cam = OrbitCamera {
            up: UpAxis::PosZ,
            ..Default::default()
        };
        let forward = |cam: &OrbitCamera| -cam.view_matrix().row(2).truncate();
        let screen_up = |cam: &OrbitCamera| cam.view_matrix().row(1).truncate();
        let close = |a: Vec3, b: Vec3| (a - b).length() < 1e-5;
        cam.set_standard_view(StandardView::Front);
        assert!(close(forward(&cam), Vec3::Y), "{}", forward(&cam));
        assert!(close(screen_up(&cam), Vec3::Z));
        cam.set_standard_view(StandardView::Right);
        assert!(close(forward(&cam), -Vec3::X), "{}", forward(&cam));
        cam.set_standard_view(StandardView::Top);
        assert!(close(forward(&cam), -Vec3::Z), "{}", forward(&cam));
        assert!(close(screen_up(&cam), Vec3::Y), "{}", screen_up(&cam));
        // Straight down, the target is still straight ahead.
        let t = cam.view_matrix().transform_point3(cam.target);
        assert!(t.truncate().length() < 1e-4 && t.z < 0.0, "{t}");
    }

    #[test]
    fn orthographic_keeps_the_target_plane_scale() {
        let mut cam = OrbitCamera::default();
        // A point on the target's plane, offset along the screen's up.
        let up = cam.view_matrix().row(1).truncate();
        let p = cam.target + up * 0.8;
        let ndc_y = |cam: &OrbitCamera| {
            (cam.projection_matrix(1.5) * cam.view_matrix())
                .project_point3(p)
                .y
        };
        let perspective = ndc_y(&cam);
        cam.toggle_projection();
        assert_eq!(cam.projection, Projection::Orthographic);
        assert!((ndc_y(&cam) - perspective).abs() < 1e-4);
        // Points behind the eye still land at finite NDC depth.
        let behind = cam.eye() + (cam.eye() - cam.target) * 3.0;
        let ndc = (cam.projection_matrix(1.5) * cam.view_matrix()).project_point3(behind);
        assert!(ndc.is_finite() && (0.0..=1.0).contains(&ndc.z), "{ndc}");
    }

    #[test]
    fn look_at_from_eye_keeps_the_eye() {
        for up in UpAxis::ALL {
            let mut cam = OrbitCamera {
                up,
                ..Default::default()
            };
            let eye = cam.eye();
            let point = Vec3::new(1.5, -0.7, 2.0);
            cam.look_at_from_eye(point);
            assert!((cam.eye() - eye).length() < 1e-4, "{up:?}");
            assert_eq!(cam.target, point);
            // The point is straight ahead.
            let p = cam.view_matrix().transform_point3(point);
            assert!(p.truncate().length() < 1e-4 && p.z < 0.0, "{up:?}: {p}");
        }
    }

    #[test]
    fn look_at_from_eye_ignores_points_it_cannot_reach() {
        for point in [Vec3::NAN, Vec3::INFINITY, Vec3::splat(1e30)] {
            let mut cam = OrbitCamera::default();
            cam.look_at_from_eye(point);
            assert!(cam.yaw.is_finite() && cam.pitch.is_finite(), "{point}");
            assert!(cam.view_matrix().is_finite(), "{point}");
        }
    }

    #[test]
    fn look_keeps_the_eye_and_fly_moves_forward() {
        let mut cam = OrbitCamera::default();
        let eye = cam.eye();
        cam.look(0.3, -0.2);
        assert!((cam.eye() - eye).length() < 1e-4);
        let before = cam.eye();
        let forward = (cam.target - before).normalize();
        cam.fly(Vec3::Z, 0.5);
        let moved = cam.eye() - before;
        assert!(
            (moved - forward * cam.distance * 0.5).length() < 1e-3,
            "{moved}"
        );
    }
}
