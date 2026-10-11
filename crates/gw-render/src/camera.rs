use glam::camera::rh::{proj, view::look_at_mat4};
use glam::{Mat4, Quat, Vec3};

/// A camera that orbits around a target point.
///
/// Orbiting happens in a canonical Y-up frame; `up_is_neg_y` rotates the scene
/// into that frame first. Most 3DGS scenes come from COLMAP, whose world is Y-down.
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
    pub up_is_neg_y: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.3,
            distance: 5.0,
            fov_y: 50f32.to_radians(),
            up_is_neg_y: true,
        }
    }
}

impl OrbitCamera {
    const MAX_PITCH: f32 = 1.55;

    /// Rotation from world space into the canonical Y-up frame.
    fn world_to_canonical(&self) -> Quat {
        if self.up_is_neg_y {
            Quat::from_rotation_x(std::f32::consts::PI)
        } else {
            Quat::IDENTITY
        }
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

    /// Multiplies the distance by `factor` (< 1 zooms in).
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(1e-3, 1e6);
    }

    /// Aims at `points` so that the bulk of them fills the view, ignoring outliers.
    pub fn frame_points(&mut self, points: &[[f32; 3]]) {
        let Some((center, radius)) = robust_bounds(points) else {
            return;
        };
        self.target = center;
        self.distance = (radius / (self.fov_y * 0.5).tan()).max(1e-2);
    }
}

/// Center and radius of the 2nd–98th percentile box of `points` on each axis.
/// Splat scenes often have far-away floaters that would make a plain AABB useless.
fn robust_bounds(points: &[[f32; 3]]) -> Option<(Vec3, f32)> {
    if points.is_empty() {
        return None;
    }
    // A strided sample is plenty for percentiles and keeps this fast.
    let step = (points.len() / 100_000).max(1);
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for axis in 0..3 {
        let mut values: Vec<f32> = points
            .iter()
            .step_by(step)
            .map(|p| p[axis])
            .filter(|v| v.is_finite())
            .collect();
        if values.is_empty() {
            return None;
        }
        let n = values.len();
        let (lo_i, hi_i) = (n * 2 / 100, (n * 98 / 100).min(n - 1));
        lo[axis] = *values.select_nth_unstable_by(lo_i, f32::total_cmp).1;
        hi[axis] = *values.select_nth_unstable_by(hi_i, f32::total_cmp).1;
    }
    let (lo, hi) = (Vec3::from(lo), Vec3::from(hi));
    Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length().max(1e-3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_matrix_maps_target_in_front_of_eye() {
        for up_is_neg_y in [false, true] {
            let cam = OrbitCamera {
                target: Vec3::new(1.0, 2.0, 3.0),
                yaw: 0.7,
                pitch: -0.4,
                distance: 4.0,
                up_is_neg_y,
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
}
