//! Core data model for Gausswerk. Deliberately free of any GPU or UI dependency.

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
    /// Higher-order SH coefficients, `sh_rest_count` floats per splat.
    pub sh_rest: Vec<f32>,
    pub sh_rest_count: usize,
}

impl SplatCloud {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }
}
