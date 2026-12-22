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
    /// Draw locked splats gray and darker, so they stand out.
    pub tint_locked: bool,
    /// Draw a grid on the ground plane.
    pub grid: bool,
    /// Draw the world axes at the origin.
    pub origin_axes: bool,
    /// Show the view cube in the viewport's corner.
    pub view_cube: bool,
}

impl ViewSettings {
    /// What [`Self::mip_filter`] is for, for its toggles' tooltips.
    pub const MIP_FILTER_HELP: &str = "For scenes trained with Mip-Splatting or gsplat's \
                                       antialiased mode. Standard 3DGS scenes look thin and \
                                       faint with it on.";

    /// What [`Self::rings`] shows, for its toggles' tooltips.
    pub const RINGS_HELP: &str = "Draws a ring at the edge of every splat, faint ones too: \
                                  shows where splats reach, e.g. those poking through a roof.";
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CameraMove {
    /// Fit the whole scene in view.
    FrameScene,
    /// Fit the selection in view, or the whole scene when nothing is selected.
    FrameSelection,
    /// Look at the camera's target from one side, keeping the distance.
    Look(StandardView),
    /// Switch between a perspective and an orthographic view.
    ToggleProjection,
    /// Go to a view: look from its eye at its target, which the camera
    /// then orbits, with its field of view and projection (a saved view's,
    /// [`crate::CameraFocus::pose`]). One that isn't valid is ignored.
    Go(gw_core::saved_view::ViewPose),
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
    /// In the order menus list them: each side, then its opposite.
    pub const ALL: [StandardView; 6] = [
        Self::Front,
        Self::Back,
        Self::Right,
        Self::Left,
        Self::Top,
        Self::Bottom,
    ];

    /// Its key, as in Blender: 1, 3 and 7 (top row or numpad) look from the
    /// front, right and top; with Ctrl from the opposite side.
    pub fn shortcut(self) -> egui::KeyboardShortcut {
        use egui::{Key, Modifiers};
        let (modifiers, key) = match self {
            Self::Front => (Modifiers::NONE, Key::Num1),
            Self::Back => (Modifiers::COMMAND, Key::Num1),
            Self::Right => (Modifiers::NONE, Key::Num3),
            Self::Left => (Modifiers::COMMAND, Key::Num3),
            Self::Top => (Modifiers::NONE, Key::Num7),
            Self::Bottom => (Modifiers::COMMAND, Key::Num7),
        };
        egui::KeyboardShortcut::new(modifiers, key)
    }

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
