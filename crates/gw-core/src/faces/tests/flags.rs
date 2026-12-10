//! Selecting, hiding and locking faces, with undo.

use super::*;

#[test]
fn modes_combine_and_undo() {
    let mut doc = doc(vec![grid(4, 0.0)]);
    let key = doc.placed_primitives()[0].key;
    let h = &mut History::default();
    let hits = |ts: &[usize]| {
        let mut words = vec![0u32; 1];
        for &t in ts {
            words[t / 32] |= 1 << (t % 32);
        }
        FaceHits::from([(key, words)])
    };
    edit(h, &mut doc, select(hits(&[1, 2]), SelectionMode::Set));
    edit(h, &mut doc, select(hits(&[2, 5]), SelectionMode::Add));
    assert_eq!(doc.selected_face_count(), 3);
    edit(h, &mut doc, select(hits(&[1]), SelectionMode::Subtract));
    let selected = doc.faces().selected.get(&key).unwrap();
    assert!(!selected.contains(1) && selected.contains(2) && selected.contains(5));
    // 32 triangles: inverting leaves no stray bits past the last.
    edit(h, &mut doc, invert());
    assert_eq!(doc.selected_face_count(), 30);
    edit(h, &mut doc, none());
    assert!(doc.faces().selected.get(&key).is_none());
    assert_eq!(h.edit(&mut doc, none()), Ok(false));
    h.undo(&mut doc);
    h.undo(&mut doc);
    assert_eq!(doc.selected_face_count(), 2);
    h.undo(&mut doc);
    assert_eq!(doc.selected_face_count(), 3);
}

#[test]
fn a_mesh_placed_twice_is_selected_in_each_place() {
    let mut doc = doc(vec![grid(2, 0.0)]);
    let LayerContent::Mesh(scene) = &mut doc.layer_mut(0).content else {
        unreachable!()
    };
    let mut twin = scene.nodes[0].clone();
    twin.local = Mat4::from_translation(Vec3::X * 3.0);
    scene.nodes.push(twin);
    let placed: Vec<_> = doc.placed_primitives().iter().map(|p| p.key).collect();
    assert_eq!(placed.len(), 2);
    edit(
        &mut History::default(),
        &mut doc,
        select_only(placed[1], vec![0b11]),
    );
    assert!(doc.faces().selected.get(&placed[0]).is_none());
    assert_eq!(doc.selected_face_count(), 2);
}

#[test]
fn hidden_and_locked_faces_cant_be_selected_and_survive_edits() {
    // A front grid (z = 1) over a back one, both 8 × 8 quads.
    let mut doc = doc(vec![grid(8, 0.0), grid(8, 1.0)]);
    let [back, front] = [0, 1].map(|i| doc.placed_primitives()[i].key);
    let h = &mut History::default();
    // Hide the front grid's left half (columns 0..4 of each row: the
    // first 8 triangles of every 16).
    let left = vec![0x00ff_00ff; 4];
    edit(h, &mut doc, select_only(front, left));
    edit(h, &mut doc, set(Faces::Selected, StateChange::Hide));
    let counts = doc.face_counts();
    assert_eq!((counts.selected, counts.hidden), (0, 64));
    // What's drawn: the other half.
    let shown = doc.drawn_faces();
    assert_eq!((shown.len(), shown[0].indices.len()), (1, 64 * 3));
    assert_eq!(doc.scene_as_shown(0).unwrap().stats().triangles, 128 + 64);

    // Select All leaves them out.
    edit(h, &mut doc, all());
    assert_eq!(doc.selected_face_count(), 128 + 64);
    // Lock the back grid's selected faces.
    edit(h, &mut doc, select_only(back, vec![0xf, 0, 0, 0]));
    edit(h, &mut doc, set(Faces::Selected, StateChange::Lock));
    assert_eq!(doc.face_counts().locked, 4);
    edit(h, &mut doc, invert());
    assert_eq!(doc.selected_face_count(), 128 - 4 + 64);

    // Strokes don't hit them; hidden faces don't hide what's behind.
    let left_half = SelectionShape::Rect {
        min: [0.0, 0.0],
        max: [50.0, 100.0],
    };
    let mut s = stroke(&doc);
    s.step(&doc, &left_half, DepthLimit::SURFACE, true);
    let hits = s.hits();
    assert!(!hits.contains_key(&front), "{hits:?}");
    assert!(hits[&back].iter().map(|w| w.count_ones()).sum::<u32>() > 0);
    let mut s = stroke(&doc);
    s.step(&doc, &left_half, DepthLimit::Off, true);
    assert!(!s.hits().contains_key(&front));
    assert_eq!(s.hits()[&back][0] & 0xf, 0);

    // Deleting selected faces keeps the rest's hidden and locked ones.
    edit(h, &mut doc, select_only(front, vec![0xff00_ff00; 4]));
    edit(h, &mut doc, set(Faces::Selected, StateChange::Delete));
    let counts = doc.face_counts();
    assert_eq!((counts.hidden, counts.locked), (64, 4));
    assert_eq!(
        doc.layers()[0].mesh_scene().unwrap().stats().triangles,
        128 + 64
    );
    h.undo(&mut doc);
    assert_eq!(doc.face_counts().selected, 64);

    edit(h, &mut doc, set(Faces::All, StateChange::Unhide));
    edit(h, &mut doc, set(Faces::All, StateChange::Unlock));
    let counts = doc.face_counts();
    assert_eq!((counts.hidden, counts.locked), (0, 0));
    assert!(doc.drawn_faces().is_empty());
    h.undo(&mut doc);
    h.undo(&mut doc);
    assert_eq!(doc.face_counts().hidden, 64);
}

fn all() -> Edit {
    Edit::SelectFaces {
        faces: Faces::All,
        mode: SelectionMode::Set,
    }
}

fn none() -> Edit {
    Edit::SelectFaces {
        faces: Faces::All,
        mode: SelectionMode::Subtract,
    }
}

/// Selects the faces that aren't selected, and only those.
fn invert() -> Edit {
    Edit::SelectFaces {
        faces: Faces::Unselected,
        mode: SelectionMode::Set,
    }
}
