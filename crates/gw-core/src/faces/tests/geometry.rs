//! Edits that change geometry: deleting, splitting off, copying and moving faces.

use super::*;

#[test]
fn delete_and_split_off_keep_the_rest() {
    let mut doc = doc(vec![grid(4, 0.0), grid(2, 1.0)]);
    let h = &mut History::default();
    let key = doc.placed_primitives()[0].key;
    edit(h, &mut doc, select_only(key, vec![0xff]));
    let untouched = doc.layers()[0].mesh_scene().unwrap().nodes[1].mesh.clone();

    let split = Edit::SplitOffFaces {
        faces: Faces::Selected,
    };
    edit(h, &mut doc, split);
    let triangles =
        |doc: &Document, l: usize| doc.layers()[l].mesh_scene().unwrap().stats().triangles;
    assert_eq!(doc.layers().len(), 2);
    assert_eq!((triangles(&doc, 0), triangles(&doc, 1)), (24 + 8, 8));
    assert_eq!(doc.layers()[1].name, "mesh part");
    // The node without selected faces still shares its mesh.
    let rest = doc.layers()[0].mesh_scene().unwrap();
    assert!(Arc::ptr_eq(
        rest.nodes[1].mesh.as_ref().unwrap(),
        untouched.as_ref().unwrap()
    ));
    // The new faces start unselected.
    assert_eq!(doc.selected_face_count(), 0);

    // Undo brings the selection back with the faces.
    h.undo(&mut doc);
    assert_eq!(doc.selected_face_count(), 8);
    edit(h, &mut doc, set(Faces::Selected, StateChange::Delete));
    assert_eq!(doc.layers().len(), 1);
    assert_eq!(triangles(&doc, 0), 24 + 8);
}

#[test]
fn copied_faces_paste_as_a_selected_layer() {
    let mut doc = doc(vec![grid(4, 0.0), grid(2, 1.0), grid(2, 2.0)]);
    doc.layer_mut(0).transform.translation = Vec3::X;
    let h = &mut History::default();
    let keys: Vec<_> = doc.placed_primitives().iter().map(|p| p.key).collect();
    // 3 of the first grid's faces and 2 of the second's.
    let hits = FaceHits::from([(keys[0], vec![0b1011]), (keys[1], vec![0b110])]);
    edit(h, &mut doc, select(hits, SelectionMode::Set));
    let before = doc.layers()[0].clone();

    let copied = copy_selected_faces(&doc);
    assert_eq!(copied.len(), 1);
    let scene = copied[0].mesh_scene().unwrap();
    assert_eq!(scene.stats().triangles, 5);
    // Only the nodes with selected faces keep a mesh.
    assert!(scene.nodes[2].mesh.is_none());
    assert_eq!(copied[0].transform, before.transform);
    // The document is as it was.
    let layer = &doc.layers()[0];
    assert!(Arc::ptr_eq(
        layer.mesh_scene().unwrap().nodes[0].mesh.as_ref().unwrap(),
        before.mesh_scene().unwrap().nodes[0].mesh.as_ref().unwrap()
    ));

    // Pasted: deselect, add the layer with what it holds selected.
    let index = doc.layers().len();
    let paste = Edit::Batch(vec![
        Edit::deselect_all(),
        Edit::AddLayer {
            name: copied[0].name.clone(),
            content: crate::NewLayer::Mesh(scene.clone()),
            settings: crate::LayerChange::settings_of(&copied[0]),
            select: true,
        },
    ]);
    assert_eq!(crate::assert_edit_undoes(&mut doc, paste), Ok(true));
    assert_eq!(doc.layers().len(), 2);
    assert_eq!(doc.selected_face_count(), 5);
    assert!(
        doc.selected_faces()
            .iter()
            .all(|(p, _)| p.key.layer == index)
    );
}

#[test]
fn moving_faces_stretches_their_neighbours_and_keeps_the_selection() {
    use crate::primitive::{MeshDetail, Shape, to_mesh};
    use crate::transform::Trs;
    let cube = Shape::Box { size: Vec3::ONE }.triangles(MeshDetail::default());
    let cube = to_mesh(cube, Arc::new(Material::default()));
    let mut doc = doc(vec![cube]);
    // The layer is turned so its +Y (the box's top) points along world +Z.
    doc.layer_mut(0).transform = Trs {
        translation: Vec3::new(3.0, 0.0, 0.0),
        rotation: glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        scale: Vec3::ONE,
    };
    let key = doc.placed_primitives()[0].key;
    let h = &mut History::default();
    // The top face (+Y) is the third: triangles 4 and 5.
    let top = FaceHits::from([(key, vec![0b11_0000])]);
    edit(h, &mut doc, select(top, SelectionMode::Set));
    let (stats, _) = doc.target_stats().unwrap();
    assert_eq!(stats.count, 4);
    assert!(
        (stats.mean - Vec3::new(3.0, 0.0, 0.5)).length() < 1e-5,
        "{}",
        stats.mean
    );

    let up = Mat4::from_translation(Vec3::Z);
    edit(
        h,
        &mut doc,
        Edit::MoveSelection {
            delta: up,
            soft: None,
        },
    );
    let p = &doc.layers()[0].mesh_scene().unwrap().nodes[0]
        .mesh
        .as_ref()
        .unwrap()
        .primitives[0];
    // The top moved up one, the sides' top edges with it.
    assert_eq!((p.min.y, p.max.y), (-0.5, 1.5));
    assert_eq!(p.triangle_count(), 12);
    let side_tops = p
        .positions
        .iter()
        .zip(&p.normals)
        .filter(|(v, n)| v[1] > 1.0 && n[1].abs() < 1e-5)
        .count();
    assert_eq!(side_tops, 8);
    // Side faces stay flat and square to their plane.
    for (v, n) in p.positions.iter().zip(&p.normals) {
        if (v[0].abs() - 0.5).abs() < 1e-5 && n[0].abs() > 0.5 {
            assert!((Vec3::from(*n).abs() - Vec3::X).length() < 1e-5, "{n:?}");
        }
    }
    // Still selected, so it can be moved again.
    assert_eq!(doc.selected_face_count(), 2);
    let mean = doc.target_stats().unwrap().0.mean;
    assert!((mean - Vec3::new(3.0, 0.0, 1.5)).length() < 1e-5, "{mean}");

    h.undo(&mut doc);
    let (_, max) = doc.mesh_bounds(Some(0)).unwrap();
    assert!((max.z - 0.5).abs() < 1e-5, "{max}");
    assert_eq!(doc.selected_face_count(), 2);
}

#[test]
fn soft_moves_leave_other_layers_alone() {
    use crate::Layer;
    use crate::layer::AddLayer;
    use crate::soft::SoftField;
    use crate::transform::transform_command_soft;
    // Two ground grids, one per layer, lying on each other.
    let mut doc = doc(vec![grid(8, 0.0)]);
    let other = doc.layers()[0].mesh_scene().unwrap().clone();
    let h = &mut History::default();
    h.execute(
        &mut doc,
        Box::new(AddLayer::mesh("Import", Layer::mesh("other", other))),
    );
    doc.set_active_layer(0);
    let ground = doc.placed_primitives()[0].key;
    assert_eq!(ground.layer, 0);
    edit(h, &mut doc, select_only(ground, vec![0, 0b11 << 22, 0, 0]));

    let field = Arc::new(SoftField::around_selection(&doc, 1.2).unwrap());
    let preview = FaceMove::new(&doc, Some(Arc::clone(&field)));
    let up = Mat4::from_translation(Vec3::Z);
    assert!(preview.parts(up).iter().all(|p| p.key.layer == 0));
    let before = doc.layers()[1].clone();
    let command = transform_command_soft(&doc, up, "Move", Some(&field)).unwrap();
    crate::assert_undoes(&mut doc, command);
    assert_eq!(
        doc.layers()[1].mesh_scene(),
        before.mesh_scene(),
        "the other layer stays put"
    );
}

#[test]
fn soft_moves_bend_the_faces_around_the_selection() {
    use crate::soft::SoftField;
    use crate::transform::transform_command_soft;
    // A ground grid (8 × 8 quads over -1..1, z = 0) and a separate one
    // beside it (x from 2), both in one layer.
    let mut beside = grid(8, 0.0);
    beside.positions.iter_mut().for_each(|v| v[0] += 3.0);
    let mut doc = doc(vec![grid(8, 0.0), beside]);
    let [ground, other] = [0, 1].map(|i| doc.placed_primitives()[i].key);
    let h = &mut History::default();
    // Lock the ground's last row of quads (triangles 112..128), then
    // select its quad at column 3, row 3 (over -0.25..0): triangles 54, 55.
    let last_row = vec![0, 0, 0, 0xffff_0000];
    edit(h, &mut doc, select_only(ground, last_row));
    edit(h, &mut doc, set(Faces::Selected, StateChange::Lock));
    let quad = vec![0, 0b11 << 22, 0, 0];
    edit(h, &mut doc, select_only(ground, quad));

    let field = Arc::new(SoftField::around_selection(&doc, 1.2).unwrap());
    let up = Mat4::from_translation(Vec3::Z);
    let command = transform_command_soft(&doc, up, "Move", Some(&field)).unwrap();
    crate::assert_undoes(&mut doc, command);
    let primitives: Vec<&Primitive> = doc.layers()[0]
        .mesh_scene()
        .unwrap()
        .nodes
        .iter()
        .map(|n| &n.mesh.as_ref().unwrap().primitives[0])
        .collect();
    let z_at = |p: &Primitive, x: f32, y: f32| {
        let i = p
            .positions
            .iter()
            .position(|v| (v[0] - x).abs() < 1e-4 && (v[1] - y).abs() < 1e-4)
            .unwrap();
        p.positions[i][2]
    };
    let p = primitives[0];
    // The selected quad's corners move all the way, the ground around it
    // part way (less farther out), the locked row (y = 0.75..1) not.
    assert_eq!(z_at(p, -0.25, 0.0), 1.0);
    let (near, far) = (z_at(p, 0.25, 0.0), z_at(p, 0.5, 0.0));
    assert!(near < 1.0 && far < near && far > 0.0, "{near} {far}");
    assert_eq!(z_at(p, 0.0, 0.75), 0.0, "held by the locked row");
    assert_eq!(z_at(p, 0.0, 1.0), 0.0, "locked");
    // Bent faces get normals from their new shape: tilted away from the
    // raised quad.
    let i = p
        .positions
        .iter()
        .position(|v| (v[0] - 0.5).abs() < 1e-4 && v[1].abs() < 1e-4)
        .unwrap();
    assert!(p.normals[i][0] > 0.05, "{:?}", p.normals[i]);
    // The grid beside it is out of reach: kept as it was.
    assert_eq!(primitives[1].id, other.primitive);
    // Still selected, still locked.
    assert_eq!(doc.selected_face_count(), 2);
    assert_eq!(doc.face_counts().locked, 16);
}
