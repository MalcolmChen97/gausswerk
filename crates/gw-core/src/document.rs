use crate::{SplatCloud, SplatState, Trs};

/// What a renderer needs to re-upload after edits.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Dirty {
    /// Per-splat state flags (selection, hidden, deleted, ...).
    pub state: bool,
    /// Splat data (positions, shapes, colors).
    pub splats: bool,
}

/// Everything that is edited and undone together: the splats, their editor
/// state and their placement in the world.
pub struct Document {
    /// Splat data in the cloud's own (local) space.
    pub splats: SplatCloud,
    /// One entry per splat in `splats`.
    pub state: Vec<SplatState>,
    /// Where the whole cloud sits in the world. Transforming the whole cloud only
    /// changes this, so it is instant and exactly undoable; it is baked into the
    /// data on export.
    pub transform: Trs,
    /// Set by commands; cleared by whoever mirrors the document (the renderer).
    pub dirty: Dirty,
    /// Incremented by [`crate::History`] on every change, so derived data (like
    /// the selection's center) can be cached until the document changes.
    pub revision: u64,
}

impl Document {
    pub fn new(splats: SplatCloud) -> Self {
        let state = vec![SplatState::default(); splats.len()];
        Self {
            splats,
            state,
            transform: Trs::IDENTITY,
            dirty: Dirty {
                state: true,
                splats: true,
            },
            revision: 0,
        }
    }

    pub fn selected_count(&self) -> usize {
        self.state.iter().filter(|s| s.is_selected()).count()
    }

    /// Number of splats not deleted.
    pub fn live_count(&self) -> usize {
        self.state.iter().filter(|s| !s.is_deleted()).count()
    }

    /// Indices of the selected splats.
    pub fn selected_indices(&self) -> Vec<u32> {
        (0..self.state.len() as u32)
            .filter(|&i| self.state[i as usize].is_selected())
            .collect()
    }

    /// Center of the selected splats' bounding box in world space, or `None`
    /// if nothing is selected.
    pub fn selection_center(&self) -> Option<glam::Vec3> {
        let (mut min, mut max) = (glam::Vec3::INFINITY, glam::Vec3::NEG_INFINITY);
        for (state, p) in self.state.iter().zip(&self.splats.positions) {
            if state.is_selected() {
                let p = glam::Vec3::from(*p);
                min = min.min(p);
                max = max.max(p);
            }
        }
        (min.x <= max.x).then(|| self.transform.matrix().transform_point3((min + max) * 0.5))
    }
}
