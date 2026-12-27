//! The arrays a [`SplatCloud`](crate::SplatCloud) is made of: a [`Column`]
//! holds a value per splat, and [`Rows`] a row of values per splat, its
//! higher-order SH coefficients.
//!
//! They're read by index or row, and hand out no slice of everything, only
//! runs of some splats ([`Column::runs`]): code that needs all the values in
//! one piece says so by copying them ([`Column::to_vec`]), which keeps the
//! arrays free to be stored in pieces.

use std::fmt;
use std::ops::{Index, IndexMut, Range};
#[cfg(debug_assertions)]
use std::sync::Arc;

use rayon::prelude::*;

use crate::DirtyChunks;

/// The most splats in a run. Debug builds, which tests are, make them so
/// short that code taking its first run for all of the splats fails on a
/// test's small cloud.
const RUN: usize = if cfg!(debug_assertions) { 64 } else { 1 << 14 };

/// A value per splat, in the splats' order.
///
/// Used much as a `Vec` is: `column[i]`, `push`, `extend`, `iter`; made
/// from one with `into()`.
#[derive(Clone, PartialEq)]
pub struct Column<T> {
    values: Vec<T>,
}

impl<T> Column<T> {
    pub const fn new() -> Self {
        Self { values: Vec::new() }
    }

    pub fn with_capacity(len: usize) -> Self {
        Vec::with_capacity(len).into()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&T> {
        self.values.get(i)
    }

    pub fn last(&self) -> Option<&T> {
        self.values.last()
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter(self.values.iter())
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.values.iter_mut()
    }

    pub fn push(&mut self, value: T) {
        self.values.push(value);
    }

    /// Drops the values from `len` on.
    pub fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }

    /// Moves the values from `at` on into a new column.
    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        self.values.split_off(at).into()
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
        cut(range).map(|r| (r.start, &self.values[r]))
    }
}

impl<T: Copy> Column<T> {
    pub fn extend_from_slice(&mut self, values: &[T]) {
        self.values.extend_from_slice(values);
    }

    /// Makes it `len` long, with `value` for what's added.
    pub fn resize(&mut self, len: usize, value: T) {
        self.values.resize(len, value);
    }

    /// Sets every value to `value`.
    pub fn fill(&mut self, value: T) {
        self.values.fill(value);
    }

    /// A copy of all the values, in one piece.
    pub fn to_vec(&self) -> Vec<T> {
        self.values.clone()
    }

    /// A copy of the values of the splats `range`, in one piece.
    pub fn copy_of(&self, range: Range<usize>) -> Vec<T> {
        let mut out = Vec::with_capacity(range.len());
        for (_, run) in self.runs_in(range) {
            out.extend_from_slice(run);
        }
        out
    }

    /// Adds `other`'s values, growing by a sixteenth ([`reserve_for`]).
    pub(crate) fn append(&mut self, other: &Self) {
        reserve_for(&mut self.values, other.len());
        self.values.extend_from_slice(&other.values);
    }

    /// Adds `added` times `value`, growing as [`Column::append`] does.
    pub(crate) fn append_filled(&mut self, added: usize, value: T) {
        reserve_for(&mut self.values, added);
        self.values.resize(self.values.len() + added, value);
    }
}

impl<T: Copy + Send + Sync> Column<T> {
    /// The values, on all threads.
    pub fn par_iter(&self) -> impl IndexedParallelIterator<Item = &T> {
        self.values.par_iter()
    }

    /// [`Column::runs`], on all threads.
    pub fn par_runs(&self) -> impl IndexedParallelIterator<Item = (usize, &[T])> {
        self.values
            .par_chunks(RUN)
            .enumerate()
            .map(|(k, run)| (k * RUN, run))
    }

    /// Puts the values in `order`: value `t` becomes the old value
    /// `order[t]`. Into a new array that then replaces it.
    pub(crate) fn permute(&mut self, order: &[u32]) {
        crate::morton::gather(&mut self.values, order);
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

impl<T> From<Vec<T>> for Column<T> {
    fn from(values: Vec<T>) -> Self {
        Self { values }
    }
}

impl<T> FromIterator<T> for Column<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        Vec::from_iter(values).into()
    }
}

impl<T> Extend<T> for Column<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        self.values.extend(values);
    }
}

impl<T> Index<usize> for Column<T> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.values[i]
    }
}

impl<T> IndexMut<usize> for Column<T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.values[i]
    }
}

impl<'a, T> IntoIterator for &'a Column<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Column<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter_mut()
    }
}

/// So a column compares with a list written out: `column == [1.0, 2.0]`.
impl<T: PartialEq, const N: usize> PartialEq<[T; N]> for Column<T> {
    fn eq(&self, other: &[T; N]) -> bool {
        self.values == other
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for Column<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.values == *other
    }
}

/// Goes through a [`Column`]'s values: what [`Column::iter`] gives.
///
/// A type of its own, so that what's inside can change without the code
/// that names it.
#[derive(Debug, Clone)]
pub struct Iter<'a, T>(std::slice::Iter<'a, T>);

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<&'a T> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }

    /// What `step_by` and `skip` go through.
    fn nth(&mut self, n: usize) -> Option<&'a T> {
        self.0.nth(n)
    }

    /// What `for_each`, `sum` and the like go through.
    fn fold<B, F: FnMut(B, &'a T) -> B>(self, init: B, f: F) -> B {
        self.0.fold(init, f)
    }
}

impl<T> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back()
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}

/// A row of values per splat, all of one width: `rows.row(i)` is splat
/// `i`'s. A row is always in one piece.
///
/// Built value by value (`extend`), whole rows by the time it's read.
#[derive(Clone, Default, PartialEq)]
pub struct Rows<T> {
    values: Vec<T>,
    width: usize,
}

impl<T> Rows<T> {
    /// No rows, each to be `width` values.
    pub const fn new(width: usize) -> Self {
        Self {
            values: Vec::new(),
            width,
        }
    }

    pub fn with_capacity(width: usize, rows: usize) -> Self {
        Self::from_vec(width, Vec::with_capacity(rows * width))
    }

    /// The rows in `values`, one after another.
    pub const fn from_vec(width: usize, values: Vec<T>) -> Self {
        Self { values, width }
    }

    /// Values per splat.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Values in all.
    pub fn value_count(&self) -> usize {
        self.values.len()
    }

    /// Splat `i`'s values.
    #[inline]
    pub fn row(&self, i: usize) -> &[T] {
        &self.values[i * self.width..(i + 1) * self.width]
    }

    #[inline]
    pub fn row_mut(&mut self, i: usize) -> &mut [T] {
        &mut self.values[i * self.width..(i + 1) * self.width]
    }

    /// Every splat's values, one row after another.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> + Clone {
        self.values.iter()
    }

    /// Drops the rows from `rows` on.
    pub fn truncate(&mut self, rows: usize) {
        self.values.truncate(rows * self.width);
    }

    /// Moves the rows from `at` on into new ones.
    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        Self::from_vec(self.width, self.values.split_off(at * self.width))
    }
}

impl<T: Copy> Rows<T> {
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
            out.extend_from_slice(&self.values[r.start * self.width..r.end * self.width]);
        }
        out
    }

    /// Adds `other`'s rows, of the same width, growing by a sixteenth
    /// ([`reserve_for`]).
    pub(crate) fn append(&mut self, other: &Self) {
        assert_eq!(self.width, other.width, "rows of one width");
        reserve_for(&mut self.values, other.values.len());
        self.values.extend_from_slice(&other.values);
    }

    /// Makes room for `rows` more, growing as [`Rows::append`] does.
    pub(crate) fn reserve(&mut self, rows: usize) {
        reserve_for(&mut self.values, rows * self.width);
    }

    /// Puts the rows in `order`: row `t` becomes the old row `order[t]`.
    /// In place, so they aren't held twice.
    pub(crate) fn permute(&mut self, order: &[u32]) {
        crate::morton::permute_rows(&mut self.values, self.width, order);
    }
}

impl<T> Extend<T> for Rows<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        self.values.extend(values);
    }
}

impl<T: fmt::Debug> fmt::Debug for Rows<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = self.values.chunks(self.width.max(1));
        f.debug_list().entries(rows).finish()
    }
}

/// The splats a column is opened for writing at: all of them, or those of
/// some chunks.
///
/// Only debug builds know which, to panic at a write elsewhere: it's a
/// mistake in the code for tests to find. In a release the check would slow
/// big edits down measurably, and end the program over a few splats that
/// show as they were. It's empty there rather than unused, as an `Arc` to
/// drop slows the loops that write too.
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    #[cfg(debug_assertions)]
    chunks: Option<Arc<DirtyChunks>>,
}

#[cfg(debug_assertions)]
impl Opened {
    pub(crate) fn all() -> Self {
        Self { chunks: None }
    }

    pub(crate) fn chunks(chunks: DirtyChunks) -> Self {
        let chunks = Some(Arc::new(chunks));
        Self { chunks }
    }

    /// Panics unless splat `i` is among them.
    fn check(&self, i: usize) {
        if let Some(chunks) = &self.chunks {
            assert!(
                chunks.contains(i),
                "splat {i} written, which the edit didn't say it would change"
            );
        }
    }
}

#[cfg(not(debug_assertions))]
impl Opened {
    pub(crate) fn all() -> Self {
        Self {}
    }

    pub(crate) fn chunks(_: DirtyChunks) -> Self {
        Self {}
    }

    #[inline]
    fn check(&self, _: usize) {}
}

/// A [`Column`] opened for changing its values, not how many there are: a
/// field of [`SplatsMut`](crate::SplatsMut).
///
/// Writing a splat far from those the edit named panics in debug builds, as
/// the renderer wouldn't show it (it's checked by [`DirtyChunks::CHUNK`]).
#[derive(Debug)]
pub struct ColumnMut<'a, T> {
    values: &'a mut [T],
    opened: Opened,
}

impl<'a, T> ColumnMut<'a, T> {
    pub(crate) fn new(column: &'a mut Column<T>, opened: Opened) -> Self {
        Self {
            values: &mut column.values,
            opened,
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Every value, to change: only for an edit of all splats
    /// ([`Touch::All`](crate::Touch::All)).
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        for chunk in (0..self.values.len()).step_by(DirtyChunks::CHUNK) {
            self.opened.check(chunk);
        }
        self.values.iter_mut()
    }
}

impl<T> Index<usize> for ColumnMut<'_, T> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.values[i]
    }
}

impl<T> IndexMut<usize> for ColumnMut<'_, T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        self.opened.check(i);
        &mut self.values[i]
    }
}

/// [`Rows`] opened for changing their values, as [`ColumnMut`] is a column.
#[derive(Debug)]
pub struct RowsMut<'a, T> {
    values: &'a mut [T],
    width: usize,
    opened: Opened,
}

impl<'a, T> RowsMut<'a, T> {
    pub(crate) fn new(rows: &'a mut Rows<T>, opened: Opened) -> Self {
        Self {
            values: &mut rows.values,
            width: rows.width,
            opened,
        }
    }

    /// Values per splat.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Splat `i`'s values.
    #[inline]
    pub fn row(&self, i: usize) -> &[T] {
        &self.values[i * self.width..(i + 1) * self.width]
    }

    /// Splat `i`'s values, to change.
    #[inline]
    pub fn row_mut(&mut self, i: usize) -> &mut [T] {
        self.opened.check(i);
        &mut self.values[i * self.width..(i + 1) * self.width]
    }
}

/// Makes room in `v` for `added` more elements. A `Vec` doubles when it's
/// full: a small paste into a just-loaded big cloud (whose `Vec`s are
/// exactly full) would reserve, and on Windows commit, twice its memory.
/// Here it grows by what's needed plus a sixteenth: a run of small
/// additions still reallocates only once per sixteenth added (amortized,
/// like doubling, at up to ~16 copies per element instead of ~2).
fn reserve_for<T>(v: &mut Vec<T>, added: usize) {
    if v.capacity() - v.len() < added {
        let needed = v.len() + added;
        v.reserve_exact(added + needed / 16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn appending_leaves_a_sixteenth_of_headroom() {
        let mut few = numbers(2);
        few.append(&numbers(1));
        // What's needed plus a sixteenth, not a doubled `Vec`.
        assert_eq!(few.values.capacity(), 3);
        let mut many = numbers(160);
        many.append(&numbers(1));
        assert_eq!(many.values.capacity(), 161 + 161 / 16);
        // The headroom takes the next small additions.
        let before = many.values.as_ptr();
        for _ in 0..10 {
            many.append(&numbers(1));
        }
        assert_eq!(many.values.as_ptr(), before, "no reallocation");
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
