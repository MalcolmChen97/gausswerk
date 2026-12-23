//! What a plugin reads of the document's meshes: a layer's scene, the
//! primitives its nodes place, by the app's ids, and what's true of their
//! faces.

use gw_plugin_api::gw_core::Snapshot;
use gw_plugin_api::gw_core::faces::{FaceFlag, FaceHits, PlacedPrimitive};
#[cfg(wire)]
use gw_plugin_api::gw_core::mesh::Primitive;
use gw_plugin_api::gw_core::mesh::{Id, MeshScene};

use super::Doc;
use crate::bindings::gausswerk::plugin::host::FaceState;
use crate::bindings::gausswerk::plugin::types::FaceBits;

/// A primitive of a node's mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    /// The app's id for it, whichever memory it's read in: a copy of its
    /// scene on a worker apart has ids of its own.
    pub id: Id,
    pub triangles: u32,
}

/// The faces of a placed primitive with each flag, as
/// [`FaceBits::words`](gw_plugin_api::gw_core::faces::FaceBits::words);
/// empty for none.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Flags<'a> {
    pub selected: &'a [u32],
    pub hidden: &'a [u32],
    pub locked: &'a [u32],
}

impl<'a> Flags<'a> {
    pub(super) fn of(doc: &'a Snapshot, key: &PlacedPrimitive) -> Self {
        let words = |flag| {
            let bits = doc.faces().get(flag).get(key);
            bits.map_or(&[][..], |bits| &bits.words)
        };
        Self {
            selected: words(FaceFlag::Selected),
            hidden: words(FaceFlag::Hidden),
            locked: words(FaceFlag::Locked),
        }
    }

    /// Word `word` of the faces that can't be selected.
    pub(crate) fn blocked(&self, word: usize) -> u32 {
        let of = |words: &[u32]| words.get(word).copied().unwrap_or(0);
        of(self.hidden) | of(self.locked)
    }

    /// What's true of triangle `t`.
    pub(super) fn state(&self, t: usize) -> FaceState {
        let mut state = FaceState::empty();
        for (words, flag) in [
            (self.selected, FaceState::SELECTED),
            (self.hidden, FaceState::HIDDEN),
            (self.locked, FaceState::LOCKED),
        ] {
            if words.get(t / 32).is_some_and(|w| w >> (t % 32) & 1 != 0) {
                state |= flag;
            }
        }
        state
    }
}

/// Primitive `primitive` of node `node`'s mesh in layer `layer`, and where
/// it's placed.
pub(crate) fn placed(
    doc: &dyn Doc,
    layer: u32,
    node: u32,
    primitive: u32,
) -> Option<(PlacedPrimitive, Part)> {
    let (layer, node) = (layer as usize, node as usize);
    let part = doc.part(layer, node, primitive as usize)?;
    let key = PlacedPrimitive {
        layer,
        node,
        primitive: part.id,
    };
    Some((key, part))
}

/// The number of `key`'s primitive in its node's mesh, if it's still there.
pub(crate) fn number_of(doc: &Snapshot, key: &PlacedPrimitive) -> Option<u32> {
    let mesh = scene_of(doc, key.layer)?
        .nodes
        .get(key.node)?
        .mesh
        .as_ref()?;
    let at = mesh.primitives.iter().position(|p| p.id == key.primitive)?;
    Some(at as u32)
}

/// `hits` by the numbers a plugin knows them by.
pub(crate) fn numbered(doc: &Snapshot, hits: &FaceHits) -> Vec<FaceBits> {
    let mut faces: Vec<FaceBits> = hits
        .iter()
        .filter_map(|(key, words)| {
            Some(FaceBits {
                layer: key.layer as u32,
                node: key.node as u32,
                primitive: number_of(doc, key)?,
                bits: words.clone(),
            })
        })
        .collect();
    faces.sort_unstable_by_key(|f| (f.layer, f.node, f.primitive));
    faces
}

/// Layer `layer`'s scene, if it holds meshes.
pub(super) fn scene_of(doc: &Snapshot, layer: usize) -> Option<&MeshScene> {
    doc.layers().get(layer).filter(|l| !l.removed)?.mesh_scene()
}

impl Part {
    pub(super) fn of(doc: &Snapshot, layer: usize, node: usize, primitive: usize) -> Option<Self> {
        let mesh = scene_of(doc, layer)?.nodes.get(node)?.mesh.as_ref()?;
        mesh.primitives.get(primitive).map(|p| Self {
            id: p.id,
            triangles: p.triangle_count() as u32,
        })
    }
}

/// What a job on a worker apart reads of the meshes.
#[cfg(wire)]
pub(super) struct CopiedMeshes {
    /// Per layer, but empty for a job that doesn't read them.
    pub scenes: Vec<Option<MeshScene>>,
    /// Per layer of meshes, each node's primitives.
    pub nodes: Vec<Option<Vec<Vec<Part>>>>,
    /// Those of the primitives that have some.
    pub flags: std::collections::HashMap<PlacedPrimitive, CopiedFlags>,
}

/// [`Flags`], copied.
#[cfg(wire)]
pub(super) struct CopiedFlags {
    selected: Vec<u32>,
    hidden: Vec<u32>,
    locked: Vec<u32>,
}

#[cfg(wire)]
impl CopiedFlags {
    pub(super) fn lent(&self) -> Flags<'_> {
        Flags {
            selected: &self.selected,
            hidden: &self.hidden,
            locked: &self.locked,
        }
    }
}

#[cfg(wire)]
impl CopiedMeshes {
    /// Those of `doc`, its scenes only with `scenes`.
    pub(super) fn of(doc: &Snapshot, scenes: bool) -> Self {
        let layers = 0..doc.layers().len();
        let part = |p: &Primitive| Part {
            id: p.id,
            triangles: p.triangle_count() as u32,
        };
        let nodes: Vec<Option<Vec<Vec<Part>>>> = layers
            .clone()
            .map(|layer| {
                let nodes = scene_of(doc, layer)?.nodes.iter();
                let parts = nodes.map(|node| {
                    let primitives = node.mesh.iter().flat_map(|mesh| &mesh.primitives);
                    primitives.map(part).collect()
                });
                Some(parts.collect())
            })
            .collect();
        let mut flags = std::collections::HashMap::new();
        for (layer, nodes) in nodes.iter().enumerate() {
            for (node, parts) in nodes.iter().flatten().enumerate() {
                for part in parts {
                    let key = PlacedPrimitive {
                        layer,
                        node,
                        primitive: part.id,
                    };
                    let of = Flags::of(doc, &key);
                    if of.selected.is_empty() && of.hidden.is_empty() && of.locked.is_empty() {
                        continue;
                    }
                    let copied = CopiedFlags {
                        selected: of.selected.to_vec(),
                        hidden: of.hidden.to_vec(),
                        locked: of.locked.to_vec(),
                    };
                    flags.insert(key, copied);
                }
            }
        }
        Self {
            scenes: match scenes {
                true => layers.map(|l| scene_of(doc, l).cloned()).collect(),
                false => Vec::new(),
            },
            nodes,
            flags,
        }
    }
}

#[cfg(wire)]
crate::wire::wire!(struct Part { id, triangles });
#[cfg(wire)]
crate::wire::wire!(struct CopiedFlags { selected, hidden, locked });
#[cfg(wire)]
crate::wire::wire!(struct CopiedMeshes { scenes, nodes, flags });
#[cfg(wire)]
crate::wire::wire!(struct PlacedPrimitive { layer, node, primitive });

#[cfg(wire)]
impl crate::wire::Wire for Id {
    fn put(&self, out: &mut crate::wire::Out) {
        out.put(&self.0);
    }

    fn get(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Self> {
        Ok(Self(input.get()?))
    }
}
