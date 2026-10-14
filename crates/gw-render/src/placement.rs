use glam::{Mat3, Mat4};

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
}

impl Default for LayerParams {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            color: Mat3::IDENTITY,
            opacity: 1.0,
            visible: true,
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
            params: [l.opacity, l.visible as u32 as f32, 0.0, 0.0],
        }
    }
}

/// Mirrors `Placement` in `project.wgsl`: a transform previewed on the
/// selected splats.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Placement {
    preview: [[f32; 4]; 4],
    preview_inv: [[f32; 4]; 4],
    flags: [u32; 4],
}

impl Placement {
    /// `selection_transform` is a world-space transform previewed on the
    /// selected splats, on top of their layers' transforms.
    pub fn new(selection_transform: Option<Mat4>) -> Self {
        let preview = selection_transform.unwrap_or(Mat4::IDENTITY);
        Self {
            preview: preview.to_cols_array_2d(),
            preview_inv: preview.inverse().to_cols_array_2d(),
            flags: [selection_transform.is_some() as u32, 0, 0, 0],
        }
    }
}
