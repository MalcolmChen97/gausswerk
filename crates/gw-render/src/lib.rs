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
mod target;
pub mod train;
mod values;
pub mod views;

pub use camera::{OrbitCamera, Projection, UpAxis};
pub use grid::{GridFrame, GridRenderer};
pub use placement::LayerParams;
pub use relight::Relight;
pub use scene::{
    Background, BakeInput, BakeJob, BakeSettings, BakeSplats, ContactShadows, FaceHighlight,
    FaceIdDraw, FaceSubset, HighlightFaces, Lighting, MeshDraw, SceneFrame, SceneRenderer, Sun,
    ToneMapping,
};
pub use selection::SelectionRequest;
pub use splat::{
    FrameParams, GpuSplats, LIGHT_BAKED_FLOATS, LightBakeJob, SplatRenderer, SplitPart, UploadError,
};
pub use target::{ViewportDraw, ViewportTarget};

/// Re-exported so dependents use exactly the wgpu version this crate was built against.
pub use wgpu;
