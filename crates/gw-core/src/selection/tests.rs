use super::*;
use crate::{Edit, History, SplatCloud, Splats, StateChange};

fn doc(n: usize) -> Document {
    let mut cloud = SplatCloud::with_capacity(n, 0);
    cloud.positions.resize(n, [0.0; 3]);
    Document::new(cloud, "test")
}

fn selected(doc: &Document) -> Vec<usize> {
    (0..doc.states().len())
        .filter(|&i| doc.states()[i].is_selected())
        .collect()
}

fn hits(indices: &[usize], n: usize) -> Vec<u32> {
    let mut mask = vec![0u32; n.div_ceil(32)];
    for &i in indices {
        mask[i / 32] |= 1 << (i % 32);
    }
    mask
}

#[test]
fn modes_combine_with_current_selection() {
    let n = 100;
    let mut doc = doc(n);
    let mut history = History::default();
    let apply = |doc: &mut Document, history: &mut History, idx: &[usize], mode| {
        let splats = Splats::Mask(hits(idx, n));
        edit(history, doc, Edit::Select { splats, mode });
    };

    apply(&mut doc, &mut history, &[1, 2, 3], SelectionMode::Set);
    assert_eq!(selected(&doc), [1, 2, 3]);
    apply(&mut doc, &mut history, &[3, 70], SelectionMode::Add);
    assert_eq!(selected(&doc), [1, 2, 3, 70]);
    apply(&mut doc, &mut history, &[2, 99], SelectionMode::Subtract);
    assert_eq!(selected(&doc), [1, 3, 70]);
    apply(
        &mut doc,
        &mut history,
        &[3, 70, 5],
        SelectionMode::Intersect,
    );
    assert_eq!(selected(&doc), [3, 70]);
    apply(&mut doc, &mut history, &[50], SelectionMode::Set);
    assert_eq!(selected(&doc), [50]);

    // Undo walks back through every step; redo replays them.
    let expected = [
        vec![3, 70],
        vec![1, 3, 70],
        vec![1, 2, 3, 70],
        vec![1, 2, 3],
        vec![],
    ];
    for e in &expected {
        assert!(history.undo(&mut doc));
        assert_eq!(&selected(&doc), e);
    }
    assert!(!history.undo(&mut doc));
    for _ in 0..5 {
        assert!(history.redo(&mut doc));
    }
    assert_eq!(selected(&doc), [50]);
}

#[test]
fn dense_changes_use_a_mask_and_still_round_trip() {
    let mut doc = doc(1000);
    let mut history = History::default();
    let all = SelectionChange::from_fn("t", &doc, |_, _| true).unwrap();
    let Flips::Mask(mask) = &all.flips else {
        panic!("indices for every splat");
    };
    assert_eq!(mask.iter().map(|w| w.count_ones()).sum::<u32>(), 1000);
    history.execute(&mut doc, Box::new(all));
    assert_eq!(doc.selected_count(), 1000);
    let invert = SelectionChange::from_fn("t", &doc, |_, selected| !selected).unwrap();
    history.execute(&mut doc, Box::new(invert));
    assert_eq!(doc.selected_count(), 0);
    history.undo(&mut doc);
    assert_eq!(doc.selected_count(), 1000);
}

#[test]
fn delete_and_unselectable_splats() {
    let mut doc = doc(10);
    let mut history = History::default();
    assert!(edit(&mut history, &mut doc, select_all()));
    set_states(&mut history, &mut doc, StateChange::Delete);
    assert_eq!(doc.live_count(), 0);
    assert_eq!(doc.selected_count(), 0);
    // Deleted splats can't be selected.
    assert!(!edit(&mut history, &mut doc, select_all()));
    history.undo(&mut doc);
    assert_eq!((doc.live_count(), doc.selected_count()), (10, 10));
}

/// Applies `edit` through `history`; whether it changed something.
fn edit(history: &mut History, doc: &mut Document, edit: Edit) -> bool {
    history.edit(doc, edit).expect("edit applies")
}

fn select_all() -> Edit {
    Edit::Select {
        splats: Splats::All,
        mode: SelectionMode::Set,
    }
}

/// `change` on the selected splats.
fn set_states(history: &mut History, doc: &mut Document, change: StateChange) {
    let edit_ = Edit::SetStates {
        splats: Splats::Selected,
        change,
    };
    assert!(edit(history, doc, edit_), "something changes");
}

/// `change` on every splat.
fn all(change: StateChange) -> Edit {
    Edit::SetStates {
        splats: Splats::All,
        change,
    }
}

/// Selects the splats at `indices`, which changes the selection.
fn pick(history: &mut History, doc: &mut Document, indices: &[usize]) {
    let splats = Splats::Mask(hits(indices, doc.states().len()));
    let select = Edit::Select {
        splats,
        mode: SelectionMode::Set,
    };
    assert!(edit(history, doc, select), "something changes");
}

#[test]
fn hide_lock_and_clear() {
    let mut doc = doc(10);
    let h = &mut History::default();
    pick(h, &mut doc, &[1, 2]);
    set_states(h, &mut doc, StateChange::Hide);
    pick(h, &mut doc, &[3]);
    set_states(h, &mut doc, StateChange::Lock);
    assert_eq!(doc.state_counts().hidden, 2);
    assert_eq!(doc.state_counts().locked, 1);
    assert_eq!(doc.selected_count(), 0);

    // Hidden and locked splats stay out of selections, but are still live.
    assert!(edit(h, &mut doc, select_all()));
    assert_eq!(doc.selected_count(), 7);
    assert_eq!(doc.live_count(), 10);
    // So they aren't deleted with the rest.
    set_states(h, &mut doc, StateChange::Delete);
    assert_eq!(doc.live_count(), 3);
    let expected = crate::StateCounts {
        selected: 0,
        deleted: 7,
        hidden: 2,
        locked: 1,
    };
    assert_eq!(doc.state_counts(), expected);

    assert!(edit(h, &mut doc, all(StateChange::Unhide)));
    assert!(edit(h, &mut doc, all(StateChange::Unlock)));
    assert!(!edit(h, &mut doc, all(StateChange::Unhide)));
    assert_eq!(doc.state_counts().hidden, 0);
    // Unhidden splats come back unselected.
    assert_eq!(doc.selected_count(), 0);
    assert!(doc.is_selectable(1) && doc.is_selectable(3));

    h.undo(&mut doc);
    h.undo(&mut doc);
    assert_eq!(doc.state_counts().hidden, 2);
    assert_eq!(doc.state_counts().locked, 1);
}

#[test]
fn hide_unselected_keeps_the_selection() {
    let mut doc = doc(10);
    let h = &mut History::default();
    pick(h, &mut doc, &[1, 2]);
    let hide = Edit::SetStates {
        splats: Splats::Unselected,
        change: StateChange::Hide,
    };
    assert!(edit(h, &mut doc, hide));
    assert_eq!(doc.state_counts().hidden, 8);
    assert_eq!(selected(&doc), [1, 2]);
    h.undo(&mut doc);
    assert_eq!(doc.state_counts().hidden, 0);
    // Undo doesn't select what was hidden.
    assert_eq!(selected(&doc), [1, 2]);
}

#[test]
fn edits_mark_only_the_chunks_they_touch() {
    const C: usize = crate::DirtyChunks::CHUNK;
    let n = 10 * C;
    let mut doc = doc(n);
    doc.take_dirty();
    let h = &mut History::default();
    pick(h, &mut doc, &[5, 7 * C + 3]);
    assert_eq!(doc.dirty().state.ranges(n), [0..C, 7 * C..8 * C]);
    assert!(doc.dirty().splats.is_empty());
    doc.take_dirty();
    set_states(h, &mut doc, StateChange::Hide);
    assert_eq!(doc.dirty().state.ranges(n), [0..C, 7 * C..8 * C]);
}

#[test]
fn rasterizes_polygons_by_pixel_centers() {
    // Pixels with centers inside [2, 6) × [1, 4).
    let square = [[2.0, 1.0], [6.0, 1.0], [6.0, 4.0], [2.0, 4.0]];
    let (mask, bounds) = rasterize_polygon(&square, 8, 6);
    assert_eq!(bounds, Some(([2, 1], [5, 3])));
    assert_eq!(mask.iter().filter(|&&m| m == 1).count(), 4 * 3);
    assert_eq!((mask[2 * 8 + 2], mask[2 * 8 + 6]), (1, 0));

    // A bow tie: by the even-odd rule, the two triangles left and right
    // of the crossing are inside, the ones above and below aren't.
    let bow = [[0.0, 0.0], [8.0, 8.0], [8.0, 0.0], [0.0, 8.0]];
    let (mask, _) = rasterize_polygon(&bow, 8, 8);
    assert_eq!(&mask[3 * 8..4 * 8], &[1, 1, 1, 0, 1, 1, 1, 1]);
    assert_eq!(mask[4], 0);

    // Too small to hold a pixel center.
    let (_, bounds) = rasterize_polygon(&[[0.1, 0.1], [0.4, 0.1], [0.4, 0.4]], 4, 4);
    assert_eq!(bounds, None);
}

#[test]
fn bit_iteration() {
    let mask = [0b1001, 0, 1 << 31];
    assert_eq!(iter_bits(&mask).collect::<Vec<_>>(), [0, 3, 95]);
}
