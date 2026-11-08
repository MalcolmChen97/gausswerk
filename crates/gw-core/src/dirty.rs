//! Which parts of a [`crate::Document`] changed since a renderer last mirrored
//! it, so it can upload only those.

use std::ops::Range;

/// What a renderer needs to re-upload after edits.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dirty {
    /// Per-splat state flags and layer ids.
    pub state: DirtyChunks,
    /// Splat data (positions, shapes, colors).
    pub splats: DirtyChunks,
}

impl Dirty {
    /// Everything changed (a new document).
    pub fn all() -> Self {
        let mut dirty = Self::default();
        dirty.state.mark_all();
        dirty.splats.mark_all();
        dirty
    }
}

/// A set of changed splats, tracked in chunks of [`DirtyChunks::CHUNK`]
/// splats: one bit per chunk, so marking is cheap even for millions of splats,
/// and uploads happen in a few large pieces instead of one per splat.
///
/// Splats appended to a document must be marked too; a renderer compares the
/// splat count on its own to notice that the cloud grew or shrank.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DirtyChunks {
    bits: Vec<u64>,
    all: bool,
}

impl DirtyChunks {
    /// Splats per chunk.
    pub const CHUNK: usize = 1024;
    /// [`DirtyChunks::ranges`] merges ranges until there are at most this many,
    /// so scattered edits don't turn into thousands of tiny uploads.
    pub const MAX_RANGES: usize = 64;

    pub fn is_empty(&self) -> bool {
        !self.all && self.bits.iter().all(|&w| w == 0)
    }

    /// Whether splat `splat`'s chunk is marked.
    pub fn contains(&self, splat: usize) -> bool {
        let chunk = splat / Self::CHUNK;
        self.all
            || self
                .bits
                .get(chunk / 64)
                .is_some_and(|w| w & (1 << (chunk % 64)) != 0)
    }

    pub fn mark_all(&mut self) {
        self.all = true;
    }

    pub fn mark(&mut self, splat: usize) {
        let chunk = splat / Self::CHUNK;
        let word = chunk / 64;
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        self.bits[word] |= 1 << (chunk % 64);
    }

    pub fn mark_range(&mut self, splats: Range<usize>) {
        if splats.is_empty() {
            return;
        }
        // Every chunk the range touches, first to last.
        let last = (splats.end - 1) / Self::CHUNK;
        for chunk in splats.start / Self::CHUNK..=last {
            self.mark(chunk * Self::CHUNK);
        }
    }

    pub fn mark_indices(&mut self, splats: &[u32]) {
        for &i in splats {
            self.mark(i as usize);
        }
    }

    /// Marks every chunk `other` marks.
    pub fn mark_chunks(&mut self, other: &DirtyChunks) {
        self.all |= other.all;
        if self.bits.len() < other.bits.len() {
            self.bits.resize(other.bits.len(), 0);
        }
        for (a, b) in self.bits.iter_mut().zip(&other.bits) {
            *a |= b;
        }
    }

    /// Indices of the marked chunks of a cloud of `len` splats, in order
    /// (exact, unlike [`Self::ranges`], which merges them).
    pub fn chunks(&self, len: usize) -> impl Iterator<Item = usize> + '_ {
        (0..len.div_ceil(Self::CHUNK)).filter(|&c| {
            self.all
                || self
                    .bits
                    .get(c / 64)
                    .is_some_and(|w| w & (1 << (c % 64)) != 0)
        })
    }

    /// Splat ranges covering every marked chunk, clipped to `len` splats,
    /// sorted and non-overlapping. Neighbouring ranges are merged, and the
    /// closest ones too until at most [`Self::MAX_RANGES`] remain.
    pub fn ranges(&self, len: usize) -> Vec<Range<usize>> {
        if self.all {
            return if len > 0 { vec![0..len] } else { Vec::new() };
        }
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (w, &word) in self.bits.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let chunk = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let start = chunk * Self::CHUNK;
                if start >= len {
                    break;
                }
                let end = (start + Self::CHUNK).min(len);
                match ranges.last_mut() {
                    Some(last) if last.end == start => last.end = end,
                    _ => ranges.push(start..end),
                }
            }
        }
        if ranges.len() > Self::MAX_RANGES {
            // Close the smallest gaps: uploading a few unchanged splats is
            // cheaper than many separate writes.
            let excess = ranges.len() - Self::MAX_RANGES;
            let mut gaps: Vec<usize> = ranges.windows(2).map(|w| w[1].start - w[0].end).collect();
            gaps.sort_unstable();
            // Close every gap smaller than `max_gap`, and as many of those
            // equal to it as needed to get rid of `excess` ranges.
            let max_gap = gaps[excess - 1];
            let mut ties = excess - gaps.iter().filter(|&&g| g < max_gap).count();
            let mut merged: Vec<Range<usize>> = Vec::with_capacity(Self::MAX_RANGES);
            for range in ranges {
                if let Some(last) = merged.last_mut() {
                    let gap = range.start - last.end;
                    if gap < max_gap || (gap == max_gap && ties > 0) {
                        if gap == max_gap {
                            ties -= 1;
                        }
                        last.end = range.end;
                        continue;
                    }
                }
                merged.push(range);
            }
            ranges = merged;
        }
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: usize = DirtyChunks::CHUNK;

    #[test]
    fn ranges_cover_marked_chunks() {
        let mut d = DirtyChunks::default();
        assert!(d.is_empty());
        assert!(d.ranges(10 * C).is_empty());
        d.mark(5);
        d.mark(C + 1);
        d.mark(4 * C);
        assert_eq!(d.ranges(10 * C), [0..2 * C, 4 * C..5 * C]);
        // Clipped to the current length.
        assert_eq!(d.ranges(C + 10), [0..C + 10]);
        d.mark_range(7 * C - 1..7 * C + 1);
        assert_eq!(d.ranges(10 * C), [0..2 * C, 4 * C..5 * C, 6 * C..8 * C]);
        d.mark_all();
        assert_eq!(d.ranges(3), [0..3]);
    }

    #[test]
    fn many_ranges_are_merged() {
        let mut d = DirtyChunks::default();
        // Every other chunk, plus one far away.
        for k in 0..200 {
            d.mark(2 * k * C);
        }
        d.mark(1000 * C);
        let ranges = d.ranges(2000 * C);
        assert!(ranges.len() <= DirtyChunks::MAX_RANGES);
        // Still sorted, disjoint and covering every marked chunk.
        for w in ranges.windows(2) {
            assert!(w[0].end < w[1].start);
        }
        for k in (0..200).map(|k| 2 * k * C).chain([1000 * C]) {
            assert!(ranges.iter().any(|r| r.contains(&k)));
        }
    }
}
