//! Rotations as the Euler angles fields show them.

/// The Euler angles (XYZ, in degrees) a rotation's fields show it as.
pub fn euler_degrees(rotation: glam::Quat) -> glam::Vec3 {
    let (x, y, z) = rotation.to_euler(glam::EulerRot::XYZ);
    // `+ 0.0` turns -0.0 into 0.0, which would show as "-0.0°".
    glam::Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI) + glam::Vec3::ZERO
}

/// The rotation that fields of Euler angles (XYZ, in degrees) stand for:
/// [`euler_degrees`] the other way.
pub fn from_euler_degrees(degrees: glam::Vec3) -> glam::Quat {
    let r = degrees * (std::f32::consts::PI / 180.0);
    glam::Quat::from_euler(glam::EulerRot::XYZ, r.x, r.y, r.z)
}
