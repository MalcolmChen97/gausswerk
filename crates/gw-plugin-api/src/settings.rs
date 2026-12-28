//! The options tools and panels share through the context: selection and
//! transform settings, what transforms act on, and where the camera looks.

use glam::{Mat4, Quat, Vec3};
use gw_core::{DepthLimit, Edit, SelectionMode};

/// Options shared by all selection tools.
#[derive(Clone, Copy, Debug)]
pub struct SelectionSettings {
    pub mode: SelectionMode,
    /// Select every splat whose visible footprint the shape touches, rather than
    /// only splats whose center is inside it.
    pub whole_gaussian: bool,
    /// How deep the active tool's strokes reach
    /// ([`crate::SharedOptions::depth_limit`]).
    pub depth: DepthLimit,
}

impl Default for SelectionSettings {
    fn default() -> Self {
        Self {
            mode: SelectionMode::Set,
            whole_gaussian: true,
            depth: DepthLimit::Off,
        }
    }
}

impl SelectionSettings {
    /// The mode to use given held modifier keys: Shift adds, Ctrl subtracts,
    /// both intersect, none uses [`SelectionSettings::mode`].
    pub fn mode_with(&self, modifiers: egui::Modifiers) -> SelectionMode {
        modifier_mode(modifiers).unwrap_or(self.mode)
    }
}

/// The selection mode held modifier keys ask for: Shift adds, Ctrl
/// subtracts, both intersect; `None` with neither. For one-off selections
/// such as a layer's "Select contents", which replace the selection
/// without them (rather than follow the Selection panel's mode, as the
/// tools do, see [`SelectionSettings::mode_with`]).
pub fn modifier_mode(modifiers: egui::Modifiers) -> Option<SelectionMode> {
    match (modifiers.shift, modifiers.command) {
        (true, true) => Some(SelectionMode::Intersect),
        (true, false) => Some(SelectionMode::Add),
        (false, true) => Some(SelectionMode::Subtract),
        (false, false) => None,
    }
}

/// Options shared by transform tools and panels.
#[derive(Clone, Copy, Debug)]
pub struct TransformSettings {
    /// Editing one numeric scale field changes all three.
    pub uniform_scale: bool,
    pub orientation: Orientation,
    /// The gizmo turns the selection's local axes instead of the splats.
    pub edit_axes: bool,
    /// Soft selection: transforms of the selection also move what's near
    /// it, less the farther it is (see `gw_core::soft`), while a tool that
    /// [`crate::SharedOptions::soft_selection`] is active.
    pub soft: bool,
    /// How far soft selection reaches from the selection, in world units.
    pub soft_radius: f32,
}

impl Default for TransformSettings {
    fn default() -> Self {
        Self {
            uniform_scale: true,
            orientation: Orientation::Global,
            edit_axes: false,
            soft: false,
            soft_radius: 1.0,
        }
    }
}

impl TransformSettings {
    /// The axes to move, turn and scale along for `target`.
    pub fn axes(&self, target: &TransformTarget) -> Quat {
        match self.orientation {
            Orientation::Global => Quat::IDENTITY,
            Orientation::Local => target.orientation,
        }
    }
}

/// Which axes gizmos and numeric fields use.
///
/// `#[non_exhaustive]`: more may come (such as the view's axes), so a
/// `match` on it outside this crate needs a `_` arm. Ask [`Self::label`],
/// [`Self::description`] and [`TransformSettings::axes`] instead where you
/// can: they know every kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Orientation {
    /// The world's axes.
    #[default]
    Global,
    /// The target's own axes: see [`TransformTarget::orientation`].
    Local,
}

impl Orientation {
    pub const ALL: [Self; 2] = [Self::Global, Self::Local];

    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Local => "Local",
        }
    }

    /// What the axes are, for a tooltip.
    pub fn description(self) -> &'static str {
        match self {
            Self::Global => "The world's axes.",
            Self::Local => {
                "A layer's own axes, or a selection's: X along its longest side and \
                 Y up, or across a flat patch (its normal)."
            }
        }
    }
}

/// What transform tools and panels act on.
#[derive(Clone, Copy, Debug)]
pub struct TransformTarget {
    /// Pivot in world space: the selection's center, or the cloud's.
    pub pivot: Vec3,
    /// Orientation of the target's local axes: the layer's rotation when
    /// transforming a whole layer, else the selection's principal axes (X
    /// along its longest extent, Y across its thinnest, i.e. the normal of a
    /// flat patch; see `gw_core::bounds::principal_frame`). The app carries
    /// a selection's axes along through the transforms it applies to it.
    pub orientation: Quat,
    /// Number of selected splats.
    pub selected: usize,
    /// Number of selected mesh faces. With neither splats nor faces
    /// selected, the whole active layer is transformed.
    pub faces: usize,
    /// Soft selection's radius, if it applies: it's on
    /// ([`TransformSettings::soft`]), the active tool takes it
    /// ([`crate::SharedOptions::soft_selection`]) and something is selected.
    pub soft: Option<f32>,
}

impl TransformTarget {
    /// The edit that moves the target by `delta` (in world space), soft
    /// selection taking what's near along: to preview what
    /// [`crate::EditorContext::commit_transform`] would do.
    pub fn moved(&self, delta: Mat4) -> Edit {
        Edit::MoveSelection {
            delta,
            soft: self.soft,
        }
    }

    /// Whether the selection is transformed (rather than the active layer).
    pub fn is_selection(&self) -> bool {
        self.selected > 0 || self.faces > 0
    }

    /// "12 splats", "3 faces" or "12 splats and 3 faces".
    pub fn describe(&self) -> String {
        match (self.selected, self.faces) {
            (s, 0) => format!("{s} splats"),
            (0, f) => format!("{f} faces"),
            (s, f) => format!("{s} splats and {f} faces"),
        }
    }
}

/// Where the camera looks, e.g. for placing new things in view.
///
/// Its `Default`, for tests, looks at the origin from 1 away on +Z, in
/// perspective, with +Y up: build others from it with `..`.
#[derive(Clone, Copy, Debug)]
pub struct CameraFocus {
    /// The point the camera orbits around, in world space (a middle click
    /// moves it to the point under the cursor).
    pub target: Vec3,
    /// Distance from the eye to `target`: a measure of the scale in view.
    pub distance: f32,
    /// A rotation whose +Y is the scene's up direction.
    pub up_frame: Quat,
    /// The camera's position in world space.
    pub eye: Vec3,
    /// An orthographic view rather than a perspective one.
    pub orthographic: bool,
    /// The vertical field of view, in radians.
    pub fov_y: f32,
}

impl Default for CameraFocus {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            distance: 1.0,
            up_frame: Quat::IDENTITY,
            eye: Vec3::Z,
            orthographic: false,
            fov_y: 1.0,
        }
    }
}

impl CameraFocus {
    /// Where the camera is and what it sees, to save as a view (and go
    /// back to with [`crate::CameraMove::Go`]).
    pub fn pose(&self) -> gw_core::saved_view::ViewPose {
        gw_core::saved_view::ViewPose {
            eye: self.eye,
            target: self.target,
            fov_y: self.fov_y,
            orthographic: self.orthographic,
        }
    }
}
