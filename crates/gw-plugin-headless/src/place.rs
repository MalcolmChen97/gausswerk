//! Where a feature shows in the app: its menu, its role's group on a rail,
//! its button in the selection bar.

/// The app menus that plugins add items to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    /// Opening and attaching things (after Open, Import and Environment map).
    File,
    /// Selecting, hiding, locking, deleting.
    Edit,
    /// How the scene is shown.
    View,
}

impl Menu {
    /// In the menu bar's order.
    pub const ALL: [Menu; 3] = [Self::File, Self::Edit, Self::View];
}

/// What a tool or a command is for, by the user's task: the group its
/// button is in on its rail (tools on one, commands on the other), in this
/// order. The set is fixed; a tool or command picks one rather than getting
/// a group of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Picking splats and faces: the selection tools, Select by Attributes.
    Select,
    /// Moving, turning and bending what's there: the gizmo, the lattice,
    /// aligning and levelling.
    Transform,
    /// Getting rid of what isn't wanted: crop volumes, Decimate, Fill
    /// Holes.
    CleanUp,
    /// Changing the splats' colors, by hand or from the scene's light.
    Color,
    Measure,
    /// Making a new layer, such as a mesh from splats or a primitive.
    Create,
    /// Pictures of the scene to show elsewhere: images and videos.
    Output,
    /// For what fits none of the others: shown only when something is in
    /// it.
    More,
}

impl Role {
    pub const ALL: [Role; 8] = [
        Self::Select,
        Self::Transform,
        Self::CleanUp,
        Self::Color,
        Self::Measure,
        Self::Create,
        Self::Output,
        Self::More,
    ];

    /// Its name, as the command palette shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Transform => "Transform",
            Self::CleanUp => "Clean up",
            Self::Color => "Color",
            Self::Measure => "Measure",
            Self::Create => "Create",
            Self::Output => "Output",
            Self::More => "More",
        }
    }
}

/// How a `MenuItem` shows in the selection bar
/// (`MenuAbout::selection_bar`). Build it from [`BarButton::new`] with the
/// struct update syntax, `BarButton { label: "Hide", ..BarButton::new(icon) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarButton<'a> {
    /// One of the `gw_plugin_api::icons`.
    pub icon: &'a str,
    /// Text after the icon. Empty: the icon alone, with the item's name as
    /// its tooltip (as always).
    pub label: &'a str,
    /// Buttons go lowest first, those with the same order as their items
    /// were registered.
    pub order: i32,
}

impl<'a> BarButton<'a> {
    /// `icon` alone, at order 0.
    pub fn new(icon: &'a str) -> Self {
        Self {
            icon,
            label: "",
            order: 0,
        }
    }
}
