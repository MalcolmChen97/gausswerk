//! Selection: how a new hit set combines with the current selection, the
//! screen-space shapes tools select with, and the commands that change it.

use crate::{Command, Document, SplatState};

/// How a selection operation combines its hits with the current selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionMode {
    /// Replace the selection with the hits.
    #[default]
    Set,
    Add,
    Subtract,
    /// Keep only selected splats that were also hit.
    Intersect,
}

impl SelectionMode {
    pub const ALL: [SelectionMode; 4] = [Self::Set, Self::Add, Self::Subtract, Self::Intersect];

    pub fn label(self) -> &'static str {
        match self {
            Self::Set => "Set",
            Self::Add => "Add",
            Self::Subtract => "Subtract",
            Self::Intersect => "Intersect",
        }
    }

    /// New selection state of a splat that was `selected` and was `hit` or not.
    pub fn combine(self, selected: bool, hit: bool) -> bool {
        match self {
            Self::Set => hit,
            Self::Add => selected || hit,
            Self::Subtract => selected && !hit,
            Self::Intersect => selected && hit,
        }
    }
}

/// A selection shape in viewport pixels: origin at the top-left, y pointing down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SelectionShape {
    Rect {
        min: [f32; 2],
        max: [f32; 2],
    },
    /// All points within `radius` of the segment `a`–`b`: one step of a brush
    /// stroke, covering the path between two frames' mouse positions.
    Capsule {
        a: [f32; 2],
        b: [f32; 2],
        radius: f32,
    },
}

/// Which splats a selection command flips, stored as whichever is smaller:
/// a list of indices or a bitset over all splats.
enum Flips {
    Indices(Vec<u32>),
    Mask(Vec<u32>),
}

/// Changes the selection. Flipping is its own inverse, so apply and revert are
/// the same operation, and memory use is proportional to what changed.
pub struct SelectionChange {
    name: String,
    flips: Flips,
}

impl SelectionChange {
    /// Builds the change that gives each selectable splat `i` the selection
    /// `new_selected(i, currently_selected)`. Returns `None` if nothing changes.
    pub fn from_fn(
        name: impl Into<String>,
        doc: &Document,
        new_selected: impl Fn(usize, bool) -> bool,
    ) -> Option<Self> {
        let n = doc.state.len();
        let mut mask = vec![0u32; n.div_ceil(32)];
        let mut count = 0usize;
        for (i, state) in doc.state.iter().enumerate() {
            if !doc.is_selectable(i) {
                continue;
            }
            let selected = state.is_selected();
            if new_selected(i, selected) != selected {
                mask[i / 32] |= 1 << (i % 32);
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        // An index costs 32 bits, the mask 1 bit per splat.
        let flips = if count < n / 32 {
            Flips::Indices(iter_bits(&mask).map(|i| i as u32).collect())
        } else {
            Flips::Mask(mask)
        };
        Some(Self {
            name: name.into(),
            flips,
        })
    }

    /// Combines a hit bitset (bit `i % 32` of word `i / 32` set if splat `i` was
    /// hit) with the current selection using `mode`.
    pub fn from_hits(
        name: impl Into<String>,
        doc: &Document,
        hits: &[u32],
        mode: SelectionMode,
    ) -> Option<Self> {
        Self::from_fn(name, doc, |i, selected| {
            let hit = hits.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0);
            mode.combine(selected, hit)
        })
    }

    pub fn select_all(doc: &Document) -> Option<Self> {
        Self::from_fn("Select All", doc, |_, _| true)
    }

    pub fn select_none(doc: &Document) -> Option<Self> {
        Self::from_fn("Select None", doc, |_, _| false)
    }

    pub fn invert(doc: &Document) -> Option<Self> {
        Self::from_fn("Invert Selection", doc, |_, selected| !selected)
    }

    /// Number of splats whose selection this command flips.
    pub fn len(&self) -> usize {
        match &self.flips {
            Flips::Indices(indices) => indices.len(),
            Flips::Mask(mask) => mask.iter().map(|w| w.count_ones() as usize).sum(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn flip(&self, doc: &mut Document) {
        let flip = |state: &mut SplatState| state.0 ^= SplatState::SELECTED;
        match &self.flips {
            Flips::Indices(indices) => indices
                .iter()
                .for_each(|&i| flip(&mut doc.state[i as usize])),
            Flips::Mask(mask) => iter_bits(mask).for_each(|i| flip(&mut doc.state[i])),
        }
        doc.dirty.state = true;
    }
}

impl Command for SelectionChange {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.flip(doc);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.flip(doc);
    }
}

/// Marks the selected splats as deleted (and deselects them). Splats are only
/// removed for real on export, so this is cheap to undo.
pub struct DeleteSelected {
    indices: Vec<u32>,
}

impl DeleteSelected {
    /// Returns `None` if nothing is selected.
    pub fn new(doc: &Document) -> Option<Self> {
        let indices: Vec<u32> = doc
            .state
            .iter()
            .enumerate()
            .filter(|&(i, s)| doc.is_selected(i) && !s.is_deleted())
            .map(|(i, _)| i as u32)
            .collect();
        (!indices.is_empty()).then_some(Self { indices })
    }
}

impl Command for DeleteSelected {
    fn name(&self) -> &str {
        "Delete"
    }

    fn apply(&mut self, doc: &mut Document) {
        for &i in &self.indices {
            let state = &mut doc.state[i as usize];
            state.set(SplatState::DELETED, true);
            state.set(SplatState::SELECTED, false);
        }
        doc.dirty.state = true;
    }

    fn revert(&mut self, doc: &mut Document) {
        for &i in &self.indices {
            let state = &mut doc.state[i as usize];
            state.set(SplatState::DELETED, false);
            state.set(SplatState::SELECTED, true);
        }
        doc.dirty.state = true;
    }
}

/// Indices of the set bits in a bitset.
fn iter_bits(mask: &[u32]) -> impl Iterator<Item = usize> + '_ {
    mask.iter().enumerate().flat_map(|(w, &word)| {
        // Peel off the lowest set bit until none are left.
        std::iter::successors((word != 0).then_some(word), |&rest| {
            let rest = rest & (rest - 1);
            (rest != 0).then_some(rest)
        })
        .map(move |bits| w * 32 + bits.trailing_zeros() as usize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, SplatCloud};

    fn doc(n: usize) -> Document {
        let mut cloud = SplatCloud::with_capacity(n, 0);
        cloud.positions.resize(n, [0.0; 3]);
        Document::new(cloud, "test")
    }

    fn selected(doc: &Document) -> Vec<usize> {
        (0..doc.state.len())
            .filter(|&i| doc.state[i].is_selected())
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
            if let Some(cmd) = SelectionChange::from_hits("t", doc, &hits(idx, n), mode) {
                history.execute(doc, Box::new(cmd));
            }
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
        let all = SelectionChange::select_all(&doc).unwrap();
        assert!(matches!(all.flips, Flips::Mask(_)));
        assert_eq!(all.len(), 1000);
        history.execute(&mut doc, Box::new(all));
        assert_eq!(doc.selected_count(), 1000);
        let invert = SelectionChange::invert(&doc).unwrap();
        history.execute(&mut doc, Box::new(invert));
        assert_eq!(doc.selected_count(), 0);
        history.undo(&mut doc);
        assert_eq!(doc.selected_count(), 1000);
    }

    #[test]
    fn delete_and_unselectable_splats() {
        let mut doc = doc(10);
        let mut history = History::default();
        // Build each command before `execute`: its arguments are evaluated after
        // `&mut doc` is taken, so reading `doc` inside the call would not borrow-check.
        let select_all = SelectionChange::select_all(&doc).unwrap();
        history.execute(&mut doc, Box::new(select_all));
        let delete = DeleteSelected::new(&doc).unwrap();
        history.execute(&mut doc, Box::new(delete));
        assert_eq!(doc.live_count(), 0);
        assert_eq!(doc.selected_count(), 0);
        // Deleted splats can't be selected.
        assert!(SelectionChange::select_all(&doc).is_none());
        history.undo(&mut doc);
        assert_eq!((doc.live_count(), doc.selected_count()), (10, 10));
    }

    #[test]
    fn bit_iteration() {
        let mask = [0b1001, 0, 1 << 31];
        assert_eq!(iter_bits(&mask).collect::<Vec<_>>(), [0, 3, 95]);
    }
}
