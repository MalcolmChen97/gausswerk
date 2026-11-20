//! wgpu renderer: splat pipeline, GPU depth sort, mesh pipeline.
//!
//! The renderer knows nothing about egui: from its paint callback, the app
//! calls [`SplatRenderer::prepare`] and [`SplatRenderer::paint`] into a
//! [`ViewportTarget`], which it then draws onto the window.

// Lists of splat ranges often hold a single range on purpose (e.g. `[0..n]`:
// everything), which this lint mistakes for a typo of `(0..n).collect()`.
#![allow(clippy::single_range_in_vec_init)]

mod attributes;
pub mod camera;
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
mod values;
pub mod views;

pub use camera::{OrbitCamera, Projection, StandardView, UpAxis};
pub use grid::{GridFrame, GridRenderer};
pub use placement::LayerParams;
pub use relight::Relight;
pub use scene::{
    Background, BakeJob, BakeSettings, ContactShadows, FaceHighlight, FaceIdDraw, FaceSubset,
    HighlightFaces, Lighting, MeshDraw, SceneFrame, SceneRenderer, Sun, ToneMapping,
};
pub use selection::SelectionRequest;
pub use splat::{FrameParams, GpuSplats, SplatRenderer, SplitPart, UploadError};
pub use target::ViewportTarget;

/// Re-exported so dependents use exactly the wgpu version this crate was built against.
pub use wgpu;
