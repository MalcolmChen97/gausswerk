//! Layers of meshes, through `editing` with undo.

use gw_plugin_api::glam::Mat4;
use gw_plugin_api::gw_core::mesh::{Mesh, MeshScene, Primitive};
use gw_plugin_api::gw_core::{Edit, NewLayer};

use super::*;

#[test]
fn a_plugin_adds_a_layer_of_meshes_where_the_camera_looks() {
    let camera = CameraFocus {
        target: Vec3::new(1.0, 2.0, 3.0),
        distance: 20.0,
        ..CameraFocus::default()
    };
    let looking = Looking {
        camera,
        ..Looking::default()
    };
    let mut doc = document();
    let Some(actions) = run_looking("Add Pyramid", &doc, &looking) else {
        return;
    };
    let done = make(the_edit(actions), &mut doc);
    let layer = &doc.layers()[1];
    assert_eq!(layer.name, "Pyramid");
    assert!(!layer.relit, "the setting given");
    assert_eq!(doc.active_layer(), 1);
    assert_eq!(layer.mesh_scene().expect("meshes").stats().triangles, 6);
    assert_eq!(doc.selected_face_count(), 6);
    // Upright on the point looked at: a tenth of the distance high.
    let model = doc.layer_matrix(1);
    let up = doc.up_axis().direction();
    let (foot, top) = (
        model.transform_point3(Vec3::ZERO),
        model.transform_point3(Vec3::Y),
    );
    assert!(foot.abs_diff_eq(camera.target, 1e-5), "{foot}");
    assert!(top.abs_diff_eq(camera.target + 2.0 * up, 1e-5), "{top}");
    undo(done, &mut doc);
    assert_eq!(doc.layers().len(), 1);
}

#[test]
fn layers_of_meshes_that_cant_be_are_refused() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let actions = run_in_app(&mut registry, "Bad Layers", &document()).expect("it runs");
    let edits = actions.iter().filter(|a| match a {
        ToolAction::Edit(named) => matches!(named.edit, Edit::AddLayer { .. }),
        _ => false,
    });
    assert_eq!(edits.count(), 0);
    let said = actions.iter().find_map(|a| match a {
        ToolAction::Say(said) => Some(said.as_str()),
        _ => None,
    });
    assert_eq!(
        said,
        Some(
            "no triangles to add; only a file's scene leaves things out: say it with `notify`; a \
             scale of zero; layer 0 holds no meshes; a layer of meshes can't have \
             lighting.captured-light"
        )
    );
    let actions = run_in_app(&mut registry, "Bad Layers", &with_parts()).expect("it runs");
    let said = actions.iter().any(|a| match a {
        ToolAction::Say(said) => said.contains("layer 1 has no node 99"),
        _ => false,
    });
    assert!(said, "a node that isn't there");
}

/// [`document`] with a layer of meshes, active: a triangle, and the same a
/// hundredth its size in a group 4 along x.
fn with_parts() -> Document {
    let corners = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let primitive = Primitive::new(corners, None, vec![0, 1, 2], Arc::default());
    let mut scene = MeshScene::single(Mesh::new("Triangle", vec![primitive]));
    let big = scene.nodes[0].clone();
    let (mut group, mut small) = (big.clone(), big);
    group.mesh = None;
    group.local = Mat4::from_translation(Vec3::X * 4.0);
    small.parent = Some(1);
    small.local = Mat4::from_scale(Vec3::splat(0.01));
    scene.nodes.extend([group, small]);
    let mut doc = document();
    let edit = Edit::AddLayer {
        name: "Parts".into(),
        content: NewLayer::Mesh(scene),
        settings: Vec::new(),
        select: true,
    };
    let named = Named::new("Add", edit, &doc);
    make(named, &mut doc);
    doc
}

/// The nodes of [`with_parts`]' layer.
fn nodes(doc: &Document) -> Vec<gw_plugin_api::gw_core::mesh::MeshNode> {
    doc.layers()[1].mesh_scene().expect("meshes").nodes.clone()
}

#[test]
fn a_plugin_measures_a_layers_parts_and_hides_the_small_ones() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = with_parts();
    let before = nodes(&doc);
    let actions = run_in_app(&mut registry, "Hide Small Parts", &doc).expect("it runs");
    let done = make(the_edit(actions), &mut doc);
    let visible: Vec<bool> = nodes(&doc).iter().map(|n| n.visible).collect();
    assert_eq!(visible, [true, true, false]);
    undo(done, &mut doc);
    assert_eq!(nodes(&doc), before);
}

#[test]
fn a_job_reads_a_layers_meshes_only_if_it_asks_for_them() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = with_parts();
    let before = nodes(&doc);
    let mut job = |label: &str, doc: &Document| {
        let mut actions = run_in_app(&mut registry, label, doc).expect("it runs");
        take_job(&mut actions).expect("a job asked for")
    };
    let mut output =
        run_job(job("Spread Parts", &doc), None).unwrap_or_else(|e| panic!("the job fails: {e:?}"));
    assert_eq!(output.message, "2 parts moved");
    let mut history = make_output(&mut output, &mut doc);
    // Each half its distance from the center, (2.005, 0.5), further: the
    // small one within its group, which stays.
    let at: Vec<Vec3> = nodes(&doc)
        .iter()
        .map(|n| n.local.w_axis.truncate())
        .collect();
    let expected = [
        Vec3::new(-0.7525, 0.0, 0.0),
        Vec3::new(4.0, 0.0, 0.0),
        Vec3::new(1.0, -0.2475, 0.0),
    ];
    for (at, expected) in at.iter().zip(expected) {
        assert!(at.abs_diff_eq(expected, 1e-4), "{at} for {expected}");
    }
    history.undo(&mut doc);
    assert_eq!(nodes(&doc), before);

    let without = run_job(job("Spread Without Meshes", &doc), None).err();
    assert!(
        matches!(&without, Some(JobError::Failed(m)) if m.text.contains("no meshes to read")),
        "{without:?}"
    );
}
