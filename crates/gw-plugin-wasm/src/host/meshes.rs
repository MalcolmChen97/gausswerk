//! What a plugin reads of the document's meshes: a layer's scene, and which
//! primitives its nodes place, by the app's ids.

use gw_plugin_api::gw_core::Snapshot;
use gw_plugin_api::gw_core::mesh::{Id, MeshScene};

/// A primitive of a node's mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    /// The app's id for it, whichever memory it's read in: a copy of its
    /// scene on a worker apart has ids of its own.
    pub id: Id,
    pub triangles: u32,
}

#[cfg(wire)]
crate::wire::wire!(struct Part { id, triangles });

#[cfg(wire)]
impl crate::wire::Wire for Id {
    fn put(&self, out: &mut crate::wire::Out) {
        out.put(&self.0);
    }

    fn get(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Self> {
        Ok(Self(input.get()?))
    }
}

/// Layer `layer`'s scene, if it holds meshes.
pub(super) fn scene_of(doc: &Snapshot, layer: usize) -> Option<&MeshScene> {
    doc.layers().get(layer).filter(|l| !l.removed)?.mesh_scene()
}

/// The primitives each node of layer `layer` places, if it holds meshes.
pub(super) fn nodes_of(doc: &Snapshot, layer: usize) -> Option<Vec<Vec<Part>>> {
    let parts = |node: &gw_plugin_api::gw_core::mesh::MeshNode| {
        let primitives = node.mesh.iter().flat_map(|mesh| &mesh.primitives);
        primitives
            .map(|p| Part {
                id: p.id,
                triangles: p.triangle_count() as u32,
            })
            .collect()
    };
    Some(scene_of(doc, layer)?.nodes.iter().map(parts).collect())
}
