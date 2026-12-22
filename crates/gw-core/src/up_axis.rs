//! Which world axis points up in a scene.

use glam::{Quat, Vec3};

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

    /// The axis along `direction`, if it's one of them (to rounding).
    pub fn from_direction(direction: Vec3) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|axis| axis.direction().abs_diff_eq(direction, 1e-3))
    }

    /// The world direction that points up, unit length.
    pub fn direction(self) -> Vec3 {
        match self {
            Self::PosY => Vec3::Y,
            Self::NegY => Vec3::NEG_Y,
            Self::PosZ => Vec3::Z,
            Self::NegZ => Vec3::NEG_Z,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_name_their_axis_and_turn_to_y() {
        for axis in UpAxis::ALL {
            let up = axis.direction();
            assert_eq!(UpAxis::from_direction(up), Some(axis));
            assert!((axis.to_y_up() * up).abs_diff_eq(Vec3::Y, 1e-6), "{axis:?}");
        }
        assert_eq!(UpAxis::from_direction(Vec3::X), None);
        assert_eq!(UpAxis::from_direction(Vec3::new(0.0, 0.7, 0.7)), None);
    }
}
