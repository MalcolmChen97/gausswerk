//! Layers of meshes, through `editing` with undo.

use gw_plugin_api::gw_core::Edit;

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
             scale of zero; a layer of meshes can't have lighting.captured-light"
        )
    );
}
