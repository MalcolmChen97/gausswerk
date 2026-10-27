//! Which world axis points up in a scene.

use glam::Quat;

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
