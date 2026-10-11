//! wgpu renderer: splat pipeline, GPU depth sort, mesh pipeline.
//!
//! The renderer knows nothing about egui: the app calls [`SplatRenderer::prepare`]
//! and [`SplatRenderer::paint`] from inside its own paint callback.

pub mod camera;
mod radix_sort;
pub mod splat;

pub use camera::OrbitCamera;
pub use splat::{FrameParams, GpuSplats, SplatRenderer, UploadError};

/// Re-exported so dependents use exactly the wgpu version this crate was built against.
pub use wgpu;
