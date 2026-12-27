use super::*;
use crate::{DocumentParts, Edit, Faces, History, Named, SelectionChange, SelectionMode, Splats};

fn cloud(n: usize) -> SplatCloud {
    let mut c = SplatCloud::with_capacity(n, 9);
    for i in 0..n {
        c.positions.push([i as f32, 0.0, 0.0]);
        c.scales.push([0.1f32.ln(); 3]);
        c.rotations.push([1.0, 0.0, 0.0, 0.0]);
        c.opacities.push(1.0);
        c.sh_dc.push([0.3, -0.2, 0.5]);
        c.sh_rest.extend((0..9).map(|k| k as f32 * 0.1));
    }
    c
}

/// Added splats go in in Morton order, and undoing and redoing the
/// addition keeps them so.
#[test]
fn added_splats_go_in_in_morton_order() {
    let mut doc = Document::new(cloud(2), "a");
    // Along x, from the far end back.
    let mut added = cloud(4);
    added.positions = added.positions.iter().rev().copied().collect();
    let mut history = History::default();
    history.execute(
        &mut doc,
        Box::new(AddLayer::new("Add", added, Layer::new("b"), false)),
    );
    let x = |doc: &Document| -> Vec<f32> { doc.splats().positions.iter().map(|p| p[0]).collect() };
    assert_eq!(x(&doc), [0.0, 1.0, 0.0, 1.0, 2.0, 3.0]);
    history.undo(&mut doc);
    assert_eq!(doc.len(), 2);
    history.redo(&mut doc);
    assert_eq!(x(&doc), [0.0, 1.0, 0.0, 1.0, 2.0, 3.0]);
}

#[test]
fn add_layer_hands_its_splats_to_the_document_and_back() {
    // Fewer SH coefficients and no filter than the document, then more
    // and a filter: the splats come back from undo as they were given.
    let mut plain = SplatCloud::with_capacity(2, 0);
    for i in 0..2 {
        plain.positions.push([i as f32, 1.0, 0.0]);
        plain.scales.push([0.0; 3]);
        plain.rotations.push([1.0, 0.0, 0.0, 0.0]);
        plain.opacities.push(0.5);
        plain.sh_dc.push([0.1; 3]);
    }
    let mut filtered = cloud(3);
    filtered.filter_3d = Some(vec![0.01, 0.02, 0.03].into());

    for (base, added) in [(filtered.clone(), plain.clone()), (plain, filtered)] {
        let mut doc = Document::new(base, "a");
        crate::assert_undoes(
            &mut doc,
            AddLayer::new("Add", added.clone(), Layer::new("b"), false),
        );

        let mut add = AddLayer::new("Add", added.clone(), Layer::new("b"), false);
        add.apply(&mut doc);
        assert!(add.data.is_empty(), "the history keeps no copy");
        add.revert(&mut doc);
        let back = &add.data;
        assert_eq!(back.positions, added.positions);
        assert_eq!(back.sh_rest_count(), added.sh_rest_count());
        assert_eq!(back.sh_rest, added.sh_rest);
        assert_eq!(back.filter_3d, added.filter_3d);
    }
}

#[test]
fn layers_are_shown_in_their_own_order() {
    let mut doc = Document::new(cloud(2), "a");
    let mut history = History::default();
    let add = |name: &str| AddLayer::new(name, cloud(1), Layer::new(name), false);
    history.execute(&mut doc, Box::new(add("b")));
    history.execute(&mut doc, Box::new(add("c")));
    assert_eq!(doc.layer_order(), [0, 1, 2]);
    // A new layer goes right above the active one, not on top.
    doc.set_active_layer(0);
    history.execute(&mut doc, Box::new(add("d")));
    assert_eq!(doc.layer_order(), [0, 3, 1, 2]);
    history.undo(&mut doc);
    assert_eq!(doc.layer_order(), [0, 1, 2]);
    assert_eq!(doc.active_layer(), 0);

    // Moving: above or below another layer; nothing if it wouldn't move.
    assert!(SetLayerOrder::moving(&doc, 2, 1, true).is_none());
    let to_bottom = SetLayerOrder::moving(&doc, 2, 0, false).unwrap();
    history.execute(&mut doc, Box::new(to_bottom));
    assert_eq!(doc.layer_order(), [2, 0, 1]);
    let up = SetLayerOrder::moving(&doc, 2, 1, true).unwrap();
    history.execute(&mut doc, Box::new(up));
    assert_eq!(doc.layer_order(), [0, 1, 2]);
    history.undo(&mut doc);
    assert_eq!(doc.layer_order(), [2, 0, 1]);

    // Removing the active layer falls back to the one shown below it.
    doc.set_active_layer(0);
    history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
    assert_eq!(doc.active_layer(), 2);
}

#[test]
fn a_saved_layer_order_is_completed() {
    // Stale or repeated entries are ignored; missing layers go on top.
    let doc = Document::from_parts(DocumentParts {
        splats: cloud(2),
        states: Vec::new(),
        layer_of: Vec::new(),
        layers: vec![Layer::new("a"), Layer::new("b"), Layer::new("c")],
        layer_order: vec![9, 1, 1],
        faces: Default::default(),
        active_layer: 7,
        units_per_meter: None,
        up_axis: Default::default(),
        plugin_data: Default::default(),
        measurements: Vec::new(),
        views: Vec::new(),
        paths: Vec::new(),
    })
    .unwrap();
    assert_eq!(doc.layer_order(), [1, 0, 2]);
    assert_eq!(doc.active_layer(), 2);
}

#[test]
fn color_matrix_keeps_gray_and_identity() {
    let m = ColorAdjust {
        hue_deg: 70.0,
        saturation: 0.4,
        brightness: 1.0,
        opacity: 1.0,
    }
    .matrix();
    assert!((m * Vec3::splat(0.5) - Vec3::splat(0.5)).length() < 1e-5);
    assert!(
        ColorAdjust::IDENTITY
            .matrix()
            .abs_diff_eq(Mat3::IDENTITY, 1e-6)
    );
}

#[test]
fn paste_adds_a_selected_layer_and_undo_removes_it() {
    let mut doc = Document::new(cloud(4), "base");
    let mut history = History::default();
    let select = SelectionChange::from_fn("t", &doc, |i, _| i < 2).unwrap();
    history.execute(&mut doc, Box::new(select));

    let copied = extract_world(&doc, &doc.selected_indices());
    let none = SelectionChange::from_fn("t", &doc, |_, _| false).unwrap();
    let paste = AddLayer::new("Paste", copied, Layer::new("Pasted"), true);
    history.execute(
        &mut doc,
        Box::new(Batch {
            name: "Paste".into(),
            commands: vec![Box::new(none), Box::new(paste)],
        }),
    );
    assert_eq!(doc.splats().len(), 6);
    assert_eq!(doc.layers().len(), 2);
    assert_eq!(doc.active_layer(), 1);
    assert_eq!(doc.selected_indices(), [4, 5]);
    assert_eq!(doc.splats().positions[5], [1.0, 0.0, 0.0]);

    history.undo(&mut doc);
    assert_eq!(doc.splats().len(), 4);
    assert_eq!(doc.layers().len(), 1);
    assert_eq!(doc.selected_indices(), [0, 1]);
}

#[test]
fn merge_bakes_transform_and_color_and_undoes_cleanly() {
    let mut doc = Document::new(cloud(2), "a");
    let mut b = Layer::new("b");
    b.transform.translation = Vec3::new(0.0, 5.0, 0.0);
    b.adjust.hue_deg = 40.0;
    b.adjust.opacity = 0.5;
    let add = AddLayer::new("Add", cloud(2), b, false);
    let mut history = History::default();
    history.execute(&mut doc, Box::new(add));
    let before = extract_world(&doc, &[0, 1, 2, 3]);

    let merge = MergeLayer::new(&doc, 1, 0).unwrap();
    history.execute(&mut doc, Box::new(merge));
    assert!(doc.layers()[1].removed);
    assert_eq!(doc.layer_of(), [0, 0, 0, 0]);
    // Merging must not change how anything looks.
    let after = extract_world(&doc, &[0, 1, 2, 3]);
    for i in 0..4 {
        let (p, q) = (
            Vec3::from(before.positions[i]),
            Vec3::from(after.positions[i]),
        );
        assert!((p - q).length() < 1e-5);
        let (c, d) = (Vec3::from(before.sh_dc[i]), Vec3::from(after.sh_dc[i]));
        assert!((c - d).length() < 1e-4, "{c} vs {d}");
        assert!((before.opacities[i] - after.opacities[i]).abs() < 1e-4);
    }

    history.undo(&mut doc);
    assert!(!doc.layers()[1].removed);
    // Undo applies the inverse bake: equal up to float rounding.
    let dc = Vec3::from(doc.splats().sh_dc[2]);
    assert!((dc - Vec3::new(0.3, -0.2, 0.5)).length() < 1e-5, "{dc}");
}

#[test]
fn hidden_and_removed_layers_are_not_selectable_or_exported() {
    let mut doc = Document::new(cloud(2), "a");
    let mut history = History::default();
    history.execute(
        &mut doc,
        Box::new(AddLayer::new("Add", cloud(3), Layer::new("b"), false)),
    );
    assert_eq!(flatten(&doc).len(), 5);
    let mut hidden = doc.layers()[1].clone();
    hidden.visible = false;
    let hide = SetLayer {
        name: "Hide".into(),
        index: 1,
        old: doc.layers()[1].clone(),
        new: hidden,
    };
    history.execute(&mut doc, Box::new(hide));
    assert_eq!(flatten(&doc).len(), 2);
    // In every layer: an edit selects in the active one only.
    let all = SelectionChange::from_fn("t", &doc, |_, _| true).unwrap();
    history.execute(&mut doc, Box::new(all));
    assert_eq!(doc.selected_indices(), [0, 1]);

    history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
    assert_eq!(doc.active_layer(), 1);
    assert_eq!(flatten(&doc).len(), 0);
}

/// Mesh formats get the exported scene; one that writes a flat mesh
/// (PLY) flattens it, which must give what `flatten_meshes` does.
#[test]
fn a_flattened_export_is_the_flattened_document() {
    use std::sync::Arc;

    use crate::mesh::{Material, Mesh, Primitive};
    let material = Arc::new(Material {
        base_color: [0.8, 0.5, 0.25, 1.0],
        ..Material::default()
    });
    let mut primitive = Primitive::new(
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ],
        None,
        vec![0, 1, 2, 2, 1, 3],
        material,
    );
    primitive.colors = Some(vec![
        [1.0, 0.5, 0.5, 1.0],
        [0.5, 1.0, 0.5, 0.8],
        [1.0; 4],
        [0.2; 4],
    ]);
    let mut scene = MeshScene::default();
    let mut parent = MeshNode::new("parent", None, Mat4::from_rotation_z(0.3));
    parent.tint = Mat3::from_diagonal(Vec3::new(1.0, 0.5, 0.8));
    scene.nodes.push(parent);
    let mut child = MeshNode::new("child", Some(0), Mat4::from_translation(Vec3::X));
    child.mesh = Some(Arc::new(Mesh::new("quad", vec![primitive])));
    scene.nodes.push(child);
    let mut layer = Layer::mesh("m", scene);
    layer.transform = Trs {
        translation: Vec3::new(1.0, 2.0, 3.0),
        rotation: glam::Quat::from_rotation_y(0.5),
        scale: Vec3::splat(2.0),
    };
    layer.adjust = ColorAdjust {
        hue_deg: 30.0,
        saturation: 0.6,
        brightness: 1.3,
        opacity: 0.7,
    };
    let doc = Document::with_layer(layer);

    let expected = flatten_meshes(&doc);
    let mut got = FlatMesh::default();
    export_meshes(&doc, Mat4::IDENTITY).flatten_into(Mat4::IDENTITY, Mat3::IDENTITY, 1.0, &mut got);
    assert_eq!(got.indices, expected.indices);
    let close = |a: &[[f32; 4]], b: &[[f32; 4]]| {
        a.iter()
            .flatten()
            .zip(b.iter().flatten())
            .all(|(x, y)| (x - y).abs() < 1e-5)
    };
    let to4 = |v: &[[f32; 3]]| {
        v.iter()
            .map(|p| [p[0], p[1], p[2], 0.0])
            .collect::<Vec<_>>()
    };
    assert!(close(&to4(&got.positions), &to4(&expected.positions)));
    assert!(close(&to4(&got.normals), &to4(&expected.normals)));
    assert!(
        close(&got.colors, &expected.colors),
        "{:?} vs {:?}",
        got.colors,
        expected.colors
    );
}

fn triangle_scene() -> MeshScene {
    use crate::mesh::{Material, Mesh, Primitive};
    let p = Primitive::new(
        vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        vec![0, 1, 2],
        std::sync::Arc::new(Material::default()),
    );
    MeshScene::single(Mesh::new("tri", vec![p]))
}

#[test]
fn layer_selections_combine_splats_and_faces_by_mode() {
    // Layers: 0 = 3 splats, 1 = 2 splats, 2 = a one-triangle mesh.
    let mut doc = Document::new(cloud(3), "a");
    let mut history = History::default();
    history.execute(
        &mut doc,
        Box::new(AddLayer::new("Add", cloud(2), Layer::new("b"), false)),
    );
    history.execute(
        &mut doc,
        Box::new(AddLayer::mesh("Import", Layer::mesh("m", triangle_scene()))),
    );
    let splats = |doc: &Document| -> Vec<usize> {
        (0..doc.splats().len())
            .filter(|&i| doc.is_selected(i))
            .collect()
    };
    // `history` is a parameter, not captured: a closure that captured it
    // would borrow it mutably for as long as the closure lives. The
    // layer is made active first, as the app does: the selection lies
    // in the active layer.
    let select = |history: &mut History, doc: &mut Document, layer, mode| {
        doc.set_active_layer(layer);
        let edit = Edit::Batch(vec![
            Edit::Select {
                splats: Splats::Layer(layer),
                mode,
            },
            Edit::SelectFaces {
                faces: Faces::Layer(layer),
                mode,
            },
        ]);
        let named = Named::new("t", edit, doc);
        history.apply(doc, named).expect("edit applies")
    };

    assert!(select(&mut history, &mut doc, 1, SelectionMode::Set));
    assert_eq!((splats(&doc), doc.selected_face_count()), (vec![3, 4], 0));
    // Set replaces faces and splats alike, also another layer's.
    assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
    assert_eq!(
        (splats(&doc), doc.selected_face_count()),
        (vec![0, 1, 2], 0)
    );
    assert!(select(&mut history, &mut doc, 2, SelectionMode::Set));
    assert_eq!((splats(&doc), doc.selected_face_count()), (vec![], 1));

    // Another layer than the active one's contents count as not named.
    doc.set_active_layer(0);
    let other = Edit::Select {
        splats: Splats::Layer(1),
        mode: SelectionMode::Add,
    };
    let other = Named::new("t", other, &doc);
    assert!(!history.apply(&mut doc, other).unwrap());

    // In the active layer, the modes combine as usual.
    assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
    assert!(!select(&mut history, &mut doc, 0, SelectionMode::Intersect));
    assert!(select(&mut history, &mut doc, 0, SelectionMode::Subtract));
    assert!(splats(&doc).is_empty());
    assert!(!select(&mut history, &mut doc, 0, SelectionMode::Subtract));

    // A hidden layer gets nothing; Set still clears the rest.
    assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
    doc.layer_mut(1).visible = false;
    assert!(select(&mut history, &mut doc, 1, SelectionMode::Set));
    assert!(splats(&doc).is_empty());
    assert!(!select(&mut history, &mut doc, 1, SelectionMode::Add));

    history.undo(&mut doc);
    assert_eq!(splats(&doc), vec![0, 1, 2]);
}

#[test]
fn mesh_layers_merge_with_mesh_layers_only() {
    let mut doc = Document::new(cloud(2), "splats");
    let mut history = History::default();
    let mut a = Layer::mesh("a", triangle_scene());
    a.transform.translation = Vec3::X;
    a.transform.scale = Vec3::splat(2.0);
    let b = Layer::mesh("b", triangle_scene());
    history.execute(&mut doc, Box::new(AddLayer::mesh("Import", a)));
    history.execute(&mut doc, Box::new(AddLayer::mesh("Import", b)));
    assert_eq!(doc.splats().len(), 2);
    assert_eq!(doc.layers().len(), 3);
    assert_eq!(doc.active_layer(), 2);
    assert!(MergeLayer::new(&doc, 1, 0).is_none());

    let before = doc.layers()[1]
        .mesh_scene()
        .unwrap()
        .bounds(doc.layer_matrix(1));
    let merge = MergeLayer::new(&doc, 1, 2).unwrap();
    history.execute(&mut doc, Box::new(merge));
    assert!(doc.layers()[1].removed);
    let merged = doc.layers()[2].mesh_scene().unwrap();
    assert_eq!(merged.nodes.len(), 2);
    // The moved node stays where it was.
    let moved = MeshScene {
        nodes: vec![merged.nodes[1].clone()],
    };
    assert_eq!(moved.bounds(doc.layer_matrix(2)), before);

    history.undo(&mut doc);
    assert_eq!(doc.layers()[2].mesh_scene().unwrap().nodes.len(), 1);
    assert!(!doc.layers()[1].removed);
    history.undo(&mut doc);
    history.undo(&mut doc);
    assert_eq!(doc.layers().len(), 1);
}
