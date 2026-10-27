//! How the viewport shows the scene, shared by the app (which renders with
//! it) and the menu items and panels that change it (through
//! [`crate::EditorContext::view_settings`] and
//! [`crate::EditorContext::move_camera`]).

use serde::{Deserialize, Serialize};

/// User-facing render options, set from the View menu. Saved between
/// sessions and in projects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// Highest spherical-harmonic degree to render (0 = no view-dependent color).
    pub max_sh_degree: u32,
    /// The Mip-Splatting 2D filter, for scenes trained with it.
    pub mip_filter: bool,
    /// Rings at the splats' edges. A diagnostic view, so not saved: the app
    /// always starts without it.
    #[serde(skip)]
    pub rings: bool,
    /// Gray out and tint locked splats so they stand out.
    pub tint_locked: bool,
    /// Draw a grid on the ground plane.
    pub grid: bool,
    /// Draw the world axes at the origin.
    pub origin_axes: bool,
    /// Show the view cube in the viewport's corner.
    pub view_cube: bool,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            max_sh_degree: 3,
            mip_filter: false,
            rings: false,
            tint_locked: true,
            grid: true,
            origin_axes: true,
            view_cube: true,
        }
    }
}

/// A camera move asked for with [`crate::EditorContext::move_camera`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraMove {
    /// Fit the whole scene in view.
    FrameScene,
    /// Look at the camera's target from one side, keeping the distance.
    Look(StandardView),
    /// Switch between a perspective and an orthographic view.
    ToggleProjection,
}

/// The sides a scene can be looked at from, relative to its up axis.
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
}
