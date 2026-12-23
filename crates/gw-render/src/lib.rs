//! wgpu renderer: the splat pipeline and GPU depth sort, meshes and lighting
//! (`scene`), relighting, views from other cameras and splat training.
//!
//! The renderer knows nothing about egui: from its paint callback, the app
//! calls [`SplatRenderer::prepare`] and [`SplatRenderer::paint`] into a
//! [`ViewportTarget`], which it then draws onto the window.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod attributes;
mod blend;
pub mod camera;
mod compute;
mod filter;
#[cfg(all(test, windows))]
mod fxc_tests;
pub mod grid;
mod pick;
mod placement;
mod radix_sort;
mod readback;
pub mod relight;
pub mod scene;
mod selection;
pub mod splat;
mod stamp;
mod target;
pub mod train;
mod values;
pub mod views;

/// Re-exported so dependents use exactly the wgpu version this crate was built against.
pub use wgpu;

pub use self::camera::{OrbitCamera, Projection, UpAxis};
pub use self::grid::{GridFrame, GridRenderer};
pub use self::placement::LayerParams;
pub use self::relight::Relight;
pub use self::scene::{
    Background, BakeInput, BakeJob, BakeSettings, BakeSplats, ContactShadows, FaceHighlight,
    FaceIdDraw, FaceSubset, HighlightFaces, HighlightLook, Lighting, MeshDraw, SceneFrame,
    SceneRenderer, Sun, ToneMapping,
};
pub use self::selection::{Falloff, SelectionRequest};
pub use self::splat::{
    DEFAULT_SELECTION_COLOR, FinishedStroke, FrameParams, GpuSplats, LIGHT_BAKED_FLOATS,
    LightBakeJob, SplatRenderer, SplitPart, UploadError,
};
pub use self::target::{ViewportDraw, ViewportTarget};
