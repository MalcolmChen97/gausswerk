use glam::{Mat3, Mat4};
use gw_core::ContactShadowSettings;
use gw_core::lattice::{Interpolation, Lattice};

/// How one layer is drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerParams {
    /// Local-to-world transform.
    pub model: Mat4,
    /// Color adjustment applied to linear RGB (`gw_core::ColorAdjust::matrix`).
    pub color: Mat3,
    /// Opacity multiplier.
    pub opacity: f32,
    pub visible: bool,
    pub contact_shadows: ContactShadowSettings,
    /// Follows the scene's lights when splats are relit.
    pub relit: bool,
}

impl Default for LayerParams {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            color: Mat3::IDENTITY,
            opacity: 1.0,
            visible: true,
            contact_shadows: ContactShadowSettings::default(),
            relit: true,
        }
    }
}

/// Mirrors `LayerGpu` in `project.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LayerGpu {
    model: [[f32; 4]; 4],
    model_inv: [[f32; 4]; 4],
    /// A WGSL `mat3x3` pads each column to 16 bytes.
    color: [[f32; 4]; 3],
    params: [f32; 4],
}

impl From<&LayerParams> for LayerGpu {
    fn from(l: &LayerParams) -> Self {
        Self {
            model: l.model.to_cols_array_2d(),
            model_inv: l.model.inverse().to_cols_array_2d(),
            color: [l.color.x_axis, l.color.y_axis, l.color.z_axis]
                .map(|c| c.extend(0.0).to_array()),
            params: [
                l.opacity,
                l.visible as u32 as f32,
                contact_flags(l.contact_shadows) as f32,
                l.relit as u32 as f32,
            ],
        }
    }
}

/// Room for the most control points a lattice can have (6³ = 216).
pub(crate) const MAX_LATTICE_POINTS: usize = 256;

/// Mirrors `Placement` in `project.wgsl`: a transform or lattice previewed
/// on the selected splats.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Placement {
    preview: [[f32; 4]; 4],
    preview_inv: [[f32; 4]; 4],
    flags: [u32; 4],
    lattice_origin: [f32; 4],
    lattice_inv_size: [f32; 4],
    lattice_dims: [u32; 4],
    /// World to the box's axes; a WGSL `mat3x3` pads each column to 16 bytes.
    lattice_rot_inv: [[f32; 4]; 3],
}

/// A lattice's control points, kept out of [`Placement`] because shaders
/// pass that by value. Each shader reads them through its own
/// `lattice_point` function.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LatticePoints([[f32; 4]; MAX_LATTICE_POINTS]);

impl Placement {
    /// `selection_transform` is a world-space transform previewed on the
    /// selected splats, on top of their layers' transforms; `lattice` bends
    /// them (also in world space) after that.
    pub fn new(
        selection_transform: Option<Mat4>,
        lattice: Option<&Lattice>,
    ) -> (Self, LatticePoints) {
        let preview = selection_transform.unwrap_or(Mat4::IDENTITY);
        let mut place = Self {
            preview: preview.to_cols_array_2d(),
            preview_inv: preview.inverse().to_cols_array_2d(),
            flags: [selection_transform.is_some() as u32, 0, 0, 0],
            lattice_origin: [0.0; 4],
            lattice_inv_size: [0.0; 4],
            lattice_dims: [0; 4],
            lattice_rot_inv: [[0.0; 4]; 3],
        };
        let mut points = LatticePoints([[0.0; 4]; MAX_LATTICE_POINTS]);
        if let Some(l) = lattice
            && l.points.len() <= MAX_LATTICE_POINTS
        {
            let [nx, ny, nz] = l.resolution().map(|n| n as u32);
            place.flags[1] = 1;
            place.lattice_origin = l.origin.extend(0.0).to_array();
            place.lattice_inv_size = l.size.recip().extend(0.0).to_array();
            let smooth = l.interpolation == Interpolation::Smooth;
            place.lattice_dims = [nx, ny, nz, smooth as u32];
            let inv = Mat3::from_quat(l.rotation.inverse());
            place.lattice_rot_inv =
                [inv.x_axis, inv.y_axis, inv.z_axis].map(|c| c.extend(0.0).to_array());
            for (dst, p) in points.0.iter_mut().zip(&l.points) {
                *dst = p.extend(0.0).to_array();
            }
        }
        (place, points)
    }
}

/// `LayerGpu::params.z` bits: contact shadow settings (`project.wgsl`).
pub(crate) fn contact_flags(s: ContactShadowSettings) -> u32 {
    s.casts as u32 | (s.receives as u32) << 1 | (s.captured as u32) << 2
}
