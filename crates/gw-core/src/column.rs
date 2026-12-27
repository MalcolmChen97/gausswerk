//! The arrays a [`SplatCloud`](crate::SplatCloud) is made of: a [`Column`]
//! holds a value per splat, and [`Rows`] a row of values per splat, its
//! higher-order SH coefficients.
//!
//! Both are stored in blocks of [`BLOCK`] splats, each behind an [`Arc`] (a
//! reference-counted pointer that threads can share). A copy of a column
//! shares its blocks, and writing to one that's shared copies that block
//! alone ([`Arc::make_mut`]): an edit made while a snapshot of the document
//! is held costs the blocks it changes, not the scene.
//!
//! A block spans layers. With blocks of each layer's own, putting splats in
//! another layer would move them, and the indices kept elsewhere (undo, a
//! job's result, a plugin's list) would point at other splats.
//!
//! They're read by index or row, and hand out no slice of everything, only
//! runs of some splats ([`Column::runs`]): code that needs all the values in
//! one piece says so by copying them ([`Column::to_vec`]).

use std::fmt;
use std::iter::repeat_n;
use std::ops::{Index, IndexMut, Range};
use std::sync::Arc;

use rayon::prelude::*;

pub(crate) use self::opened::Opened;
pub use self::opened::{ColumnMut, RowsMut};

mod opened;

/// Splats in a block, as a power of two. Fewer in debug builds, which tests
/// are, so that their small clouds have several.
const SHIFT: u32 = if cfg!(debug_assertions) { 10 } else { 14 };

/// Splats in a block. An edit rarely changes all of the splats near the ones
/// it's about, so bigger blocks copy more that stays as it was.
const BLOCK: usize = 1 << SHIFT;

/// The block splat `i` is in.
pub(crate) fn block_of(i: u32) -> usize {
    i as usize >> SHIFT
}

/// The most splats in a run. Debug builds make them so short that code
/// taking its first run for all of the splats fails on a test's small cloud.
const RUN: usize = if cfg!(debug_assertions) { 64 } else { BLOCK };

// A run lies in one block.
const _: () = assert!(BLOCK.is_multiple_of(RUN));

/// Values in blocks of `size`: what a [`Column`] and [`Rows`] have in common.
///
/// Every block but the last is full. The last can be longer than what's
/// used of it, to take what's added: an `Arc<[T]>` can't grow. Its unused
/// rest holds copies of some value, which nothing may read. (An
/// `Arc<Vec<T>>` could grow, but the second pointer to follow makes going
/// through a column by index take twice as long.)
#[derive(Clone)]
struct Blocks<T> {
    blocks: Vec<Arc<[T]>>,
    /// Values used.
    len: usize,
    /// Values in a full block.
    size: usize,
}

impl<T> Blocks<T> {
    const fn new(size: usize) -> Self {
        Self {
            blocks: Vec::new(),
            len: 0,
            size,
        }
    }

    /// Where the last block starts.
    fn last_start(&self) -> usize {
        self.blocks.len().saturating_sub(1) * self.size
    }

    /// Whether the last block is full, or there's none.
    fn is_full(&self) -> bool {
        self.len == self.blocks.len() * self.size
    }

    /// The used part of each block.
    fn used(&self) -> impl Iterator<Item = &[T]> {
        let sizes = (0..self.len).step_by(self.size.max(1));
        (self.blocks.iter().zip(sizes)).map(|(b, start)| &b[..self.size.min(self.len - start)])
    }

    fn truncate(&mut self, len: usize) {
        if len < self.len {
            self.blocks.truncate(len.div_ceil(self.size));
            self.len = len;
        }
    }

    fn iter(&self) -> Iter<'_, T> {
        Iter {
            blocks: &self.blocks,
            size: self.size,
            run: [].iter(),
            rest: 0..self.len,
        }
    }
}

impl<T: Copy> Blocks<T> {
    /// Room for values after the last, at least for one: what's unused of
    /// the last block, of a new one if it's full. `wanted` is how many are
    /// known to come, and `fill` what the room holds until it's written.
    fn room(&mut self, wanted: usize, fill: T) -> &mut [T] {
        if self.is_full() {
            // Only the first starts small, so that a small cloud stays small.
            let size = if self.blocks.is_empty() {
                wanted.max(4).min(self.size)
            } else {
                self.size
            };
            self.blocks.push(repeat_n(fill, size).collect());
        }
        let used = self.len - self.last_start();
        let last = self.blocks.last_mut().expect("one was added if none was");
        if used == last.len() {
            let size = (used + wanted).max(2 * used).min(self.size);
            let values = last.iter().copied();
            *last = values.chain(repeat_n(fill, size - used)).collect();
        }
        &mut Arc::make_mut(last)[used..]
    }

    #[inline]
    fn push(&mut self, value: T) {
        self.room(1, value)[0] = value;
        self.len += 1;
    }

    fn extend(&mut self, mut values: impl Iterator<Item = T>) {
        while let Some(first) = values.next() {
            let room = self.room(values.size_hint().0.saturating_add(1), first);
            room[0] = first;
            let mut added = 1;
            for (slot, value) in room[1..].iter_mut().zip(&mut values) {
                *slot = value;
                added += 1;
            }
            self.len += added;
        }
    }

    fn extend_from_slice(&mut self, mut values: &[T]) {
        while let Some(&first) = values.first() {
            let now;
            // A whole block is made of them, rather than filled and written.
            if self.is_full() && values.len() >= self.size {
                (now, values) = values.split_at(self.size);
                self.blocks.push(Arc::from(now));
            } else {
                let room = self.room(values.len(), first);
                (now, values) = values.split_at(room.len().min(values.len()));
                room[..now.len()].copy_from_slice(now);
            }
            self.len += now.len();
        }
    }

    /// Adds `added` times `value`. The whole blocks of it are one block,
    /// shared: they take next to no time and memory until they're written.
    fn append_filled(&mut self, mut added: usize, value: T) {
        while added > 0 {
            let now = if self.is_full() && added >= self.size {
                let blocks = added / self.size;
                let block: Arc<[T]> = repeat_n(value, self.size).collect();
                self.blocks.extend(repeat_n(block, blocks));
                blocks * self.size
            } else {
                let room = self.room(added, value);
                let now = room.len().min(added);
                room[..now].fill(value);
                now
            };
            self.len += now;
            added -= now;
        }
    }

    /// Adds `other`'s values, sharing its blocks if they fall into place.
    fn append(&mut self, other: &Self) {
        if self.is_full() && self.size == other.size {
            self.blocks.extend_from_slice(&other.blocks);
            self.len += other.len;
        } else {
            for values in other.used() {
                self.extend_from_slice(values);
            }
        }
    }

    /// Moves the values from `at` on into new blocks.
    fn split_off(&mut self, at: usize) -> Self {
        assert!(at <= self.len, "split at {at} of {}", self.len);
        let mut tail = Self::new(self.size);
        if at == self.len {
            return tail;
        }
        let (block, within) = (at / self.size, at % self.size);
        if within == 0 {
            tail.blocks = self.blocks.split_off(block);
            tail.len = self.len - at;
        } else {
            tail.blocks.reserve((self.len - at).div_ceil(self.size));
            let mut skip = within;
            for values in self.used().skip(block) {
                tail.extend_from_slice(&values[skip..]);
                skip = 0;
            }
        }
        self.truncate(at);
        tail
    }

    /// Every block, to write to: those shared are copied first.
    fn open(&mut self) -> impl Iterator<Item = &mut [T]> {
        self.blocks.iter_mut().map(Arc::make_mut)
    }
}

impl<T: Copy + Send + Sync> Blocks<T> {
    fn from_slice(size: usize, values: &[T]) -> Self {
        // No values may come with a size of 0, that of rows of none.
        let blocks = values.par_chunks(size.max(1)).map(Arc::from).collect();
        Self {
            blocks,
            len: values.len(),
            size,
        }
    }
}

impl<T: PartialEq> PartialEq for Blocks<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && if self.size == other.size {
                self.used().eq(other.used())
            } else {
                self.iter().eq(other.iter())
            }
    }
}

/// A value per splat, in the splats' order.
///
/// Used much as a `Vec` is: `column[i]`, `push`, `extend`, `iter`; made
/// from one with `into()`. A clone shares the values until either is
/// written to. Writing one value at a time (`column[i] = value`) looks each
/// time whether they're shared: to change many, open the cloud's columns
/// ([`SplatCloud::columns_mut`](crate::SplatCloud::columns_mut)).
#[derive(Clone, PartialEq)]
pub struct Column<T> {
    values: Blocks<T>,
}

impl<T> Column<T> {
    pub const fn new() -> Self {
        Self {
            values: Blocks::new(BLOCK),
        }
    }

    pub fn with_capacity(len: usize) -> Self {
        let mut column = Self::new();
        column.values.blocks.reserve(len.div_ceil(BLOCK));
        column
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.values.len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> Option<&T> {
        (i < self.len()).then(|| &self[i])
    }

    pub fn last(&self) -> Option<&T> {
        self.get(self.len().checked_sub(1)?)
    }

    pub fn iter(&self) -> Iter<'_, T> {
        self.values.iter()
    }

    /// Drops the values from `len` on.
    pub fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }

    /// The values as slices of neighbouring ones, each with the index of its
    /// first: faster to go through than one index at a time, and what
    /// copying them out in bulk takes. The columns of a cloud all have their
    /// runs at the same places.
    pub fn runs(&self) -> impl Iterator<Item = (usize, &[T])> {
        self.runs_in(0..self.len())
    }

    /// [`Column::runs`] of the splats `range` alone.
    pub fn runs_in(&self, range: Range<usize>) -> impl Iterator<Item = (usize, &[T])> {
        assert!(
            range.end <= self.len(),
            "splats {range:?} of {}",
            self.len()
        );
        cut(range).map(|r| (r.start, self.run(r)))
    }

    /// The values of the splats `run`, which lie in one block.
    fn run(&self, run: Range<usize>) -> &[T] {
        let start = run.start % BLOCK;
        &self.values.blocks[run.start >> SHIFT][start..start + run.len()]
    }
}

impl<T: Copy> Column<T> {
    pub fn push(&mut self, value: T) {
        self.values.push(value);
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.into_iter()
    }

    pub fn extend_from_slice(&mut self, values: &[T]) {
        self.values.extend_from_slice(values);
    }

    /// Makes it `len` long, with `value` for what's added.
    pub fn resize(&mut self, len: usize, value: T) {
        self.truncate(len);
        self.append_filled(len - self.len(), value);
    }

    /// Sets every value to `value`.
    pub fn fill(&mut self, value: T) {
        let len = self.len();
        *self = Self::new();
        self.append_filled(len, value);
    }

    /// A copy of all the values, in one piece.
    pub fn to_vec(&self) -> Vec<T> {
        self.copy_of(0..self.len())
    }

    /// A copy of the values of the splats `range`, in one piece.
    pub fn copy_of(&self, range: Range<usize>) -> Vec<T> {
        let mut out = Vec::with_capacity(range.len());
        for (_, run) in self.runs_in(range) {
            out.extend_from_slice(run);
        }
        out
    }

    /// Moves the values from `at` on into a new column.
    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        Self {
            values: self.values.split_off(at),
        }
    }

    /// Adds `other`'s values.
    pub(crate) fn append(&mut self, other: &Self) {
        self.values.append(&other.values);
    }

    /// Adds `added` times `value`.
    pub(crate) fn append_filled(&mut self, added: usize, value: T) {
        self.values.append_filled(added, value);
    }
}

impl<T: Copy + Send + Sync> Column<T> {
    /// The values, on all threads.
    pub fn par_iter(&self) -> impl IndexedParallelIterator<Item = &T> {
        (0..self.len()).into_par_iter().map(|i| &self[i])
    }

    /// [`Column::runs`], on all threads.
    pub fn par_runs(&self) -> impl IndexedParallelIterator<Item = (usize, &[T])> {
        let len = self.len();
        (0..len.div_ceil(RUN)).into_par_iter().map(move |k| {
            let start = k * RUN;
            (start, self.run(start..len.min(start + RUN)))
        })
    }

    /// Puts the values in `order`: value `t` becomes the old value
    /// `order[t]`. Into new blocks that then replace the old.
    pub(crate) fn permute(&mut self, order: &[u32]) {
        assert_eq!(self.len(), order.len(), "a value per index");
        let blocks = order
            .par_chunks(BLOCK)
            .map(|from| from.iter().map(|&i| self[i as usize]).collect())
            .collect();
        self.values.blocks = blocks;
    }
}

/// `range` cut where runs end.
fn cut(range: Range<usize>) -> impl Iterator<Item = Range<usize>> {
    let mut at = range.start;
    std::iter::from_fn(move || {
        let start = at;
        at = ((start / RUN + 1) * RUN).min(range.end);
        (start < range.end).then_some(start..at)
    })
}

impl<T> Default for Column<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for Column<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: Copy + Send + Sync> From<Vec<T>> for Column<T> {
    fn from(values: Vec<T>) -> Self {
        Self {
            values: Blocks::from_slice(BLOCK, &values),
        }
    }
}

impl<T: Copy> FromIterator<T> for Column<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        let mut column = Self::new();
        column.extend(values);
        column
    }
}

impl<T: Copy> Extend<T> for Column<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        self.values.extend(values.into_iter());
    }
}

impl<T> Index<usize> for Column<T> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        // The last block can hold more than the column does.
        assert!(i < self.values.len, "splat {i} of {}", self.values.len);
        &self.values.blocks[i >> SHIFT][i % BLOCK]
    }
}

impl<T: Copy> IndexMut<usize> for Column<T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        assert!(i < self.values.len, "splat {i} of {}", self.values.len);
        &mut Arc::make_mut(&mut self.values.blocks[i >> SHIFT])[i % BLOCK]
    }
}

impl<'a, T> IntoIterator for &'a Column<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<'a, T: Copy> IntoIterator for &'a mut Column<T> {
    type Item = &'a mut T;
    type IntoIter = IterMut<'a, T>;

    fn into_iter(self) -> IterMut<'a, T> {
        IterMut {
            blocks: self.values.blocks.iter_mut(),
            run: [].iter_mut(),
            left: self.values.len,
        }
    }
}

/// So a column compares with a list written out: `column == [1.0, 2.0]`.
impl<T: PartialEq, const N: usize> PartialEq<[T; N]> for Column<T> {
    fn eq(&self, other: &[T; N]) -> bool {
        self.iter().eq(other)
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for Column<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.iter().eq(other)
    }
}

/// Goes through a [`Column`]'s values: what [`Column::iter`] gives.
#[derive(Debug)]
pub struct Iter<'a, T> {
    blocks: &'a [Arc<[T]>],
    /// Values in a full block.
    size: usize,
    /// What's left of the block it's in.
    run: std::slice::Iter<'a, T>,
    /// The values after those.
    rest: Range<usize>,
}

/// Written out, as a derived one would ask for a `T` that can be cloned.
impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Self {
            blocks: self.blocks,
            size: self.size,
            run: self.run.clone(),
            rest: self.rest.clone(),
        }
    }
}

impl<'a, T> Iter<'a, T> {
    /// Goes on to the next block; `None` at the end.
    #[cold]
    fn next_run(&mut self) -> Option<()> {
        if self.rest.is_empty() {
            return None;
        }
        let (block, start) = (self.rest.start / self.size, self.rest.start % self.size);
        let end = self.size.min(start + self.rest.len());
        self.run = self.blocks[block][start..end].iter();
        self.rest.start += end - start;
        Some(())
    }
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<&'a T> {
        if self.run.len() == 0 {
            self.next_run()?;
        }
        self.run.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.run.len() + self.rest.len();
        (len, Some(len))
    }

    /// What `step_by` and `skip` go through.
    fn nth(&mut self, n: usize) -> Option<&'a T> {
        if n >= self.run.len() {
            let skipped = (n - self.run.len()).min(self.rest.len());
            self.rest.start += skipped;
            self.run = [].iter();
            return self.next();
        }
        self.run.nth(n)
    }

    /// What `for_each`, `sum` and the like go through.
    fn fold<B, F: FnMut(B, &'a T) -> B>(mut self, init: B, mut f: F) -> B {
        let mut folded = init;
        loop {
            folded = self.run.by_ref().fold(folded, &mut f);
            if self.next_run().is_none() {
                return folded;
            }
        }
    }
}

impl<T> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return self.run.next_back();
        }
        self.rest.end -= 1;
        let i = self.rest.end;
        Some(&self.blocks[i / self.size][i % self.size])
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}

/// Goes through a [`Column`]'s values to change them: what
/// [`Column::iter_mut`] gives. Copies the blocks that are shared as it gets
/// to them.
#[derive(Debug)]
pub struct IterMut<'a, T> {
    blocks: std::slice::IterMut<'a, Arc<[T]>>,
    /// What's left of the block it's in.
    run: std::slice::IterMut<'a, T>,
    /// How many are left, those of `run` included.
    left: usize,
}

impl<'a, T: Copy> Iterator for IterMut<'a, T> {
    type Item = &'a mut T;

    #[inline]
    fn next(&mut self) -> Option<&'a mut T> {
        if self.left == 0 {
            return None;
        }
        if self.run.len() == 0 {
            self.run = Arc::make_mut(self.blocks.next()?).iter_mut();
        }
        self.left -= 1;
        self.run.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<T: Copy> ExactSizeIterator for IterMut<'_, T> {}

/// A row of values per splat, all of one width: `rows.row(i)` is splat
/// `i`'s. A row is always in one piece.
///
/// Built value by value (`extend`), whole rows by the time it's read.
#[derive(Clone, PartialEq)]
pub struct Rows<T> {
    values: Blocks<T>,
    width: usize,
}

impl<T> Rows<T> {
    /// No rows, each to be `width` values.
    pub const fn new(width: usize) -> Self {
        Self {
            values: Blocks::new(width * BLOCK),
            width,
        }
    }

    pub fn with_capacity(width: usize, rows: usize) -> Self {
        let mut out = Self::new(width);
        if width > 0 {
            out.values.blocks.reserve(rows.div_ceil(BLOCK));
        }
        out
    }

    /// Values per splat.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Values in all.
    pub fn value_count(&self) -> usize {
        self.values.len
    }

    /// Splat `i`'s values.
    #[inline]
    pub fn row(&self, i: usize) -> &[T] {
        self.run(i..i + 1)
    }

    /// The values of the splats `run`, which lie in one block.
    #[inline]
    fn run(&self, run: Range<usize>) -> &[T] {
        let end = run.end * self.width;
        assert!(end <= self.values.len, "splats {run:?} past the last");
        if self.width == 0 {
            return &[];
        }
        let start = (run.start % BLOCK) * self.width;
        &self.values.blocks[run.start >> SHIFT][start..start + run.len() * self.width]
    }

    /// Every splat's values, one row after another.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> + Clone {
        self.values.iter()
    }

    /// Drops the rows from `rows` on.
    pub fn truncate(&mut self, rows: usize) {
        self.values.truncate(rows * self.width);
    }
}

impl<T: Copy> Rows<T> {
    /// `rows` rows of `value`: next to no time and memory until they're
    /// written.
    pub(crate) fn filled(width: usize, rows: usize, value: T) -> Self {
        let mut out = Self::new(width);
        out.values.append_filled(rows * width, value);
        out
    }

    /// Splat `i`'s values, to change: to change many splats', open the
    /// cloud's columns
    /// ([`SplatCloud::columns_mut`](crate::SplatCloud::columns_mut)).
    #[inline]
    pub fn row_mut(&mut self, i: usize) -> &mut [T] {
        let end = (i + 1) * self.width;
        assert!(end <= self.values.len, "splat {i} past the last");
        if self.width == 0 {
            return &mut [];
        }
        let start = (i % BLOCK) * self.width;
        &mut Arc::make_mut(&mut self.values.blocks[i >> SHIFT])[start..start + self.width]
    }

    /// Adds a value, the next of the row being built.
    pub fn push(&mut self, value: T) {
        self.values.push(value);
    }

    pub fn extend_from_slice(&mut self, values: &[T]) {
        self.values.extend_from_slice(values);
    }

    /// A copy of the rows `range`, one after another.
    pub fn copy_of(&self, range: Range<usize>) -> Vec<T> {
        let mut out = Vec::with_capacity(range.len() * self.width);
        for r in cut(range) {
            out.extend_from_slice(self.run(r));
        }
        out
    }

    /// Moves the rows from `at` on into new ones.
    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        Self {
            values: self.values.split_off(at * self.width),
            width: self.width,
        }
    }

    /// Adds `other`'s rows, of the same width.
    pub(crate) fn append(&mut self, other: &Self) {
        assert_eq!(self.width, other.width, "rows of one width");
        self.values.append(&other.values);
    }

    /// Puts the rows in `order`: row `t` becomes the old row `order[t]`.
    /// In place, so they aren't held twice.
    pub(crate) fn permute(&mut self, order: &[u32]) {
        assert_eq!(self.values.len, order.len() * self.width, "a row per index");
        let mut blocks: Vec<&mut [T]> = self.values.open().collect();
        crate::morton::permute_rows(&mut blocks, BLOCK, self.width, order);
    }
}

impl<T: Copy + Send + Sync> Rows<T> {
    /// The rows in `values`, one after another.
    pub fn from_vec(width: usize, values: Vec<T>) -> Self {
        Self {
            values: Blocks::from_slice(width * BLOCK, &values),
            width,
        }
    }
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self::new(0)
    }
}

impl<T: Copy> Extend<T> for Rows<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        self.values.extend(values.into_iter());
    }
}

impl<T: fmt::Debug> fmt::Debug for Rows<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = (self.values.used()).flat_map(|b| b.chunks(self.width.max(1)));
        f.debug_list().entries(rows).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DirtyChunks;

    fn numbers(n: usize) -> Column<u32> {
        (0..n as u32).collect()
    }

    #[test]
    fn runs_are_the_values_in_order() {
        let column = numbers(3 * RUN + 5);
        let mut next = 0;
        for (start, run) in column.runs() {
            assert_eq!(start, next);
            assert!(!run.is_empty() && run.len() <= RUN);
            assert!(
                run.iter()
                    .enumerate()
                    .all(|(k, &v)| v as usize == start + k)
            );
            next += run.len();
        }
        assert_eq!(next, column.len());
        let parallel: Vec<_> = column.par_runs().collect();
        assert_eq!(parallel, column.runs().collect::<Vec<_>>());
        assert_eq!(numbers(0).runs().count(), 0);
    }

    #[test]
    fn runs_of_a_range_end_where_all_runs_do() {
        let column = numbers(3 * RUN);
        let range = RUN - 2..2 * RUN + 1;
        let starts: Vec<usize> = column.runs_in(range.clone()).map(|(s, _)| s).collect();
        assert_eq!(starts, [RUN - 2, RUN, 2 * RUN]);
        let want: Vec<u32> = range.clone().map(|i| i as u32).collect();
        assert_eq!(column.copy_of(range), want);

        let rows = Rows::from_vec(3, numbers(6 * RUN).to_vec());
        let want: Vec<u32> = (3..6 * RUN as u32).collect();
        assert_eq!(rows.copy_of(1..2 * RUN), want);
    }

    /// Lengths around those of runs and blocks.
    const LENGTHS: [usize; 8] = [0, 1, 5, RUN, BLOCK - 1, BLOCK, BLOCK + 1, 3 * BLOCK + 7];

    fn list(range: Range<usize>) -> Vec<u32> {
        range.map(|i| i as u32).collect()
    }

    /// How many of its blocks `a` shares with `b`.
    fn shared<T>(a: &Blocks<T>, b: &Blocks<T>) -> usize {
        let pairs = a.blocks.iter().zip(&b.blocks);
        pairs.filter(|(a, b)| Arc::ptr_eq(a, b)).count()
    }

    #[test]
    fn however_it_is_built_it_holds_the_same() {
        for len in LENGTHS {
            let want = list(0..len);
            let mut pushed = Column::new();
            want.iter().for_each(|&v| pushed.push(v));
            let mut in_two = Column::new();
            in_two.extend_from_slice(&want[..len / 3]);
            in_two.extend_from_slice(&want[len / 3..]);
            for column in [pushed, in_two, numbers(len), want.clone().into()] {
                assert_eq!(column, want);
                assert_eq!(column, numbers(len));
                assert_eq!(column.to_vec(), want);
                assert_eq!((column.len(), column.last()), (len, want.last()));
                assert_eq!(column.get(len), None);
            }
        }
    }

    #[test]
    fn it_goes_through_as_a_slice_does() {
        for len in LENGTHS {
            let (column, want) = (numbers(len), list(0..len));
            assert_eq!(column.iter().len(), len);
            assert!(column.iter().rev().eq(want.iter().rev()));
            assert!(column.par_iter().eq(want.par_iter()));
            for step in [1, 7, RUN, BLOCK + 3] {
                assert!(column.iter().step_by(step).eq(want.iter().step_by(step)));
                assert!(column.iter().skip(step).eq(want.iter().skip(step)));
            }
            assert!(column.iter().map(|&v| u64::from(v)).sum::<u64>() == (0..len as u64).sum());
            // From both ends at once.
            let mut both = column.iter();
            let mut slice = want.iter();
            for _ in 0..len {
                assert_eq!(both.next(), slice.next());
                assert_eq!(both.next_back(), slice.next_back());
            }
            let mut changed = column.clone();
            changed.iter_mut().for_each(|v| *v += 1);
            assert_eq!((changed, column), (list(1..len + 1).into(), want.into()));
        }
    }

    #[test]
    fn cut_and_joined_it_stays_in_order() {
        for len in LENGTHS {
            for at in LENGTHS.into_iter().filter(|&at| at <= len) {
                let mut head = numbers(len);
                let tail = head.split_off(at);
                assert_eq!((&head, &tail), (&list(0..at).into(), &list(at..len).into()));
                head.append(&tail);
                assert_eq!(head, numbers(len));
                // What was dropped isn't there, and doesn't come back.
                head.truncate(at);
                assert_eq!((head.get(at), head.iter().len()), (None, at));
                head.resize(len, 9);
                assert!(head.iter().skip(at).all(|&v| v == 9));
                head.fill(3);
                assert_eq!(head, vec![3; len]);
            }
        }
    }

    #[test]
    #[should_panic(expected = "splat 2 of 2")]
    fn the_room_after_the_last_cannot_be_read() {
        let mut column = numbers(3);
        column.truncate(2);
        let _ = column[2];
    }

    #[test]
    fn rows_do_as_columns() {
        for rows in LENGTHS {
            let want = list(0..rows * 9);
            let made = Rows::from_vec(9, want.clone());
            let mut pushed = Rows::with_capacity(9, rows);
            want.iter().for_each(|&v| pushed.push(v));
            assert_eq!(pushed, made);
            for i in (0..rows).step_by(97) {
                assert_eq!(made.row(i), &want[i * 9..(i + 1) * 9]);
            }
            let mut head = made.clone();
            let tail = head.split_off(rows / 3);
            head.append(&tail);
            assert!(head.values().eq(&want));

            // An order that crosses blocks: backwards.
            let order: Vec<u32> = (0..rows as u32).rev().collect();
            let mut column = numbers(rows);
            head.permute(&order);
            column.permute(&order);
            assert_eq!(column, order);
            for (i, &from) in order.iter().enumerate() {
                assert_eq!(head.row(i), made.row(from as usize));
            }
        }
    }

    #[test]
    fn rows_of_nothing_are_there() {
        let mut none = Rows::<u32>::from_vec(0, Vec::new());
        assert!(none.row(5).is_empty() && none.row_mut(5).is_empty());
        none.append(&Rows::new(0));
        none.permute(&[1, 0]);
        none.truncate(1);
        assert_eq!(none.split_off(1), Rows::filled(0, 7, 0));
        assert!(RowsMut::new(&mut none, Opened::all()).row_mut(3).is_empty());
    }

    #[test]
    fn a_write_copies_the_block_it_is_in_alone() {
        let mut column = numbers(4 * BLOCK);
        let kept = column.clone();
        assert_eq!(shared(&column.values, &kept.values), 4);
        let mut opened = ColumnMut::new(&mut column, Opened::all());
        assert_eq!(opened[0], 0);
        opened[BLOCK + 1] = 7;
        drop(opened);
        assert_eq!(shared(&column.values, &kept.values), 3);
        column[3 * BLOCK] = 7;
        assert_eq!(shared(&column.values, &kept.values), 2);
        assert_eq!(kept, numbers(4 * BLOCK));

        // Adding to a shared column leaves the other as it was, too.
        let mut longer = numbers(BLOCK + 1);
        longer.push(5);
        let kept = longer.clone();
        longer.push(6);
        assert_eq!((kept.len(), kept.last()), (BLOCK + 2, Some(&5)));
        assert_eq!(shared(&longer.values, &kept.values), 1);
    }

    #[test]
    fn blocks_that_fall_into_place_are_shared() {
        let added = numbers(2 * BLOCK + 3);
        let mut column = numbers(BLOCK);
        column.append(&added);
        assert_eq!(column.values.blocks.len(), 4);
        assert!(Arc::ptr_eq(
            &column.values.blocks[1],
            &added.values.blocks[0]
        ));
        let zeros = Rows::filled(9, 3 * BLOCK, 0.0);
        assert!(Arc::ptr_eq(
            &zeros.values.blocks[0],
            &zeros.values.blocks[2]
        ));
    }

    #[test]
    fn an_edit_writes_where_it_said() {
        let mut chunks = DirtyChunks::default();
        chunks.mark(0);
        let mut column = numbers(2 * DirtyChunks::CHUNK);
        let mut opened = ColumnMut::new(&mut column, Opened::chunks(chunks));
        opened[3] = 7;
        assert_eq!((opened[3], opened[DirtyChunks::CHUNK]), (7, 1024));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "splat 1024 written")]
    fn an_edit_writing_elsewhere_panics() {
        let mut chunks = DirtyChunks::default();
        chunks.mark(0);
        let mut column = numbers(2 * DirtyChunks::CHUNK);
        ColumnMut::new(&mut column, Opened::chunks(chunks))[DirtyChunks::CHUNK] = 7;
    }
}
