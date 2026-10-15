//! Spreading work (meshing, decimation) over threads (one on the web, where there are none).

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::progress::{Cancelled, Span};

/// Number of threads to spread work over (1 on the web, where there are none).
pub(crate) fn thread_count() -> usize {
    if cfg!(target_arch = "wasm32") {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
}

/// Runs `work` on each item, spread over threads where there are several.
pub(crate) fn parallel<T: Send>(
    items: &mut [T],
    work: impl Fn(&mut T) -> Result<(), Cancelled> + Sync,
) -> Result<(), Cancelled> {
    let threads = thread_count().min(items.len());
    if threads <= 1 {
        return items.iter_mut().try_for_each(work);
    }
    // The threads take items from a shared queue until it's empty. A
    // scoped thread may borrow local data (`items`, `work`), since the
    // scope waits for all its threads before it returns.
    let queue = Mutex::new(items.iter_mut());
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    loop {
                        let next = queue.lock().unwrap().next();
                        match next {
                            Some(item) => work(item)?,
                            None => return Ok(()),
                        }
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .try_for_each(|h| h.join().expect("meshing thread panicked"))
    })
}

/// Runs `work(first_plane, samples)` on slabs of whole z planes of `data`,
/// reporting the share of slabs done to `progress`.
pub(crate) fn for_each_slab<T: Send>(
    data: &mut [T],
    plane: usize,
    progress: Span,
    work: impl Fn(usize, &mut [T]) -> Result<(), Cancelled> + Sync,
) -> Result<(), Cancelled> {
    let planes = data.len() / plane;
    // More slabs than threads, so threads that finish early take more.
    let per = planes.div_ceil(thread_count() * 8).max(1);
    let mut slabs: Vec<(usize, &mut [T])> = data
        .chunks_mut(per * plane)
        .enumerate()
        .map(|(k, s)| (k * per, s))
        .collect();
    let total = slabs.len().max(1);
    let done = AtomicUsize::new(0);
    parallel(&mut slabs, |(z0, slab)| {
        work(*z0, slab)?;
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.set(d as f32 / total as f32)
    })
}

/// Runs `work(first_index, items)` on chunks of `data`, reporting the share
/// done to `progress`.
pub(crate) fn for_each_chunk<T: Send>(
    data: &mut [T],
    progress: Span,
    work: impl Fn(usize, &mut [T]) + Sync,
) -> Result<(), Cancelled> {
    const CHUNK: usize = 4096;
    let mut chunks: Vec<(usize, &mut [T])> = data
        .chunks_mut(CHUNK)
        .enumerate()
        .map(|(k, c)| (k * CHUNK, c))
        .collect();
    let total = chunks.len().max(1);
    let done = AtomicUsize::new(0);
    parallel(&mut chunks, |(first, items)| {
        work(*first, items);
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.set(d as f32 / total as f32)
    })
}
