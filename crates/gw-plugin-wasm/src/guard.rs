//! Ending a plugin's worker on the web while a call runs on, an endless loop
//! say, without changing the plugin's code.
//!
//! The browser can stop a worker anywhere, but these share the app's memory:
//! one stopped in the app's code may hold a lock (the allocator's, for one),
//! which would stay locked for good. One stopped in the plugin's code holds
//! none, as the plugin has a memory of its own and the host makes no call
//! into it with a lock held (it mustn't). So the worker keeps, in a word the page sees,
//! whose code it runs, and the page ends it only in the plugin's: the page
//! moves the word on from there to "ended" in one atomic step, after which
//! the worker, should it reach the app's code before the browser stops it
//! (Chromium takes two seconds), waits there instead of entering.
//!
//! The word changes where code crosses over: the browser's own functions
//! that the engine calls plugins through, and the functions it hands them,
//! are wrapped on the worker (`guard.js`). A crossing it doesn't know leaves
//! the word at the app's, so the worker isn't ended.
//!
//! A worker ended never drops what it held. What may be big is left to the
//! page ([`leave`]); its stack and the engine's own data stay.

use std::cell::{OnceCell, UnsafeCell};
use std::sync::Arc;
use std::sync::atomic::AtomicI32;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use js_sys::Promise;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};

/// [`Guard::state`]'s values, as `guard.js` has them.
const IN_APP: i32 = 0;
const IN_PLUGIN: i32 = 1;
const ENDED: i32 = 2;

#[wasm_bindgen(module = "/src/guard.js")]
extern "C" {
    fn guard(memory: &JsValue, at: usize);
}

/// Something a call holds on the worker, for the page to drop if it ends it.
struct Left {
    at: *mut (),
    drop: unsafe fn(*mut ()),
}

/// What a plugin's worker and the page share about ending it.
pub(crate) struct Guard {
    /// Whose code the worker runs.
    state: AtomicI32,
    left: UnsafeCell<Vec<Left>>,
}

// SAFETY: `left` is the worker's alone, which touches it only in the app's
// code, until the page has moved `state` to `ENDED`; then the worker runs
// none of that code any more, and it's the page's alone. What it points to
// may be dropped on the page (`leave` asks for it).
unsafe impl Send for Guard {}
unsafe impl Sync for Guard {}

thread_local! {
    /// On a plugin's worker: its guard.
    static GUARD: OnceCell<Arc<Guard>> = const { OnceCell::new() };
}

impl Guard {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: AtomicI32::new(IN_APP),
            left: UnsafeCell::default(),
        })
    }

    /// Guards this worker. Call it once, before the worker makes an engine.
    pub(crate) fn stand(self: &Arc<Self>) {
        // The worker keeps the guard, so the word stays where it is for as
        // long as the worker may look at it: for good, if it's ended.
        if GUARD.with(|g| g.set(Arc::clone(self))).is_ok() {
            guard(&wasm_bindgen::memory(), self.state.as_ptr() as usize);
        }
    }

    /// On the page: keeps the worker from ever running the app's code again,
    /// and drops what its call held, if it's in the plugin's code now.
    /// `false` if it isn't.
    fn close(&self) -> bool {
        if (self.state)
            .compare_exchange(IN_PLUGIN, ENDED, SeqCst, SeqCst)
            .is_err()
        {
            return false;
        }
        // SAFETY: the worker runs none of the app's code from now on, so
        // `left` is this thread's.
        let left = std::mem::take(unsafe { &mut *self.left.get() });
        // The last left first, as locals are.
        for Left { at, drop } in left.into_iter().rev() {
            // SAFETY: `leave`'s caller vouched for the value while it's
            // left, and the worker never gets to dropping it itself.
            unsafe { drop(at) };
        }
        true
    }
}

/// Leaves `value` to the page to drop, should it end this worker, until
/// what's returned is dropped. Does nothing on a thread without a guard.
///
/// # Safety
///
/// `value` must stay where it is, and valid, until then, and be fit to drop
/// on another thread, as what's `Send` is. The calls into the plugin made
/// meanwhile are where it may be dropped: this thread never runs on then.
#[must_use]
pub(crate) unsafe fn leave<T>(value: *mut T) -> Leaving {
    unsafe fn drop<T>(at: *mut ()) {
        // SAFETY: `at` is `leave`'s `value`.
        unsafe { std::ptr::drop_in_place(at.cast::<T>()) };
    }
    let left = Left {
        at: value.cast(),
        drop: drop::<T>,
    };
    with_left(|all| all.push(left));
    Leaving
}

/// A value [`leave`] left, until this is dropped (in the reverse order, as
/// locals are).
pub(crate) struct Leaving;

impl Drop for Leaving {
    fn drop(&mut self) {
        with_left(|all| {
            all.pop();
        });
    }
}

fn with_left(f: impl FnOnce(&mut Vec<Left>)) {
    GUARD.with(|guard| {
        if let Some(guard) = guard.get() {
            // SAFETY: this is the worker, in the app's code, so `left` is
            // this thread's; `f` (above) doesn't come back here.
            f(unsafe { &mut *guard.left.get() });
        }
    });
}

/// A plugin's worker, as the page holds it.
pub(crate) struct Guarded {
    pub guard: Arc<Guard>,
    pub worker: gw_threads::Worker,
}

/// How often the page looks whether a worker can be ended.
const LOOK: Duration = Duration::from_millis(250);

impl Guarded {
    /// On the page: ends the worker, whose call was given up, unless it's
    /// done within `patience` and a moment more: a call that asks the host
    /// for something traps there (`worker::wanted`), and cleans up.
    pub(crate) fn end(self, name: String, patience: Duration) {
        let Self { guard, worker } = self;
        spawn_local(async move {
            pause(patience).await;
            loop {
                pause(LOOK).await;
                if worker.is_done() {
                    return;
                }
                if guard.close() {
                    log::info!("{name}: ended its worker, in a call that ran on");
                    worker.end();
                    return;
                }
            }
        });
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = setTimeout)]
    fn set_timeout(then: &js_sys::Function, ms: i32) -> JsValue;
}

/// A promise the browser keeps after `time`.
pub(crate) fn after(time: Duration) -> Promise {
    Promise::new(&mut |resolve, _| {
        set_timeout(&resolve, time.as_millis() as i32);
    })
}

async fn pause(time: Duration) {
    let _ = JsFuture::from(after(time)).await;
}
