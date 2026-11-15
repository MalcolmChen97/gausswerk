//! Parallel loops over slabs and chunks that report their progress. They
//! run on rayon's threads: those of the pool the caller runs on (in the app,
//! the background pool for jobs; see `gw_threads`), or its global pool.

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;

use crate::progress::{Cancelled, Span};

/// Runs `work(first_plane, samples)` on slabs of whole z planes of `data`,
/// reporting the share of slabs done to `progress`.
pub fn for_each_slab<T: Send>(
    data: &mut [T],
    plane: usize,
    progress: Span,
    work: impl Fn(usize, &mut [T]) -> Result<(), Cancelled> + Sync,
) -> Result<(), Cancelled> {
    let planes = data.len() / plane;
    // More slabs than threads, so threads that finish early take more.
    let per = planes.div_ceil(rayon::current_num_threads() * 8).max(1);
    let total = planes.div_ceil(per).max(1);
    let done = AtomicUsize::new(0);
    data.par_chunks_mut(per * plane)
        .enumerate()
        .try_for_each(|(k, slab)| {
            work(k * per, slab)?;
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            progress.set(d as f32 / total as f32)
        })
}

/// Runs `work(first_index, items)` on chunks of `data`, reporting the share
/// done to `progress`.
pub fn for_each_chunk<T: Send>(
    data: &mut [T],
    progress: Span,
    work: impl Fn(usize, &mut [T]) + Sync,
) -> Result<(), Cancelled> {
    const CHUNK: usize = 4096;
    let total = data.len().div_ceil(CHUNK).max(1);
    let done = AtomicUsize::new(0);
    data.par_chunks_mut(CHUNK)
        .enumerate()
        .try_for_each(|(k, items)| {
            work(k * CHUNK, items);
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            progress.set(d as f32 / total as f32)
        })
}
