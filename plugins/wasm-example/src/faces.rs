//! Faces of meshes, in the active layer: those that face up selected (Select
//! Upward Faces) and the selected ones painted (Paint Selected Faces), each
//! in a job, as a mesh can have millions.

use gausswerk_plugin::editing::{
    Paint, StateChange, change_face_states, paint_faces, split_off_faces,
};
use gausswerk_plugin::glam::{Mat4, Vec3};
use gausswerk_plugin::host::FaceState;
use gausswerk_plugin::mesh_io::MeshScene;
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::selecting::select_faces;
use gausswerk_plugin::types::{FaceBits, FaceSet};

use crate::chunks;
use crate::mesh_layers::active_meshes;

/// Faces turned from up by less than this, in degrees, face up.
const UPWARD: f32 = 30.0;

/// The faces of layer `layer` that `keep` names, as the numbers of a
/// primitive's triangles: it's asked for each primitive a node shows, by
/// their numbers.
fn faces_where(
    layer: u32,
    scene: &MeshScene,
    mut keep: impl FnMut(u32, u32) -> Vec<u32>,
) -> Vec<FaceBits> {
    let meshes = scene.meshes();
    let mut faces = Vec::new();
    for (node, n) in (0..).zip(scene.nodes()) {
        let Some(mesh) = n.mesh else {
            continue;
        };
        for (primitive, info) in (0..).zip(&meshes[mesh as usize].primitives) {
            let kept = keep(node, primitive);
            if kept.is_empty() {
                continue;
            }
            let mut bits = vec![0; info.triangle_count.div_ceil(32) as usize];
            for t in kept {
                bits[t as usize / 32] |= 1 << (t % 32);
            }
            faces.push(FaceBits {
                layer,
                node,
                primitive,
                bits,
            });
        }
    }
    faces
}

/// How many faces `faces` names.
pub(crate) fn count(faces: &[FaceBits]) -> u32 {
    let words = faces.iter().flat_map(|f| &f.bits);
    words.map(|word| word.count_ones()).sum()
}

/// Selects the active layer's faces that face up. Run as a job.
pub(crate) fn select_upward(doc: &Document) -> Result<(), String> {
    let (layer, scene) = active_meshes(doc)?;
    let up = Vec3::from(doc.up());
    let placed = doc.layer(layer).ok_or("no active layer")?.transform();
    let placed = Mat4::from_cols_slice(&placed);
    let nodes = scene.nodes();
    let meshes = scene.meshes();
    let world = scene.world_transforms();
    let faces = faces_where(layer, &scene, |node, primitive| {
        let node = node as usize;
        let mesh = nodes[node].mesh.expect("a node with a mesh");
        let info = meshes[mesh as usize].primitives[primitive as usize];
        let model = placed * Mat4::from_cols_slice(&world[node * 16..][..16]);
        // A mirrored mesh's corners go around the other way.
        let outward = model.determinant().signum();
        let mut corners = Vec::new();
        for (start, count) in chunks(info.vertex_count) {
            let vertices = scene.vertices(mesh, primitive, start, count);
            let positions = vertices.positions.as_chunks::<3>().0;
            corners.extend(positions.iter().map(|&p| model.transform_point3(p.into())));
        }
        let mut kept = Vec::new();
        for (start, count) in chunks(info.triangle_count) {
            let triangles = scene.triangles(mesh, primitive, start, count);
            for (t, face) in (start..).zip(triangles.as_chunks::<3>().0) {
                let [a, b, c] = face.map(|v| corners[v as usize]);
                let normal = (b - a).cross(c - a).normalize_or_zero() * outward;
                if normal.dot(up) > UPWARD.to_radians().cos() {
                    kept.push(t);
                }
            }
        }
        kept
    });
    app_control::status(&format!("{} faces face up", count(&faces)))?;
    select_faces(
        &FaceSet::Faces(faces),
        SelectionMode::Set,
        "Select Upward Faces",
    )
}

/// Paints the active layer's selected faces orange. Run as a job.
pub(crate) fn paint_selected(doc: &Document) -> Result<(), String> {
    let (layer, scene) = active_meshes(doc)?;
    let nodes = scene.nodes();
    let meshes = scene.meshes();
    let faces = faces_where(layer, &scene, |node, primitive| {
        let mesh = nodes[node as usize].mesh.expect("a node with a mesh");
        let info = meshes[mesh as usize].primitives[primitive as usize];
        let mut kept = Vec::new();
        for (start, count) in chunks(info.triangle_count) {
            let states = doc.face_states(layer, node, primitive, start, count);
            let selected = (start..)
                .zip(states)
                .filter(|(_, state)| state.contains(FaceState::SELECTED));
            kept.extend(selected.map(|(t, _)| t));
        }
        kept
    });
    if faces.is_empty() {
        return Err("no faces selected in the active layer".into());
    }
    let paint = Paint::new();
    paint.set_color(Some((1.0, 0.5, 0.0)))?;
    paint.set_strength(1.0)?;
    paint_faces(&faces, &paint, "Paint Selected Faces")?;
    app_control::status(&format!("{} faces painted", count(&faces)))
}

/// Hides the first face of layer 1 and splits off the others, then asks for
/// faces that aren't there: the errors are the status.
pub(crate) fn face_edits() -> Result<(), String> {
    let face = |layer, node| {
        // The first of them, and one past the last, which is left out.
        vec![FaceBits {
            layer,
            node,
            primitive: 0,
            bits: vec![1 | 1 << 31],
        }]
    };
    let first = FaceSet::Faces(face(1, 0));
    change_face_states(&first, StateChange::Hide, "Hide Face")?;
    split_off_faces(&FaceSet::Layer(1), "Split Off Faces")?;
    let paint = Paint::new();
    let errors = [
        select_faces(
            &FaceSet::Faces(face(1, 99)),
            SelectionMode::Set,
            "Select Faces",
        ),
        paint_faces(&face(0, 0), &paint, "Paint Faces"),
        split_off_faces(&FaceSet::Layer(9), "Split Off Faces"),
    ];
    let said: Vec<String> = errors.into_iter().filter_map(Result::err).collect();
    app_control::status(&said.join("; "))
}
