//! Columns opened for an edit: [`ColumnMut`] and [`RowsMut`]. The first write
//! to a block makes it the column's own, and the rest go straight to it.

use std::ops::{Index, IndexMut};
use std::sync::Arc;

use super::{BLOCK, Blocks, Column, Rows, SHIFT};
use crate::DirtyChunks;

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

/// A block of a column opened for an edit.
#[derive(Debug)]
enum Block<'a, T> {
    /// Not written to yet, so maybe shared with a snapshot.
    Closed(&'a mut Arc<[T]>),
    /// This column's own.
    Open(&'a mut [T]),
}

impl<'a, T: Copy> Block<'a, T> {
    fn all_of(blocks: &'a mut Blocks<T>) -> Vec<Self> {
        blocks.blocks.iter_mut().map(Block::Closed).collect()
    }

    /// Those of `blocks` whose places `which` lists, in order.
    fn some_of<'b>(blocks: &'b mut [Self], which: &[usize]) -> impl Iterator<Item = Block<'b, T>> {
        let mut which = which.iter().peekable();
        blocks.iter_mut().enumerate().filter_map(move |(k, block)| {
            which.next_if_eq(&&k)?;
            Some(match block {
                Block::Closed(block) => Block::Closed(block),
                Block::Open(values) => Block::Open(values),
            })
        })
    }

    #[inline]
    fn values(&self) -> &[T] {
        match self {
            Block::Closed(block) => block,
            Block::Open(values) => values,
        }
    }

    /// Its values to change, copied first if they're shared. Only the first
    /// write to it asks whether they are, which takes an atomic operation.
    #[inline]
    fn values_mut(&mut self) -> &mut [T] {
        if let Block::Closed(_) = self {
            self.open();
        }
        match self {
            Block::Open(values) => values,
            Block::Closed(_) => unreachable!("just opened"),
        }
    }

    #[cold]
    fn open(&mut self) {
        // The borrow has to be moved out of `self` to last as long as `'a`,
        // so something takes its place meanwhile.
        if let Block::Closed(block) = std::mem::replace(self, Block::Open(&mut [])) {
            *self = Block::Open(Arc::make_mut(block));
        }
    }
}

/// A [`Column`] opened for changing its values, not how many there are: a
/// field of [`SplatsMut`](crate::SplatsMut).
///
/// Writing a splat far from those the edit named panics in debug builds, as
/// the renderer wouldn't show it (it's checked by [`DirtyChunks::CHUNK`]).
#[derive(Debug)]
pub struct ColumnMut<'a, T> {
    blocks: Vec<Block<'a, T>>,
    /// The first block's first splat: 0, or more in one of its
    /// [`ColumnMut::parts`].
    start: usize,
    len: usize,
    opened: Opened,
}

impl<'a, T: Copy> ColumnMut<'a, T> {
    pub(crate) fn new(column: &'a mut Column<T>, opened: Opened) -> Self {
        Self {
            len: column.len(),
            start: 0,
            blocks: Block::all_of(&mut column.values),
            opened,
        }
    }

    /// The blocks `which` lists, in order, each opened apart from the rest,
    /// so that threads can write to one each. Splats keep their indices.
    pub(crate) fn parts(&mut self, which: &[usize]) -> impl Iterator<Item = ColumnMut<'_, T>> {
        let (len, opened) = (self.len, &self.opened);
        let mut blocks = Block::some_of(&mut self.blocks, which);
        which.iter().map(move |block| ColumnMut {
            blocks: blocks.next().into_iter().collect(),
            start: block * BLOCK,
            len,
            opened: opened.clone(),
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Every value, to change: only for an edit of all splats
    /// ([`Touch::All`](crate::Touch::All)).
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        for chunk in (self.start..self.len).step_by(DirtyChunks::CHUNK) {
            self.opened.check(chunk);
        }
        let blocks = self.blocks.iter_mut();
        blocks
            .flat_map(Block::values_mut)
            .take(self.len - self.start)
    }
}

impl<T: Copy> Index<usize> for ColumnMut<'_, T> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        assert!(i < self.len, "splat {i} of {}", self.len);
        &self.blocks[(i - self.start) >> SHIFT].values()[i % BLOCK]
    }
}

impl<T: Copy> IndexMut<usize> for ColumnMut<'_, T> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        self.opened.check(i);
        assert!(i < self.len, "splat {i} of {}", self.len);
        &mut self.blocks[(i - self.start) >> SHIFT].values_mut()[i % BLOCK]
    }
}

/// [`Rows`] opened for changing their values, as [`ColumnMut`] is a column.
#[derive(Debug)]
pub struct RowsMut<'a, T> {
    blocks: Vec<Block<'a, T>>,
    /// As [`ColumnMut`]'s.
    start: usize,
    /// Values in all.
    len: usize,
    width: usize,
    opened: Opened,
}

impl<'a, T: Copy> RowsMut<'a, T> {
    pub(crate) fn new(rows: &'a mut Rows<T>, opened: Opened) -> Self {
        Self {
            len: rows.value_count(),
            width: rows.width,
            start: 0,
            blocks: Block::all_of(&mut rows.values),
            opened,
        }
    }

    /// Some blocks, each apart, as [`ColumnMut::parts`].
    pub(crate) fn parts(&mut self, which: &[usize]) -> impl Iterator<Item = RowsMut<'_, T>> {
        let (len, width, opened) = (self.len, self.width, &self.opened);
        let mut blocks = Block::some_of(&mut self.blocks, which);
        // Rows of no values have no blocks, but parts all the same.
        which.iter().map(move |block| RowsMut {
            blocks: blocks.next().into_iter().collect(),
            start: block * BLOCK,
            len,
            width,
            opened: opened.clone(),
        })
    }

    /// Values per splat.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Splat `i`'s values.
    #[inline]
    pub fn row(&self, i: usize) -> &[T] {
        assert!((i + 1) * self.width <= self.len, "splat {i} past the last");
        if self.width == 0 {
            return &[];
        }
        let start = (i % BLOCK) * self.width;
        &self.blocks[(i - self.start) >> SHIFT].values()[start..start + self.width]
    }

    /// Splat `i`'s values, to change.
    #[inline]
    pub fn row_mut(&mut self, i: usize) -> &mut [T] {
        assert!((i + 1) * self.width <= self.len, "splat {i} past the last");
        if self.width == 0 {
            return &mut [];
        }
        self.opened.check(i);
        let start = (i % BLOCK) * self.width;
        &mut self.blocks[(i - self.start) >> SHIFT].values_mut()[start..start + self.width]
    }
}
