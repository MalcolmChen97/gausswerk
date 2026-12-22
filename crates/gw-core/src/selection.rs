//! Selection: how a new hit set combines with the current selection, the
//! screen-space shapes tools select with, and the commands that change it.

use std::sync::Arc;

use rayon::prelude::*;

use crate::attributes::AttributeFilter;
use crate::{Command, DirtyChunks, Document, Snapshot, SplatState};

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
pub(crate) struct SelectionChange {
    name: String,
    flips: Flips,
}

impl SelectionChange {
    /// Builds the change that gives each selectable splat `i` the selection
    /// `new_selected(i, currently_selected)`. Returns `None` if nothing changes.
    pub(crate) fn from_fn(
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
mod tests;
