use glam::camera::rh::{proj, view::look_at_mat4};
use glam::{Mat4, Quat, Vec3};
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
    /// Vertical field of view, in radians.
    pub fov_y: f32,
    /// Which world axis points up on screen.
    pub up: UpAxis,
    /// Fly-mode speed in orbit distances per second.
    pub fly_speed: f32,
}

/// The world axis that points up. 3DGS scenes from COLMAP are usually −Y up;
/// many other tools (and photogrammetry exports) use +Z.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpAxis {
    PosY,
    #[default]
    NegY,
    PosZ,
    NegZ,
}

impl UpAxis {
    pub const ALL: [UpAxis; 4] = [Self::PosY, Self::NegY, Self::PosZ, Self::NegZ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PosY => "+Y",
            Self::NegY => "−Y (COLMAP)",
            Self::PosZ => "+Z",
            Self::NegZ => "−Z",
        }
    }

    /// Rotation taking this axis to +Y.
    pub fn to_y_up(self) -> Quat {
        use std::f32::consts::{FRAC_PI_2, PI};
        match self {
            Self::PosY => Quat::IDENTITY,
            Self::NegY => Quat::from_rotation_x(PI),
            // Rotating -90° about X takes +Z to +Y.
            Self::PosZ => Quat::from_rotation_x(-FRAC_PI_2),
            Self::NegZ => Quat::from_rotation_x(FRAC_PI_2),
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
            fov_y: 50f32.to_radians(),
            up: UpAxis::NegY,
            fly_speed: 1.0,
        }
    }
}

impl OrbitCamera {
    const MAX_PITCH: f32 = 1.55;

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

    /// World-to-camera transform (right-handed; the camera looks down -Z).
    pub fn view_matrix(&self) -> Mat4 {
        let to_canonical = Mat4::from_quat(self.world_to_canonical());
        let target = self.world_to_canonical() * self.target;
        look_at_mat4(target + self.offset_canonical(), target, Vec3::Y) * to_canonical
    }

    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        let near = (self.distance * 0.001).max(1e-4);
        let far = self.distance * 1000.0 + 1000.0;
        proj::directx::perspective(self.fov_y, aspect, near, far)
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
        let scale = 2.0 * self.distance * (self.fov_y * 0.5).tan();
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
        if distance < 1e-6 {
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

    /// Aims at `points` (in local space, placed in the world by `model`) so that
    /// the bulk of them fills the view, ignoring outliers.
    pub fn frame_points(&mut self, points: &[[f32; 3]], model: Mat4) {
        let Some((center, radius)) = robust_bounds(points) else {
            return;
        };
        let (scale, _, _) = model.to_scale_rotation_translation();
        self.target = model.transform_point3(center);
        let radius = radius * scale.abs().max_element();
        self.distance = (radius / (self.fov_y * 0.5).tan()).max(1e-2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
