//! A paint stroke editing the splats as it goes ([`SelectionStep::live`]):
//! each update weighs the splats hit so far against the stroke so far, and
//! sets those whose weight rose to what painting their values from before
//! the stroke gives. Painting from those values, rather than over the last
//! update's result, gives what one edit at the stroke's end would.
//!
//! A splat's weight is the largest falloff over the stroke's segments, so
//! it only grows: an update measures the splats it has seen against the
//! segments added since alone, and only new ones against the whole stroke
//! (a splat's hit can come back after the segments that reached it).
//!
//! This runs on the CPU, although per-splat work belongs on the GPU: it
//! visits only the splats under the brush, on every thread, and its edits
//! go through the document, which the renderer then mirrors.
//!
//! [`SelectionStep::live`]: gw_plugin_api::SelectionStep::live

use glam::{Mat4, Vec2};
use gw_core::paint::{LayerLook, Paint, layer_looks};
use gw_core::{Document, Edit, SplatValues};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

use crate::{Brush, PaintStroke};

/// The slot of a splat not hit yet.
const UNSEEN: u32 = u32::MAX;

/// The splats a stroke has hit so far, with their values from before it,
/// a list per value (a slot per splat).
#[derive(Default)]
pub(crate) struct Painting {
    /// Each splat's slot, [`UNSEEN`] for one not hit yet.
    slots: Vec<u32>,
    indices: Vec<u32>,
    /// Where it is on screen, in viewport pixels (NaN behind the camera).
    px: Vec<Vec2>,
    /// How much paint it gets so far, 0..1.
    weights: Vec<f32>,
    sh_dc: Vec<[f32; 3]>,
    opacities: Vec<f32>,
    /// Its view-dependent coefficients, the document's count each.
    sh_rest: Vec<f32>,
    /// How many of the stroke's segments the weights take in.
    segments: usize,
    looks: Vec<LayerLook>,
}

impl Painting {
    /// Takes in the stroke's hits so far (a bit per splat, as
    /// `Tool::receive_hits` has them) and its segments so far: the slots of
    /// the splats whose weight rose.
    pub(crate) fn update(
        &mut self,
        stroke: &PaintStroke,
        hits: &[u32],
        doc: &Document,
    ) -> Vec<u32> {
        // Words of hits per task: enough splats to be worth a thread.
        const WORDS: usize = 1024;
        if self.slots.is_empty() {
            self.slots = vec![UNSEEN; doc.splats().len()];
            self.looks = layer_looks(doc);
        }
        let segments: Vec<(Vec2, Vec2)> = stroke.segments().collect();
        let added = segments[self.segments.min(segments.len())..].to_vec();
        let (whole, added) = (stroke.brush_of(segments), stroke.brush_of(added));
        let matrices: Vec<Mat4> = (0..doc.layers().len())
            .map(|l| doc.layer_matrix(l))
            .collect();
        let this = &*self;
        let visit = |(chunk, words): (usize, &[u32])| {
            let (mut raised, mut fresh) = (Vec::new(), Vec::new());
            for (k, &word) in words.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = (chunk * WORDS + k) * 32 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    match this.slots.get(i) {
                        None => {}
                        Some(&UNSEEN) => {
                            if !doc.is_selectable(i)
                                || (stroke.masked && !doc.states()[i].is_selected())
                            {
                                continue;
                            }
                            let m = &matrices[doc.layer_of()[i] as usize];
                            let p = m.transform_point3(doc.splats().positions[i].into());
                            let px = stroke.to_px(p).unwrap_or(Vec2::NAN);
                            fresh.push((i as u32, px, whole.weight_at(px)));
                        }
                        Some(&slot) => {
                            let w = added.weight_at(this.px[slot as usize]);
                            if w > this.weights[slot as usize] {
                                raised.push((slot, w));
                            }
                        }
                    }
                }
            }
            (raised, fresh)
        };
        let parts: Vec<_> = hits.par_chunks(WORDS).enumerate().map(visit).collect();
        self.segments = stroke.segments().count();

        let splats = doc.splats();
        let n = splats.sh_rest_count;
        let mut changed = Vec::new();
        for (raised, fresh) in parts {
            for (slot, w) in raised {
                self.weights[slot as usize] = w;
                changed.push(slot);
            }
            // (Not edited by the stroke yet, so as they were before it.)
            for (i, px, w) in fresh {
                let slot = self.indices.len() as u32;
                let s = i as usize;
                self.slots[s] = slot;
                self.indices.push(i);
                self.px.push(px);
                self.weights.push(w);
                self.sh_dc.push(splats.sh_dc[s]);
                self.opacities.push(splats.opacities[s]);
                self.sh_rest
                    .extend_from_slice(&splats.sh_rest[s * n..(s + 1) * n]);
                if w > 0.0 {
                    changed.push(slot);
                }
            }
        }
        changed
    }

    /// Sets the splats in `slots` to what `paint` makes of their values
    /// from before the stroke at their weights; `None` if that's nothing.
    pub(crate) fn edit(&self, slots: &[u32], paint: &Paint, doc: &Document) -> Option<Edit> {
        if slots.is_empty() || !paint.is_active() {
            return None;
        }
        let painted: Vec<_> = slots
            .par_iter()
            .map(|&slot| self.painted(slot as usize, paint, doc))
            .collect();
        let n = doc.splats().sh_rest_count;
        let sh_rest = (paint.recolor && paint.flatten > 0.0 && n > 0).then(|| {
            let mut rest = Vec::with_capacity(slots.len() * n);
            for (&slot, p) in slots.iter().zip(&painted) {
                let s = slot as usize;
                let before = &self.sh_rest[s * n..(s + 1) * n];
                rest.extend(before.iter().map(|c| c * p.rest_factor));
            }
            rest
        });
        Some(Edit::SetSplats {
            splats: slots.iter().map(|&s| self.indices[s as usize]).collect(),
            values: SplatValues {
                sh_dc: paint
                    .recolor
                    .then(|| painted.iter().map(|p| p.sh_dc).collect()),
                sh_rest,
                sh_rest_count: n,
                opacities: paint
                    .set_opacity
                    .then(|| painted.iter().map(|p| p.opacity).collect()),
                ..Default::default()
            },
        })
    }

    /// The splats `paint` fades out of sight, to be deleted at the
    /// stroke's end.
    pub(crate) fn faded(&self, paint: &Paint, doc: &Document) -> Vec<u32> {
        if !paint.set_opacity {
            return Vec::new();
        }
        (0..self.indices.len())
            .into_par_iter()
            .filter(|&s| self.weights[s] > 0.0 && self.painted(s, paint, doc).faded)
            .map(|s| self.indices[s])
            .collect()
    }

    fn painted(&self, slot: usize, paint: &Paint, doc: &Document) -> gw_core::paint::Painted {
        let look = &self.looks[doc.layer_of()[self.indices[slot] as usize] as usize];
        paint.paint_splat(
            look,
            self.sh_dc[slot],
            self.opacities[slot],
            self.weights[slot],
        )
    }
}

/// The weight a splat at `px` gets from `brush`.
impl Brush<'_> {
    pub(crate) fn weight_at(&self, px: Vec2) -> f32 {
        self.falloff(self.grid.distance(px))
    }
}
