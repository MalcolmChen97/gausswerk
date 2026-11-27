//! A mesh layer's face flags in a project, `meshes/<n>.faces` beside its
//! scene: which triangles are selected, hidden and locked.
//!
//! Little-endian, after the 8 bytes `GWFACES1` and the number of entries
//! (`u32`), an entry per primitive with a flag set, as a node places it:
//!
//! - the node's index and the primitive's in its mesh (`u32` each), as the
//!   scene's GLB reads back ([`crate::mesh::read_back_places`]);
//! - its triangle count (`u32`), checked as it's read;
//! - a bitset per flag (selected, hidden, locked): `ceil(triangles / 32)`
//!   words (`u32`), bit `t % 32` of word `t / 32` for triangle `t`.
//!
//! The flags are keyed by primitive ids, which are made anew as a scene is
//! read, so the file names primitives by place instead.

use gw_core::faces::{FaceFlag, FaceStates, PlacedPrimitive};
use gw_core::mesh::MeshScene;

use crate::IoError;
use crate::mesh::read_back_places;

const MAGIC: &[u8; 8] = b"GWFACES1";
/// The flags in each entry, in order.
const FLAGS: [FaceFlag; 3] = [FaceFlag::Selected, FaceFlag::Hidden, FaceFlag::Locked];

/// The flags of mesh layer `layer` of `faces`, whose scene is `scene`, as
/// the file's bytes; `None` if none of its faces has one.
pub(super) fn write(faces: &FaceStates, layer: usize, scene: &MeshScene) -> Option<Vec<u8>> {
    let mut entries = Vec::new();
    let places = scene.nodes.iter().zip(read_back_places(scene)).enumerate();
    for (node, (n, place)) in places {
        let (Some(mesh), Some((read_node, read_primitives))) = (&n.mesh, place) else {
            continue;
        };
        for (p, read_primitive) in mesh.primitives.iter().zip(read_primitives) {
            let Some(read_primitive) = read_primitive else {
                continue;
            };
            let key = PlacedPrimitive {
                layer,
                node,
                primitive: p.id,
            };
            let triangles = p.triangle_count();
            let words = triangles.div_ceil(32);
            let sets = FLAGS.map(|flag| {
                let mut bits = faces
                    .get(flag)
                    .get(&key)
                    .map_or_else(Vec::new, |b| b.words.clone());
                bits.resize(words, 0);
                if triangles % 32 != 0
                    && let Some(last) = bits.last_mut()
                {
                    *last &= (1 << (triangles % 32)) - 1;
                }
                bits
            });
            if sets.iter().flatten().all(|&w| w == 0) {
                continue;
            }
            entries.push(([read_node, read_primitive, triangles], sets));
        }
    }
    if entries.is_empty() {
        return None;
    }
    let mut out = MAGIC.to_vec();
    let mut put = |v: u32| out.extend_from_slice(&v.to_le_bytes());
    put(entries.len() as u32);
    for (head, sets) in &entries {
        head.iter().for_each(|&v| put(v as u32));
        sets.iter().flatten().for_each(|&w| put(w));
    }
    Some(out)
}

/// Reads the flags of mesh layer `layer`, whose scene is `scene` (as read
/// back), from the file's bytes into `faces`. `file` names it in errors.
pub(super) fn read(
    bytes: &[u8],
    file: &str,
    layer: usize,
    scene: &MeshScene,
    faces: &mut FaceStates,
) -> Result<(), IoError> {
    let invalid = |what: &str| IoError::Invalid(format!("{file}: {what}"));
    let rest = bytes
        .strip_prefix(MAGIC)
        .ok_or_else(|| invalid("not face flags"))?;
    let mut words = rest
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c));
    let mut next = || words.next().ok_or(IoError::Truncated);
    let entries = next()?;
    for _ in 0..entries {
        let (node, primitive, triangles) = (next()? as usize, next()? as usize, next()? as usize);
        let p = scene
            .nodes
            .get(node)
            .and_then(|n| n.mesh.as_ref())
            .and_then(|m| m.primitives.get(primitive))
            .ok_or_else(|| invalid(&format!("no primitive {primitive} in node {node}")))?;
        if p.triangle_count() != triangles {
            return Err(invalid(&format!(
                "node {node}, primitive {primitive} has {} triangles, not {triangles}",
                p.triangle_count()
            )));
        }
        let key = PlacedPrimitive {
            layer,
            node,
            primitive: p.id,
        };
        for flag in FLAGS {
            let bits = (0..triangles.div_ceil(32))
                .map(|_| next())
                .collect::<Result<Vec<u32>, _>>()?;
            faces.set(flag, key, bits);
        }
    }
    Ok(())
}
