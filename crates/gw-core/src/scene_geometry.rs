//! Lines, markers and meshes that plugins draw in the 3D scene for one
//! frame (guides, handles, proxies). Unlike the 2D overlay they are depth
//! tested: meshes in front hide them, and they hide the splats behind them.
//! None of it is part of the document: it is redrawn every frame.

use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::mesh::Id;

/// sRGB color with unmultiplied alpha (as `egui::Color32::to_srgba_unmultiplied`
/// gives). Alpha below 255 is see-through, and doesn't hide what's behind.
pub type Srgba = [u8; 4];

/// A straight line between two world points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryLine {
    pub a: Vec3,
    pub b: Vec3,
    /// Width on screen, in physical pixels.
    pub width_px: f32,
    pub color: Srgba,
}

/// A round dot facing the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryMarker {
    pub center: Vec3,
    /// Radius on screen, in physical pixels.
    pub radius_px: f32,
    pub color: Srgba,
}

/// Triangles to draw with [`GeometryDraw`], uploaded once and kept on the
/// GPU while they're drawn. They can't change: a new shape is a new mesh.
#[derive(Debug)]
pub struct GeometryMesh {
    id: Id,
    positions: Vec<Vec3>,
    indices: Vec<u32>,
}

impl GeometryMesh {
    /// Triangles of `positions`, three `indices` each. Indices past the end
    /// of `positions` and a last incomplete triangle are dropped.
    pub fn new(positions: Vec<Vec3>, mut indices: Vec<u32>) -> Arc<Self> {
        let n = positions.len() as u32;
        indices.truncate(indices.len() / 3 * 3);
        if indices.iter().any(|&i| i >= n) {
            indices = indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|t| t.iter().all(|&i| i < n))
                .flatten()
                .copied()
                .collect();
        }
        Arc::new(Self {
            id: Id::new(),
            positions,
            indices,
        })
    }

    /// Identifies the mesh on the GPU.
    pub fn id(&self) -> Id {
        self.id
    }

    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    pub fn indices(&self) -> &[u32] {
        &self.indices
    }
}

/// A [`GeometryMesh`] placed in the scene, shaded by how much it faces the
/// camera.
#[derive(Clone, Debug)]
pub struct GeometryDraw {
    pub mesh: Arc<GeometryMesh>,
    /// Local-to-world transform.
    pub model: Mat4,
    pub color: Srgba,
}

/// Everything drawn in the scene this frame.
#[derive(Clone, Debug, Default)]
pub struct SceneGeometry {
    pub lines: Vec<GeometryLine>,
    pub markers: Vec<GeometryMarker>,
    pub meshes: Vec<GeometryDraw>,
}

impl SceneGeometry {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.markers.is_empty() && self.meshes.is_empty()
    }

    /// Adds everything in `other`.
    pub fn append(&mut self, mut other: SceneGeometry) {
        self.lines.append(&mut other.lines);
        self.markers.append(&mut other.markers);
        self.meshes.append(&mut other.meshes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meshes_drop_triangles_that_point_past_their_vertices() {
        let mesh = GeometryMesh::new(vec![Vec3::ZERO; 3], vec![0, 1, 2, 0, 1, 3, 2, 1]);
        assert_eq!(mesh.indices(), &[0, 1, 2]);
        assert_ne!(mesh.id(), GeometryMesh::new(Vec::new(), Vec::new()).id());
    }
}
