//! The web app's allocator: dlmalloc, as std's is there, but asking the
//! browser for memory in big steps.
//!
//! Memory shared with workers is slow to grow: each has to hear of it. It
//! grows with the allocator's lock taken, for which the other threads spin,
//! as the UI thread may not wait. std's grows by what's asked for, 64 KiB at
//! the least, so a scene's splats, in blocks not much bigger than that, take
//! thousands of steps, and the threads that fill them spend their time
//! spinning.

use std::alloc::{GlobalAlloc, Layout};
use std::arch::wasm32::memory_grow;
use std::cell::UnsafeCell;
use std::hint::spin_loop;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use dlmalloc::Dlmalloc;

/// wasm's unit of memory.
const PAGE: usize = 64 << 10;

/// Pages to grow by at the least. What's unused of them stays the app's, so
/// it's little beside the scenes for which the number of steps matters.
const STEP: usize = (32 << 20) / PAGE;

#[global_allocator]
static MEMORY: Memory = Memory {
    taken: AtomicBool::new(false),
    heap: UnsafeCell::new(Dlmalloc::new_with_allocator(Browser)),
};

/// Where dlmalloc gets its memory.
struct Browser;

// SAFETY: `alloc` gives out pages that `memory.grow` has just added, which
// nothing else has, and none is ever taken back.
unsafe impl dlmalloc::Allocator for Browser {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let needed = size.div_ceil(PAGE);
        // Near the end of what the browser gives, a step may be too much
        // where what's needed isn't.
        let grown = [needed.max(STEP), needed].into_iter().find_map(|pages| {
            let start = memory_grow::<0>(pages);
            (start != usize::MAX).then_some((start * PAGE, pages * PAGE))
        });
        match grown {
            // The end of the last page is past the last address, which a
            // pointer can't hold: leave out the memory's last few bytes.
            Some((start, size)) if start.wrapping_add(size) == 0 => {
                (start as *mut u8, size - 16, 0)
            }
            Some((start, size)) => (start as *mut u8, size, 0),
            None => (null_mut(), 0, 0),
        }
    }

    fn remap(&self, _: *mut u8, _: usize, _: usize, _: bool) -> *mut u8 {
        null_mut()
    }

    fn free_part(&self, _: *mut u8, _: usize, _: usize) -> bool {
        false
    }

    fn free(&self, _: *mut u8, _: usize) -> bool {
        false
    }

    fn can_release_part(&self, _: u32) -> bool {
        false
    }

    fn allocates_zeros(&self) -> bool {
        true
    }

    fn page_size(&self) -> usize {
        PAGE
    }
}

struct Memory {
    taken: AtomicBool,
    heap: UnsafeCell<Dlmalloc<Browser>>,
}

// SAFETY: `heap` is only reached through `Memory::with`, a thread at a time.
unsafe impl Sync for Memory {}

impl Memory {
    /// Runs `f` on the heap once no other thread does. `f` may not allocate.
    fn with<T>(&self, f: impl FnOnce(&mut Dlmalloc<Browser>) -> T) -> T {
        while self.taken.swap(true, Ordering::Acquire) {
            spin_loop();
        }
        // SAFETY: `taken` was free and is now this thread's.
        let result = f(unsafe { &mut *self.heap.get() });
        self.taken.store(false, Ordering::Release);
        result
    }
}

// SAFETY: dlmalloc keeps what `GlobalAlloc` asks for, and is given the sizes
// and alignments its caller vouches for.
unsafe impl GlobalAlloc for Memory {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|heap| unsafe { heap.malloc(layout.size(), layout.align()) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.with(|heap| unsafe { heap.calloc(layout.size(), layout.align()) })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with(|heap| unsafe { heap.free(ptr, layout.size(), layout.align()) });
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        self.with(|heap| unsafe { heap.realloc(ptr, layout.size(), layout.align(), size) })
    }
}
