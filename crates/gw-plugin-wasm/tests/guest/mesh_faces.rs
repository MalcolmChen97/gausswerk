//! Faces of meshes, through `selecting` and `editing` with undo.

use gw_plugin_api::gw_core::faces::{FaceFlag, PlacedPrimitive};
use gw_plugin_api::gw_core::mesh::{Mesh, MeshScene, Primitive};
use gw_plugin_api::gw_core::{Edit, NewLayer, UpAxis};

use super::*;

/// [`document`] with +Z up and a layer of meshes, active: a triangle that
/// faces up and two that face down.
pub(super) fn with_faces() -> Document {
    let up = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let down = [up[0], up[2], up[1]];
    let corners = [up, down, down].as_flattened().to_vec();
    let primitive = Primitive::new(corners, None, (0..9).collect(), Arc::default());
    let add = Edit::AddLayer {
        name: "Faces".into(),
        content: NewLayer::Mesh(MeshScene::single(Mesh::new("Faces", vec![primitive]))),
        settings: Vec::new(),
        select: false,
    };
    let mut doc = document();
    for edit in [add, Edit::SetUpAxis { up: UpAxis::PosZ }] {
        let named = Named::new("Set up", edit, &doc);
        make(named, &mut doc);
    }
    doc.set_active_layer(1);
    doc
}

/// The faces of layer `layer`'s one primitive with `flag`.
pub(super) fn flagged(doc: &Document, layer: usize, flag: FaceFlag) -> u32 {
    let scene = doc.layers()[layer].mesh_scene().expect("meshes");
    let mesh = scene.nodes[0].mesh.as_ref().expect("a mesh");
    let key = PlacedPrimitive {
        layer,
        node: 0,
        primitive: mesh.primitives[0].id,
    };
    doc.faces().get(flag).get(&key).map_or(0, |b| b.words[0])
}

fn colors(doc: &Document) -> Option<Vec<[f32; 4]>> {
    let scene = doc.layers()[1].mesh_scene().expect("meshes");
    let mesh = scene.nodes[0].mesh.as_ref().expect("a mesh");
    mesh.primitives[0].colors.clone()
}

#[test]
fn a_plugin_selects_faces_and_paints_the_selected_ones() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = with_faces();
    let mut run = |label: &str, doc: &Document| {
        let mut actions = run_in_app(&mut registry, label, doc).expect("it runs");
        run_job(take_job(&mut actions).expect("a job asked for"), None)
    };

    let none = run("Paint Selected Faces", &doc).err();
    assert!(
        matches!(&none, Some(JobError::Failed(m)) if m.text.contains("no faces selected")),
        "{none:?}"
    );

    let mut output = run("Select Upward Faces", &doc).expect("the job runs");
    assert_eq!(output.message, "1 faces face up");
    let mut selected = make_output(&mut output, &mut doc);
    assert_eq!(flagged(&doc, 1, FaceFlag::Selected), 0b001);

    let mut output = run("Paint Selected Faces", &doc).expect("the job runs");
    assert_eq!(output.message, "1 faces painted");
    let mut painted = make_output(&mut output, &mut doc);
    let now = colors(&doc).expect("painted");
    let orange = |c: &[f32; 4]| c[0] > 0.99 && c[2] < 0.01;
    let white = |c: &[f32; 4]| c[..3] == [1.0; 3];
    assert!(now[..3].iter().all(orange), "{now:?}");
    assert!(now[3..].iter().all(white), "{now:?}");
    assert_eq!(flagged(&doc, 1, FaceFlag::Selected), 0b001, "still");

    painted.undo(&mut doc);
    assert_eq!(colors(&doc), None);
    selected.undo(&mut doc);
    assert_eq!(doc.selected_face_count(), 0);
}

#[test]
fn a_plugin_hides_and_splits_off_faces_and_hears_of_those_not_there() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = with_faces();
    let mut actions = run_in_app(&mut registry, "Face Edits", &doc).expect("it runs");
    make_edits(&mut actions, &mut doc);
    // The hidden face stays, as no edit touches it.
    assert_eq!(flagged(&doc, 1, FaceFlag::Hidden), 0b001);
    let triangles = |layer: usize| {
        let scene = doc.layers()[layer].mesh_scene().expect("meshes");
        scene.stats().triangles
    };
    assert_eq!((triangles(1), triangles(2)), (1, 2));
    let said = actions.iter().find_map(|a| match a {
        ToolAction::Say(said) => Some(said.as_str()),
        _ => None,
    });
    assert_eq!(
        said,
        Some(
            "layer 1 has no node 99 with a primitive 0; layer 0 has no node 0 with a primitive 0; \
             no layer 9"
        )
    );

    let mut actions = run_in_app(&mut registry, "Paint Without Meshes", &doc).expect("it runs");
    let output = run_job(take_job(&mut actions).expect("a job"), None).expect("the job runs");
    assert!(
        output.message.contains("only if it asked for the meshes"),
        "{}",
        output.message
    );
}
