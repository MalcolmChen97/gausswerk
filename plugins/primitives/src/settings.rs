//! What the user set in the panel, and what follows from it.

use gausswerk_plugin::app_control;
use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::primitive::{MeshDetail, Shape, SplatStyle};
use gausswerk_plugin::names::icon;

/// More splats than this in one primitive is almost certainly a typo in
/// the spacing, and would take a while to make.
pub const MAX_SPLATS: usize = 4_000_000;

/// The most triangles a mesh primitive may have.
const MAX_TRIANGLES: usize = 2_000_000;

/// What a primitive is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Splats,
    Mesh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plane,
    Disc,
    Box,
    Sphere,
    Cylinder,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Plane,
        Self::Disc,
        Self::Box,
        Self::Sphere,
        Self::Cylinder,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Plane => "Plane",
            Self::Disc => "Disc",
            Self::Box => "Box",
            Self::Sphere => "Sphere",
            Self::Cylinder => "Cylinder",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Plane => icon::SQUARE,
            Self::Disc => icon::CIRCLE,
            Self::Box => icon::CUBE,
            Self::Sphere => icon::SPHERE,
            Self::Cylinder => icon::CYLINDER,
        }
    }

    /// Without an inside: seen from both sides, and laid on a surface rather
    /// than around it.
    pub fn is_flat(self) -> bool {
        matches!(self, Self::Plane | Self::Disc)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Solid,
    /// The selection's average color.
    Average,
    /// Each splat a random selected splat's color.
    Texture,
}

pub struct Settings {
    pub output: Output,
    pub kind: Kind,
    /// Full extents along the shape's X, Y and Z. Round shapes use X as their
    /// diameter; the cylinder's height is Y.
    pub size: Vec3,
    pub spacing: f32,
    pub detail: MeshDetail,
    pub style: SplatStyle,
    pub jitter: f32,
    /// Place at (and fit to) the selection when there is one, else at the
    /// camera's target.
    pub at_selection: bool,
    pub fit_size: bool,
    pub match_spacing: bool,
    pub color_mode: ColorMode,
    /// sRGB, 0 to 1.
    pub solid: Vec3,
    pub variation: f32,
    /// Changed per primitive, so two of them don't share a pattern.
    pub seed: u64,
    /// Whether sizes have been set from the camera distance yet.
    sized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output: Output::Splats,
            kind: Kind::Plane,
            size: Vec3::ONE,
            spacing: 0.02,
            detail: MeshDetail::default(),
            style: SplatStyle::default(),
            jitter: 0.5,
            at_selection: true,
            fit_size: true,
            match_spacing: true,
            color_mode: ColorMode::Texture,
            solid: Vec3::splat(128.0 / 255.0),
            variation: 0.05,
            seed: 1,
            sized: false,
        }
    }
}

/// Rounds `v` to one significant digit (0.0372 → 0.04), for friendly defaults.
fn round_nicely(v: f32) -> f32 {
    let magnitude = 10f32.powf(v.log10().floor());
    (v / magnitude).round() * magnitude
}

/// Whether splats or faces are selected.
pub fn has_selection() -> bool {
    app_control::target().is_some_and(|target| target.splats() > 0 || target.faces() > 0)
}

impl Settings {
    /// Starts at a size that fits the view, the first time it's asked with a
    /// camera.
    pub fn size_to_view(&mut self) {
        let Some(focus) = app_control::focus().filter(|_| !self.sized) else {
            return;
        };
        let size = round_nicely(focus.distance() * 0.3).max(1e-3);
        self.size = Vec3::splat(size);
        self.spacing = round_nicely(size / 50.0);
        self.sized = true;
    }

    pub fn shape(&self) -> Shape {
        let s = self.size.max(Vec3::splat(1e-4));
        match self.kind {
            Kind::Plane => Shape::Plane {
                width: s.x,
                depth: s.z,
            },
            Kind::Disc => Shape::Disc { radius: s.x * 0.5 },
            Kind::Box => Shape::Box { size: s },
            Kind::Sphere => Shape::Sphere { radius: s.x * 0.5 },
            Kind::Cylinder => Shape::Cylinder {
                radius: s.x * 0.5,
                height: s.y,
            },
        }
    }

    /// Sets the size from the extents of the selection in its own axes.
    pub fn fit(&mut self, extent: Vec3) {
        // Keep some size along axes the selection is flat in (a box on a
        // patch of floor), but don't let it vanish.
        let floor = extent.max_element() * 0.05;
        let e = extent.max(Vec3::splat(floor));
        self.size = match self.kind {
            Kind::Plane | Kind::Box => e,
            Kind::Disc => Vec3::splat(e.x.max(e.z)),
            Kind::Sphere => Vec3::splat(e.max_element()),
            Kind::Cylinder => Vec3::new(e.x.max(e.z), e.y, e.x.max(e.z)),
        };
    }

    /// Whether the shape would be too many splats or triangles to create
    /// (`fitted`: sized to the selection, so its count isn't known yet).
    pub fn too_many(&self, fitted: bool) -> bool {
        match self.output {
            Output::Splats => !fitted && self.shape().estimate_count(self.spacing) > MAX_SPLATS,
            Output::Mesh => self.shape().triangle_count(self.detail) > MAX_TRIANGLES,
        }
    }
}
