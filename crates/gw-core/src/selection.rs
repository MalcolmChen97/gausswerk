//! Selection: how a new hit set combines with the current selection, the
//! screen-space shapes tools select with, and the commands that change it.

use std::sync::Arc;

use rayon::prelude::*;

use crate::attributes::AttributeFilter;
use crate::{Command, DirtyChunks, Document, Snapshot, SplatState, StateFlags};

/// Which splats under a selection shape can be hit, by their distance from
/// the camera, so a selection doesn't reach through to what's behind.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum DepthLimit {
    /// Everything under the shape, however deep.
    #[default]
    Off,
    /// Only splats on or in front of the surface seen at their pixel (the
    /// nearest fairly opaque splat), up to `tolerance` × its distance behind
    /// it. The brush becomes a ball on that surface: it hits splats within
    /// its radius of the surface point under the cursor.
    Surface { tolerance: f32 },
    /// Only splats between these view depths (distance along the view
    /// direction, in world units).
    Range { near: f32, far: f32 },
}

impl DepthLimit {
    pub const SURFACE: Self = Self::Surface { tolerance: 0.05 };

    pub fn label(&self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Surface { .. } => "Surface",
            Self::Range { .. } => "Range",
        }
    }
}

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

    /// [`SelectionMode::combine`] for 32 bits at once.
    pub fn combine_bits(self, selected: u32, hit: u32) -> u32 {
        match self {
            Self::Set => hit,
            Self::Add => selected | hit,
            Self::Subtract => selected & !hit,
            Self::Intersect => selected & hit,
        }
    }
}

/// What a selection hits: a shape in viewport pixels (origin at the
/// top-left, y pointing down), or splats by their attributes or a rule of
/// one's own.
///
/// Cloning is cheap: a lasso's points and a filter are shared (`Arc`), not copied.
#[derive(Clone, Debug, PartialEq)]
pub enum SelectionShape {
    /// Every selectable splat that passes the filter, wherever it is: the
    /// view, "whole Gaussian" and the depth limit don't matter.
    Attributes(Arc<AttributeFilter>),
    /// Every selectable splat a [`ShaderFilter`] keeps, wherever it is,
    /// like [`SelectionShape::Attributes`]. Splats only: faces aren't hit.
    Shader(Arc<ShaderFilter>),
    /// The inside of a closed polygon (even-odd rule), e.g. a freehand lasso.
    Lasso(Arc<[[f32; 2]]>),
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
    /// A click: the one splat seen most at pixel `at` (or, in the rings
    /// view, the nearest whose ring is around it), and the mesh face seen
    /// there. `behind` skips that many splats before it, in the same order
    /// (clicking again at the same spot takes the next one back); faces are
    /// only hit with `behind` 0. "Whole Gaussian" and a Surface depth limit
    /// don't matter; a Range limit does.
    Click {
        at: [f32; 2],
        behind: u32,
    },
}

/// A per-splat rule written in WGSL and run on the GPU, for plugins: its
/// `source` defines `fn keep(i: u32) -> bool`, given the helpers of
/// `gw-render`'s filter prelude (`splat_position(i)`, `splat_color(i)`,
/// `splat_opacity(i)`, `param(k)`, ...; see `docs/plugins.md`). Kept splats
/// are the hits. A source that doesn't compile hits nothing, and the
/// renderer reports why.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderFilter {
    pub source: Arc<str>,
    /// Up to [`ShaderFilter::MAX_PARAMS`] values, `param(k)` in the shader:
    /// changing these doesn't compile the shader again, changing `source`
    /// does (once per distinct source).
    pub params: Vec<[f32; 4]>,
}

impl ShaderFilter {
    pub const MAX_PARAMS: usize = 16;
}

/// A per-splat value written in WGSL and worked out on the GPU, for
/// plugins: like a [`ShaderFilter`], but its `source` defines
/// `fn value(i: u32) -> f32`, with the same helpers. The answer is a value
/// per splat, NaN for those a filter wouldn't be asked about (hidden,
/// locked, deleted, cropped away or in a hidden layer).
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderValues {
    pub source: Arc<str>,
    /// Up to [`ShaderFilter::MAX_PARAMS`] values, `param(k)` in the shader.
    pub params: Vec<[f32; 4]>,
}

/// How splats are drawn, written in WGSL by a plugin: like a
/// [`ShaderFilter`], but its `source` defines `fn color(i: u32) -> vec4<f32>`
/// with the same helpers. `rgb` is a color (0–1, sRGB-encoded like
/// `splat_color`), `a` how much of it replaces the splat's own (0 keeps it,
/// 1 replaces it). Every drawn splat is asked; selected ones stay tinted.
/// Only the drawing changes, not the document.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderColors {
    pub source: Arc<str>,
    /// Up to [`ShaderFilter::MAX_PARAMS`] values, `param(k)` in the shader.
    pub params: Vec<[f32; 4]>,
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
        doc: &Snapshot,
        new_selected: impl Fn(usize, bool) -> bool + Sync,
    ) -> Option<Self> {
        let n = doc.states().len();
        let mut mask = vec![0u32; n.div_ceil(32)];
        // In parallel, a run of whole 32-splat words each.
        const WORDS: usize = 2048;
        let count: usize = mask
            .par_chunks_mut(WORDS)
            .enumerate()
            .map(|(c, words)| {
                let mut count = 0;
                for (k, word) in words.iter_mut().enumerate() {
                    let first = (c * WORDS + k) * 32;
                    for i in first..(first + 32).min(n) {
                        if !doc.is_selectable(i) {
                            continue;
                        }
                        let selected = doc.states()[i].is_selected();
                        if new_selected(i, selected) != selected {
                            *word |= 1 << (i % 32);
                            count += 1;
                        }
                    }
                }
                count
            })
            .sum();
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
        let flip = |state: &mut SplatState| state.toggle(SplatState::SELECTED);
        match &self.flips {
            Flips::Indices(indices) => {
                let states = doc.edit_states(indices);
                indices.iter().for_each(|&i| flip(&mut states[i as usize]));
            }
            Flips::Mask(mask) => {
                // A chunk is a whole number of 32-splat words.
                let mut touched = DirtyChunks::default();
                for (w, _) in mask.iter().enumerate().filter(|&(_, &word)| word != 0) {
                    touched.mark(w * 32);
                }
                // In parallel, 32 splats a mask word.
                const WORDS: usize = 2048;
                doc.edit_states(touched)
                    .par_chunks_mut(WORDS * 32)
                    .zip(mask.par_chunks(WORDS))
                    .for_each(|(states, words)| {
                        iter_bits(words).for_each(|i| flip(&mut states[i]));
                    });
            }
        }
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

/// Sets a state flag on the selected splats and deselects them: delete, hide
/// or lock. Deleted splats are only removed for real on export, so all three
/// are cheap to undo.
pub struct FlagSelected {
    name: &'static str,
    flag: StateFlags,
    indices: Vec<u32>,
    /// Whether the splats were selected (and are again after undo).
    selected: bool,
}

impl FlagSelected {
    /// Returns `None` if nothing is selected.
    pub fn new(name: &'static str, doc: &Document, flag: StateFlags) -> Option<Self> {
        Self::matching(name, doc, flag, true)
    }

    /// For the selectable splats whose selection is `selected`.
    fn matching(
        name: &'static str,
        doc: &Document,
        flag: StateFlags,
        selected: bool,
    ) -> Option<Self> {
        let indices = doc
            .indices_where(|i| doc.is_selectable(i) && doc.states()[i].is_selected() == selected);
        (!indices.is_empty()).then_some(Self {
            name,
            flag,
            indices,
            selected,
        })
    }

    /// Hides every selectable splat that isn't selected.
    pub fn hide_unselected(doc: &Document) -> Option<Self> {
        Self::matching("Hide Unselected", doc, SplatState::HIDDEN, false)
    }

    pub fn delete(doc: &Document) -> Option<Self> {
        Self::new("Delete", doc, SplatState::DELETED)
    }

    /// Hidden splats are neither drawn nor selectable until unhidden.
    pub fn hide(doc: &Document) -> Option<Self> {
        Self::new("Hide", doc, SplatState::HIDDEN)
    }

    /// Locked splats are drawn but can't be selected (so not edited either).
    pub fn lock(doc: &Document) -> Option<Self> {
        Self::new("Lock", doc, SplatState::LOCKED)
    }

    fn set(&self, doc: &mut Document, on: bool) {
        let states = doc.edit_states(&self.indices);
        for &i in &self.indices {
            let state = &mut states[i as usize];
            state.set(self.flag, on);
            if self.selected {
                state.set(SplatState::SELECTED, !on);
            }
        }
    }
}

impl Command for FlagSelected {
    fn name(&self) -> &str {
        self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.set(doc, true);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.set(doc, false);
    }
}

/// Clears a state flag on every splat that has it: unhide or unlock all.
/// Deleted splats keep their flags (they stay deleted either way).
pub struct ClearFlag {
    name: &'static str,
    flag: StateFlags,
    indices: Vec<u32>,
}

impl ClearFlag {
    /// Returns `None` if no splat has `flag`.
    pub fn new(name: &'static str, doc: &Document, flag: StateFlags) -> Option<Self> {
        let indices =
            doc.indices_where(|i| doc.states()[i].has(flag) && !doc.states()[i].is_deleted());
        (!indices.is_empty()).then_some(Self {
            name,
            flag,
            indices,
        })
    }

    pub fn unhide_all(doc: &Document) -> Option<Self> {
        Self::new("Unhide All", doc, SplatState::HIDDEN)
    }

    pub fn unlock_all(doc: &Document) -> Option<Self> {
        Self::new("Unlock All", doc, SplatState::LOCKED)
    }

    fn set(&self, doc: &mut Document, on: bool) {
        doc.set_flags(&self.indices, self.flag, on);
    }
}

impl Command for ClearFlag {
    fn name(&self) -> &str {
        self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.set(doc, false);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.set(doc, true);
    }
}

/// The first and last pixel (column, row) of a region.
pub type PixelBounds = ([u32; 2], [u32; 2]);

/// The pixels of a `w` × `h` image whose centers are inside the closed
/// polygon `points` (even-odd rule): 1 inside, 0 outside, row by row. Also
/// the first and last pixel (column, row) of their bounds, if any is inside.
pub fn rasterize_polygon(points: &[[f32; 2]], w: u32, h: u32) -> (Vec<u8>, Option<PixelBounds>) {
    let mut mask = vec![0u8; (w * h) as usize];
    let (mut min, mut max) = ([u32::MAX; 2], [0u32; 2]);
    let mut crossings = Vec::new();
    for y in 0..h {
        let cy = y as f32 + 0.5;
        crossings.clear();
        // Where each edge crosses the row's center line; half-open in y, so a
        // vertex on the line counts once.
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            if (a[1] <= cy) != (b[1] <= cy) {
                let t = (cy - a[1]) / (b[1] - a[1]);
                crossings.push(a[0] + t * (b[0] - a[0]));
            }
        }
        crossings.sort_by(f32::total_cmp);
        for &[lo, hi] in crossings.as_chunks::<2>().0 {
            // Pixels whose center x + 0.5 lies in [lo, hi).
            let x0 = ((lo - 0.5).ceil().max(0.0) as u32).min(w);
            let x1 = ((hi - 0.5).ceil().max(0.0) as u32).min(w);
            if x0 >= x1 {
                continue;
            }
            let row = (y * w) as usize;
            mask[row + x0 as usize..row + x1 as usize].fill(1);
            min = [min[0].min(x0), min[1].min(y)];
            max = [max[0].max(x1 - 1), max[1].max(y)];
        }
    }
    let bounds = (min[0] != u32::MAX).then_some((min, max));
    (mask, bounds)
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
        let delete = FlagSelected::delete(&doc).unwrap();
        history.execute(&mut doc, Box::new(delete));
        assert_eq!(doc.live_count(), 0);
        assert_eq!(doc.selected_count(), 0);
        // Deleted splats can't be selected.
        assert!(SelectionChange::select_all(&doc).is_none());
        history.undo(&mut doc);
        assert_eq!((doc.live_count(), doc.selected_count()), (10, 10));
    }

    /// Builds a command from the document, then runs it. (Building it inside
    /// the `execute` call would read `doc` while it is mutably borrowed.)
    fn run<C: Command + 'static>(
        history: &mut History,
        doc: &mut Document,
        make: impl FnOnce(&Document) -> Option<C>,
    ) {
        let command = make(doc).expect("command applies");
        history.execute(doc, Box::new(command));
    }

    fn pick(indices: &[usize]) -> impl FnOnce(&Document) -> Option<SelectionChange> {
        move |doc| {
            let n = doc.states().len();
            SelectionChange::from_hits("Pick", doc, &hits(indices, n), SelectionMode::Set)
        }
    }

    #[test]
    fn hide_lock_and_clear() {
        let mut doc = doc(10);
        let h = &mut History::default();
        run(h, &mut doc, pick(&[1, 2]));
        run(h, &mut doc, FlagSelected::hide);
        run(h, &mut doc, pick(&[3]));
        run(h, &mut doc, FlagSelected::lock);
        assert_eq!(doc.state_counts().hidden, 2);
        assert_eq!(doc.state_counts().locked, 1);
        assert_eq!(doc.selected_count(), 0);

        // Hidden and locked splats stay out of selections, but are still live.
        run(h, &mut doc, SelectionChange::select_all);
        assert_eq!(doc.selected_count(), 7);
        assert_eq!(doc.live_count(), 10);
        // So they aren't deleted with the rest.
        run(h, &mut doc, FlagSelected::delete);
        assert_eq!(doc.live_count(), 3);
        let expected = crate::StateCounts {
            selected: 0,
            deleted: 7,
            hidden: 2,
            locked: 1,
        };
        assert_eq!(doc.state_counts(), expected);

        run(h, &mut doc, ClearFlag::unhide_all);
        run(h, &mut doc, ClearFlag::unlock_all);
        assert!(ClearFlag::unhide_all(&doc).is_none());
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
        run(h, &mut doc, pick(&[1, 2]));
        run(h, &mut doc, FlagSelected::hide_unselected);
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
        run(h, &mut doc, pick(&[5, 7 * C + 3]));
        assert_eq!(doc.dirty().state.ranges(n), [0..C, 7 * C..8 * C]);
        assert!(doc.dirty().splats.is_empty());
        doc.take_dirty();
        run(h, &mut doc, FlagSelected::hide);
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
}
