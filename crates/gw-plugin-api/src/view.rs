//! How menu items and panels move the viewport's camera
//! ([`crate::EditorContext::move_camera`]). What it shows is in
//! [`crate::ViewSettings`].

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
