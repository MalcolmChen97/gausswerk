//! Bakes: turning meshes into splats, refining splats against views, and
//! baking relit light into splat colors, as tools and panels ask for them.

use gw_core::SplatCloud;
use gw_core::primitive::SplatStyle;

use crate::{JobError, Progress, ViewCamera};

/// What [`crate::ToolAction::BakeMesh`] bakes, and how. Build it from
/// [`BakeRequest::new`] with the struct update syntax,
/// `BakeRequest { sky_occlusion: false, ..BakeRequest::new(layer, spacing) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeRequest {
    /// Index of a mesh layer.
    pub layer: usize,
    /// Distance between splats (`gw_core::bake::place`).
    pub spacing: f32,
    /// Materials are lit at least this rough: degree-3 SH can't hold
    /// sharper highlights.
    pub min_roughness: f32,
    /// The meshes around block the environment's light (ambient occlusion).
    pub sky_occlusion: bool,
    /// The sun's angular diameter in degrees, for soft shadow edges.
    pub sun_size: f32,
    pub style: SplatStyle,
}

/// What a plugin does with a bake's splats before they become a layer
/// ([`crate::EditorContext::bake_mesh_then`], [`crate::EditorContext::bake_mesh_with`]):
/// `then` runs in the background like a [`crate::Job`]'s work, reporting to its
/// own [`Progress`] (0 to 1, a part of the bake's), and returns the splats
/// to add. With a [`RefineRequest`], the app then trains those against
/// views of the mesh on the GPU. The Splats from Mesh plugin merges the
/// splats down to its budget, and refines them.
///
/// `#[non_exhaustive]`: build it with [`BakeFinish::new`], and
/// [`BakeFinish::refined`] for a refine.
#[non_exhaustive]
pub struct BakeFinish {
    pub then: BakeThen,
    /// Training the splats `then` returns against views of the mesh.
    pub refine: Option<RefineRequest>,
}

/// The work of a [`BakeFinish`].
pub type BakeThen =
    Box<dyn FnOnce(SplatCloud, &Progress) -> Result<SplatCloud, JobError> + Send + 'static>;

impl BakeFinish {
    /// `then`, and no refine.
    pub fn new(
        then: impl FnOnce(SplatCloud, &Progress) -> Result<SplatCloud, JobError> + Send + 'static,
    ) -> Self {
        Self {
            then: Box::new(then),
            refine: None,
        }
    }

    /// This, then `refine`.
    #[must_use]
    pub fn refined(self, refine: RefineRequest) -> Self {
        Self {
            refine: Some(refine),
            ..self
        }
    }
}

/// How to train splats on the GPU against views, so that drawn together
/// they look like what the views show: where splats overlap their colors
/// and opacities settle, and edges and silhouettes sharpen. A
/// [`BakeFinish`] asks for it after its `then`, against views of the mesh
/// layer lit as the splats are baked (the job's message says how close the
/// splats came, on the views held out of the training); a [`crate::RefinePart`]
/// against views of other splats. `gw_plugin_kit::views` picks cameras.
///
/// Build it from [`RefineRequest::new`] with the struct update syntax,
/// `RefineRequest { steps: 300, ..RefineRequest::new(cameras) }`, so that
/// fields added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct RefineRequest {
    /// Where the views are drawn from: perspective cameras, any number
    /// (only the cameras are kept, so each step can have a fresh one).
    /// Once there are 8, one in eight, at most 32, is held out of the
    /// training, to measure the result on.
    pub cameras: Vec<ViewCamera>,
    /// Training steps, one view each.
    pub steps: usize,
}

impl RefineRequest {
    /// Views from `cameras`, and 600 steps.
    pub fn new(cameras: Vec<ViewCamera>) -> Self {
        Self {
            cameras,
            steps: 600,
        }
    }
}

/// What [`crate::ToolAction::BakeLight`] bakes. Build it from
/// [`BakeLightRequest::new`] with the struct update syntax, so that fields
/// added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeLightRequest {
    /// Indices of shown, relit splat layers.
    pub layers: Vec<usize>,
}

impl BakeLightRequest {
    /// The light of splat layers `layers`, as relighting shows it now.
    pub fn new(layers: Vec<usize>) -> Self {
        Self { layers }
    }
}

impl BakeRequest {
    /// Mesh layer `layer` baked with splats `spacing` apart: materials at
    /// least half rough, sky occlusion on, the real sun's size (0.53°) and
    /// the default splat style.
    pub fn new(layer: usize, spacing: f32) -> Self {
        Self {
            layer,
            spacing,
            min_roughness: 0.5,
            sky_occlusion: true,
            sun_size: 0.53,
            style: SplatStyle::default(),
        }
    }
}
