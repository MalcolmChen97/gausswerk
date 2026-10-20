//! Which spherical-harmonic bands splats really use, per layer
//! ([`ShUsage`]), and clearing a layer's higher bands ([`ReduceShBands`]).
//!
//! All splats share one SH layout ([`crate::SplatCloud::sh_rest_count`]):
//! adding an SH-3 layer to SH-0 ones pads every splat with zeros, which costs
//! memory, GPU memory and file size. Clearing the higher bands of the layers
//! that brought them in shrinks the layout again.

use crate::mesh::Id;
use crate::meshing::parallel::parallel;
use crate::{Command, Dirty, DirtyChunks, Document};

/// The highest SH band (degree) Gausswerk renders and stores.
pub const MAX_BAND: u8 = 3;

const CHUNK: usize = DirtyChunks::CHUNK;

/// Chunks whose SH coefficients one [`ShUsage::update`] reads at most:
/// ~92 MB of SH-3 data, a few milliseconds spread over threads.
const BAND_CHUNKS_PER_UPDATE: usize = if cfg!(target_arch = "wasm32") {
    64
} else {
    512
};

/// Chunks one [`ShUsage::update`] counts at most (4 bytes read per splat).
const COUNT_CHUNKS_PER_UPDATE: usize = if cfg!(target_arch = "wasm32") {
    512
} else {
    4096
};

/// Below this many chunks, work stays on the calling thread: starting
/// threads would cost more than it saves.
const PARALLEL_CHUNKS: usize = 16;

/// SH rest coefficients per color channel for bands 1 to `band`.
pub fn coefficients(band: u8) -> usize {
    let b = usize::from(band);
    (b + 1) * (b + 1) - 1
}

/// The band that coefficient `q` of a channel belongs to (band `l` holds
/// coefficients `l² - 1 .. (l + 1)² - 1`).
fn band_of(q: usize) -> u8 {
    ((q + 1).isqrt() as u8).min(MAX_BAND)
}

/// The highest band with a non-zero coefficient among one splat's SH rest
/// coefficients (channel-major, as in [`crate::SplatCloud::sh_rest`]), 0 if none.
pub fn highest_band(rest: &[f32]) -> u8 {
    let per = rest.len() / 3;
    (0..per)
        .rev()
        .find(|&q| rest[q] != 0.0 || rest[per + q] != 0.0 || rest[2 * per + q] != 0.0)
        .map_or(0, band_of)
}

/// The highest band any live (not deleted) splat of each layer uses, indexed
/// like `doc.layers` (0 for layers without splats). Reads every live splat's
/// SH coefficients, spread over threads, but stops looking at a layer's
/// splats in a chunk once one uses the layout's highest band.
pub fn layer_bands(doc: &Document) -> Vec<u8> {
    let n = doc.splats.sh_rest_count;
    let layers = doc.layers.len();
    if n == 0 {
        return vec![0; layers];
    }
    let top = band_of(n / 3 - 1);
    let rest = &doc.splats.sh_rest;
    let mut work: Vec<(usize, Vec<u8>)> = (0..doc.splats.len().div_ceil(CHUNK))
        .map(|c| (c, vec![0; layers]))
        .collect();
    let read = |(c, bands): &mut (usize, Vec<u8>)| {
        let start = *c * CHUNK;
        for i in start..(start + CHUNK).min(doc.splats.len()) {
            let Some(band) = bands.get_mut(usize::from(doc.layer_of[i])) else {
                continue;
            };
            if *band < top && !doc.state[i].is_deleted() {
                *band = (*band).max(highest_band(&rest[i * n..(i + 1) * n]));
            }
        }
        Ok(())
    };
    let _ = if work.len() >= PARALLEL_CHUNKS {
        parallel(&mut work, read)
    } else {
        work.iter_mut().try_for_each(read)
    };
    work.iter().fold(vec![0; layers], |mut all, (_, bands)| {
        for (a, &b) in all.iter_mut().zip(bands) {
            *a = (*a).max(b);
        }
        all
    })
}

/// How many live (not deleted) splats have each band as the highest one
/// they use: `0[b]` for band `b`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BandCounts(pub [u64; 4]);

impl BandCounts {
    /// The highest band any of the splats uses.
    pub fn highest(&self) -> u8 {
        (0..4u8)
            .rev()
            .find(|&b| self.0[b as usize] > 0)
            .unwrap_or(0)
    }

    pub fn total(&self) -> u64 {
        self.0.iter().sum()
    }

    /// Splats with view-dependent color (any band above 0).
    pub fn view_dependent(&self) -> u64 {
        self.0[1..].iter().sum()
    }
}

/// Live splats per (layer, highest band) in one chunk of splats.
type ChunkCounts = Vec<(u16, [u32; 4])>;

/// The SH bands each layer's splats use, kept up to date incrementally so
/// edits never wait for it.
///
/// Per splat it keeps the highest band used (1 byte), per chunk of
/// [`DirtyChunks::CHUNK`] splats the counts per layer. Edits only mark chunks
/// ([`ShUsage::mark`], from the document's dirty marks); [`ShUsage::update`]
/// then redoes a bounded number of them per call. Reading SH coefficients is
/// the expensive part (180 bytes per SH-3 splat), so it's only redone for
/// changed splat data; state and layer changes (selection, deletion, merging)
/// only recount from the stored bands.
#[derive(Default)]
pub struct ShUsage {
    /// The document counted, and its SH layout.
    doc: Option<Id>,
    rest_count: usize,
    /// Highest band used, per splat.
    bands: Vec<u8>,
    counts: Vec<ChunkCounts>,
    /// Chunks whose `bands` must be read again from the SH coefficients.
    bands_stale: Vec<bool>,
    /// Chunks whose `counts` must be made again.
    counts_stale: Vec<bool>,
    /// Per layer, summed over all chunks when none was stale.
    totals: Option<Vec<BandCounts>>,
    /// A chunk was recounted since `totals` were summed.
    changed: bool,
}

impl ShUsage {
    /// Notes what an edit changed. Call it with the document's dirty marks
    /// before they're cleared.
    pub fn mark(&mut self, dirty: &Dirty) {
        let len = self.bands.len();
        for c in dirty.splats.chunks(len) {
            self.bands_stale[c] = true;
            self.counts_stale[c] = true;
        }
        for c in dirty.state.chunks(len) {
            self.counts_stale[c] = true;
        }
    }

    /// Counts some of what changed. Returns `true` while there's more to
    /// do: call it again next frame.
    pub fn update(&mut self, doc: &Document) -> bool {
        let len = doc.splats.len();
        let chunks = len.div_ceil(CHUNK);
        if self.doc != Some(doc.id) || self.rest_count != doc.splats.sh_rest_count {
            if self.doc != Some(doc.id) {
                self.totals = None;
            }
            // Keep showing the old totals while a new layout is read.
            self.doc = Some(doc.id);
            self.rest_count = doc.splats.sh_rest_count;
            self.bands = vec![0; len];
            self.counts = vec![Vec::new(); chunks];
            self.bands_stale = vec![true; chunks];
            self.counts_stale = vec![true; chunks];
            self.changed = true;
        } else if len != self.bands.len() {
            // Splats appended or dropped from the end (e.g. undoing a paste,
            // which marks nothing).
            let old = self.bands.len();
            self.bands.resize(len, 0);
            self.counts.resize(chunks, Vec::new());
            self.bands_stale.resize(chunks, true);
            self.counts_stale.resize(chunks, true);
            // The chunk holding the old end gained or lost splats.
            let edge = old.min(len) / CHUNK;
            if edge < chunks {
                self.bands_stale[edge] = true;
                self.counts_stale[edge] = true;
            }
            self.changed = true;
        }

        self.read_bands(doc);
        self.count(doc);

        let busy = self.counts_stale.iter().any(|&s| s);
        if !busy && self.changed {
            let mut totals = vec![BandCounts::default(); doc.layers.len()];
            for &(layer, n) in self.counts.iter().flatten() {
                if let Some(total) = totals.get_mut(usize::from(layer)) {
                    for (t, n) in total.0.iter_mut().zip(n) {
                        *t += u64::from(n);
                    }
                }
            }
            self.totals = Some(totals);
            self.changed = false;
        }
        busy
    }

    /// Reads the highest band of the splats in stale chunks, up to a budget.
    fn read_bands(&mut self, doc: &Document) {
        let n = self.rest_count;
        if n == 0 {
            // No SH rest coefficients: every band is 0 (as `bands` was
            // filled), nothing to read.
            for (bands, counts) in self.bands_stale.iter_mut().zip(&mut self.counts_stale) {
                *counts |= std::mem::take(bands);
            }
            return;
        }
        let budget = BAND_CHUNKS_PER_UPDATE;
        let rest = &doc.splats.sh_rest;
        // The closure borrows only `self.bands_stale` while `self.bands` is
        // borrowed mutably: closures capture the fields they use, not `self`.
        let mut work: Vec<(usize, &mut [u8])> = self
            .bands
            .chunks_mut(CHUNK)
            .enumerate()
            .filter(|(c, _)| self.bands_stale[*c])
            .take(budget)
            .collect();
        let read = |(c, out): &mut (usize, &mut [u8])| {
            let start = *c * CHUNK;
            for (k, band) in out.iter_mut().enumerate() {
                let i = start + k;
                *band = highest_band(&rest[i * n..(i + 1) * n]);
            }
            Ok(())
        };
        let _ = if work.len() >= PARALLEL_CHUNKS {
            parallel(&mut work, read)
        } else {
            work.iter_mut().try_for_each(read)
        };
        let done: Vec<usize> = work.into_iter().map(|(c, _)| c).collect();
        for c in done {
            self.bands_stale[c] = false;
            self.counts_stale[c] = true;
        }
    }

    /// Recounts stale chunks whose bands are known, up to a budget.
    fn count(&mut self, doc: &Document) {
        let bands = &self.bands;
        let mut work: Vec<(usize, &mut ChunkCounts)> = self
            .counts
            .iter_mut()
            .enumerate()
            .filter(|(c, _)| self.counts_stale[*c] && !self.bands_stale[*c])
            .take(COUNT_CHUNKS_PER_UPDATE)
            .collect();
        let count = |(c, out): &mut (usize, &mut ChunkCounts)| {
            out.clear();
            let start = *c * CHUNK;
            let end = (start + CHUNK).min(bands.len());
            for (i, &band) in (start..end).zip(&bands[start..end]) {
                if doc.state[i].is_deleted() {
                    continue;
                }
                let (layer, band) = (doc.layer_of[i], usize::from(band));
                match out.iter_mut().find(|(l, _)| *l == layer) {
                    Some((_, n)) => n[band] += 1,
                    None => {
                        let mut n = [0; 4];
                        n[band] = 1;
                        out.push((layer, n));
                    }
                }
            }
            Ok(())
        };
        let _ = if work.len() >= PARALLEL_CHUNKS {
            parallel(&mut work, count)
        } else {
            work.iter_mut().try_for_each(count)
        };
        let done: Vec<usize> = work.into_iter().map(|(c, _)| c).collect();
        self.changed |= !done.is_empty();
        for c in done {
            self.counts_stale[c] = false;
        }
    }

    /// The bands used by layer `layer`'s live splats, as last counted
    /// completely (`None` before that, or for a layer added since).
    pub fn layer(&self, layer: usize) -> Option<BandCounts> {
        self.totals.as_ref()?.get(layer).copied()
    }

    /// Whether the counts are behind the document (still being updated).
    pub fn is_counting(&self) -> bool {
        self.changed || self.counts_stale.iter().any(|&s| s)
    }
}

/// Clears the SH bands above `keep` in a layer's splats (deleted ones too),
/// then shrinks the document's SH layout to the highest band a live splat
/// still uses.
///
/// Undo restores every coefficient it cleared or dropped, including those of
/// deleted splats and removed layers, which don't hold the layout up.
pub struct ReduceShBands {
    name: String,
    layer: usize,
    keep: u8,
    /// Filled in on apply, for revert: the old layout, and the splats whose
    /// coefficients changed with their old rows (`old_count` floats each).
    old_count: usize,
    changed: Vec<u32>,
    old_rows: Vec<f32>,
}

impl ReduceShBands {
    pub fn new(layer: usize, keep: u8) -> Self {
        Self {
            name: format!("Reduce Layer to SH {keep}"),
            layer,
            keep: keep.min(MAX_BAND),
            old_count: 0,
            changed: Vec::new(),
            old_rows: Vec::new(),
        }
    }
}

impl Command for ReduceShBands {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let n = doc.splats.sh_rest_count;
        self.old_count = n;
        self.changed.clear();
        self.old_rows.clear();
        let per = n / 3;
        if per == 0 {
            return;
        }
        let layer = self.layer as u16;
        let keep = self.keep;

        // Each splat's highest band, and the highest one a live splat keeps.
        // This reads all SH data once, spread over threads.
        let len = doc.splats.len();
        let mut bands = vec![0u8; len];
        let mut work: Vec<(usize, &mut [u8], u8)> = bands
            .chunks_mut(CHUNK)
            .enumerate()
            .map(|(c, b)| (c * CHUNK, b, 0))
            .collect();
        {
            let doc = &*doc;
            let _ = parallel(&mut work, |(start, out, needed)| {
                for (k, band) in out.iter_mut().enumerate() {
                    let i = *start + k;
                    *band = highest_band(&doc.splats.sh_rest[i * n..(i + 1) * n]);
                    let l = doc.layer_of[i];
                    let live = !doc.state[i].is_deleted() && !doc.layers[usize::from(l)].removed;
                    if live {
                        let kept = if l == layer { (*band).min(keep) } else { *band };
                        *needed = (*needed).max(kept);
                    }
                }
                Ok(())
            });
        }
        let needed = work.iter().map(|w| w.2).max().unwrap_or(0);
        let new_per = coefficients(needed).min(per);
        let keep_per = coefficients(keep).min(new_per);

        // Splats losing coefficients: the layer's above `keep`, and any
        // (deleted, or in removed layers) above what the layout keeps.
        for (i, &band) in bands.iter().enumerate() {
            let limit = if doc.layer_of[i] == layer {
                keep_per
            } else {
                new_per
            };
            if coefficients(band) > limit {
                self.changed.push(i as u32);
                self.old_rows
                    .extend_from_slice(&doc.splats.sh_rest[i * n..(i + 1) * n]);
            }
        }
        for &i in &self.changed {
            let i = i as usize;
            if doc.layer_of[i] == layer {
                let row = &mut doc.splats.sh_rest[i * n..(i + 1) * n];
                for channel in row.chunks_mut(per) {
                    channel[keep_per..].fill(0.0);
                }
            }
        }
        if new_per < per {
            doc.splats.set_sh_rest_count(new_per * 3);
            doc.dirty.splats.mark_all();
        } else {
            doc.dirty.splats.mark_indices(&self.changed);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        let n = self.old_count;
        let resized = doc.splats.sh_rest_count != n;
        doc.splats.set_sh_rest_count(n);
        for (k, &i) in self.changed.iter().enumerate() {
            let i = i as usize;
            doc.splats.sh_rest[i * n..(i + 1) * n]
                .copy_from_slice(&self.old_rows[k * n..(k + 1) * n]);
        }
        if resized {
            doc.dirty.splats.mark_all();
        } else {
            doc.dirty.splats.mark_indices(&self.changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AddLayer, History, Layer, SplatCloud, SplatState};

    /// `bands[i]` = the highest band splat `i` uses; coefficients are `i + 1`.
    fn cloud(bands: &[u8], rest_count: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(bands.len(), rest_count);
        let per = rest_count / 3;
        for (i, &b) in bands.iter().enumerate() {
            c.positions.push([i as f32; 3]);
            c.scales.push([0.0; 3]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(0.0);
            c.sh_dc.push([0.0; 3]);
            for _ in 0..3 {
                c.sh_rest.extend((0..per).map(|q| {
                    if q < coefficients(b) {
                        i as f32 + 1.0
                    } else {
                        0.0
                    }
                }));
            }
        }
        c
    }

    fn usage(doc: &Document) -> ShUsage {
        let mut usage = ShUsage::default();
        while usage.update(doc) {}
        usage
    }

    #[test]
    fn highest_band_finds_the_last_nonzero_coefficient() {
        let mut rest = [0.0f32; 45];
        assert_eq!(highest_band(&rest), 0);
        rest[2] = 1.0; // red, last band-1 coefficient
        assert_eq!(highest_band(&rest), 1);
        rest[15 + 3] = -0.5; // green, first band-2 coefficient
        assert_eq!(highest_band(&rest), 2);
        rest[44] = 1e-9; // blue, last band-3 coefficient
        assert_eq!(highest_band(&rest), 3);
        assert_eq!(highest_band(&[]), 0);
        // -0.0 is zero.
        assert_eq!(highest_band(&[-0.0; 9]), 0);
    }

    #[test]
    fn layer_bands_skip_deleted_splats() {
        // Layer 0: SH 0 and SH 1 splats, and a deleted SH 3 one; layer 1
        // (added): SH 2; layer 2: empty.
        let mut doc = Document::new(cloud(&[0, 1, 3, 0], 45), "a");
        doc.state[2].set(SplatState::DELETED, true);
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new(
                "b",
                cloud(&[0, 2], 45),
                Layer::new("b"),
                false,
            )),
        );
        doc.layers.push(Layer::new("c"));
        assert_eq!(layer_bands(&doc), [1, 2, 0]);
        // Enough chunks to spread over threads.
        let doc = Document::new(cloud(&vec![1; CHUNK * PARALLEL_CHUNKS + 7], 45), "big");
        assert_eq!(layer_bands(&doc), [1]);
        let doc = Document::new(cloud(&[0, 0], 0), "plain");
        assert_eq!(layer_bands(&doc), [0]);
    }

    #[test]
    fn usage_counts_per_layer_and_follows_edits() {
        // Layer 0: SH 0 splats; layer 1 (added): two SH 3 splats, one SH 1.
        let mut doc = Document::new(cloud(&[0; 3000], 0), "a");
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new(
                "b",
                cloud(&[3, 0, 1, 3], 45),
                Layer::new("b"),
                false,
            )),
        );
        let mut u = usage(&doc);
        assert_eq!(u.layer(0), Some(BandCounts([3000, 0, 0, 0])));
        assert_eq!(u.layer(1), Some(BandCounts([1, 1, 0, 2])));
        assert_eq!(u.layer(1).unwrap().highest(), 3);
        assert_eq!(u.layer(1).unwrap().view_dependent(), 3);

        // Deleting a splat recounts from the stored bands.
        doc.state[3000].set(SplatState::DELETED, true);
        doc.dirty.state.mark(3000);
        u.mark(&std::mem::take(&mut doc.dirty));
        assert!(!u.update(&doc));
        assert_eq!(u.layer(1), Some(BandCounts([1, 1, 0, 1])));

        // Changed SH data is read again.
        doc.splats.sh_rest[3001 * 45..3002 * 45].fill(0.0);
        doc.splats.sh_rest[3001 * 45 + 5] = 1.0;
        doc.dirty.splats.mark(3001);
        u.mark(&std::mem::take(&mut doc.dirty));
        assert!(!u.update(&doc));
        assert_eq!(u.layer(1), Some(BandCounts([0, 1, 1, 1])));

        // Undoing the paste drops splats without marking anything.
        history.undo(&mut doc);
        while u.update(&doc) {}
        assert_eq!(u.layer(0), Some(BandCounts([3000, 0, 0, 0])));
        assert_eq!(u.layer(1), None);
    }

    #[test]
    fn reducing_a_layer_shrinks_the_layout_and_undo_restores_it() {
        // Layer 0 uses SH 1; layer 1 SH 3, with a deleted SH 3 splat in layer 0.
        let mut doc = Document::new(cloud(&[1, 0, 3], 45), "a");
        doc.state[2].set(SplatState::DELETED, true);
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new(
                "b",
                cloud(&[3, 2], 45),
                Layer::new("b"),
                false,
            )),
        );
        let before = doc.splats.sh_rest.clone();

        // Keeping SH 2 in layer 1 leaves the layout at SH 2.
        history.execute(&mut doc, Box::new(ReduceShBands::new(1, 2)));
        assert_eq!(doc.splats.sh_rest_count, 24);
        assert_eq!(highest_band(&doc.splats.sh_rest[3 * 24..4 * 24]), 2);
        // The deleted splat lost band 3 too.
        assert_eq!(highest_band(&doc.splats.sh_rest[2 * 24..3 * 24]), 2);
        history.undo(&mut doc);
        assert_eq!(doc.splats.sh_rest_count, 45);
        assert_eq!(doc.splats.sh_rest, before);

        // Clearing layer 1 completely: layer 0 still needs SH 1.
        history.execute(&mut doc, Box::new(ReduceShBands::new(1, 0)));
        assert_eq!(doc.splats.sh_rest_count, 9);
        assert_eq!(&doc.splats.sh_rest[..3], &[1.0; 3]);
        assert!(doc.splats.sh_rest[27..].iter().all(|&v| v == 0.0));
        // Then layer 0 too: no SH rest left.
        history.execute(&mut doc, Box::new(ReduceShBands::new(0, 0)));
        assert_eq!(doc.splats.sh_rest_count, 0);
        assert!(doc.splats.sh_rest.is_empty());
        history.undo(&mut doc);
        history.undo(&mut doc);
        assert_eq!(doc.splats.sh_rest, before);
        history.redo(&mut doc);
        assert_eq!(doc.splats.sh_rest_count, 9);
    }
}
