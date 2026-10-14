use glam::Mat4;

/// Mirrors `Placement` in `project.wgsl`: where the splats sit in the world.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Placement {
    model: [[f32; 4]; 4],
    model_inv: [[f32; 4]; 4],
    preview: [[f32; 4]; 4],
    preview_inv: [[f32; 4]; 4],
    flags: [u32; 4],
}

impl Placement {
    /// `model` maps the cloud's local space to the world. `selection_transform`
    /// is an extra world-space transform previewed on selected splats.
    pub fn new(model: Mat4, selection_transform: Option<Mat4>) -> Self {
        let preview = selection_transform.map_or(model, |t| t * model);
        Self {
            model: model.to_cols_array_2d(),
            model_inv: model.inverse().to_cols_array_2d(),
            preview: preview.to_cols_array_2d(),
            preview_inv: preview.inverse().to_cols_array_2d(),
            flags: [selection_transform.is_some() as u32, 0, 0, 0],
        }
    }
}
