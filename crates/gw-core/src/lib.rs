//! Core data model for Gausswerk. Deliberately free of any GPU or UI dependency.

pub mod bounds;
mod command;
mod document;
pub mod selection;
pub mod sh;
mod state;
pub mod transform;

pub use command::{Command, History};
pub use document::{Dirty, Document};
pub use selection::{DeleteSelected, SelectionChange, SelectionMode, SelectionShape};
pub use state::SplatState;
pub use transform::{SetCloudTransform, TransformSplats, Trs, transform_command};

/// A Gaussian splat cloud stored as a structure of arrays.
///
/// All per-splat vectors have the same length, [`SplatCloud::len`].
#[derive(Debug, Default, Clone)]
pub struct SplatCloud {
    pub positions: Vec<[f32; 3]>,
    /// Log-space scales, as stored in 3DGS PLY files.
    pub scales: Vec<[f32; 3]>,
    /// Unit quaternions, `[w, x, y, z]`.
    pub rotations: Vec<[f32; 4]>,
    /// Pre-sigmoid opacity, as stored in 3DGS PLY files.
    pub opacities: Vec<f32>,
    /// Degree-0 spherical-harmonic color coefficients.
    pub sh_dc: Vec<[f32; 3]>,
    /// Higher-order SH coefficients, `sh_rest_count` floats per splat, in PLY
    /// order (channel-major: all red coefficients, then green, then blue).
    pub sh_rest: Vec<f32>,
    pub sh_rest_count: usize,
    /// Mip-Splatting 3D smoothing filter: per-splat standard deviation to add to
    /// each scale at render time. `None` unless the file stored it (`filter_3D`).
    pub filter_3d: Option<Vec<f32>>,
}

impl SplatCloud {
    /// An empty cloud with room for `len` splats with `sh_rest_count` extra SH floats each.
    pub fn with_capacity(len: usize, sh_rest_count: usize) -> Self {
        Self {
            positions: Vec::with_capacity(len),
            scales: Vec::with_capacity(len),
            rotations: Vec::with_capacity(len),
            opacities: Vec::with_capacity(len),
            sh_dc: Vec::with_capacity(len),
            sh_rest: Vec::with_capacity(len * sh_rest_count),
            sh_rest_count,
            filter_3d: None,
        }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }
}
