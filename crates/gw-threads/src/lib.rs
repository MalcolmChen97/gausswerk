//! Threads for Gausswerk, natively and on the web.
//!
//! - [`spawn`] runs work away from the calling thread: on a thread of its
//!   own natively, or in the threaded web build on a Web Worker that shares
//!   the wasm memory (`worker.js`).
//! - Parallel loops use [rayon]. In work started with [`spawn`] they run on
//!   the background pool: rayon serves calls from outside a pool only after
//!   the work already in it, so a long job doesn't hold up the UI thread's
//!   loops. Everywhere else they run on rayon's global pool: natively one
//!   thread per core, on the web just the calling thread (the browser's UI
//!   thread may not wait for workers).
//!
//! `cfg(threads)` (set by `build.rs`) says whether there are other threads:
//! always natively, on the web only in the threaded build. Without them
//! there is no [`spawn`], and rayon runs everything on the calling thread.
//!
//! On the web the UI thread may never wait for a lock (the browser traps
//! `memory.atomic.wait` there), so work handed to [`spawn`] must not share a
//! `Mutex` with the UI: send results back through a channel instead.

/// The work handed to [`spawn`] panicked (on the web: or its worker failed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crashed;

/// `Send` natively, where [`spawn`]'s `done` runs on the new thread; any type
/// on the web, where it runs on the thread that called `spawn` (so it may
/// hold an `egui::Context`, which isn't `Send` there). The blanket `impl`s
/// give the trait to every type that meets the bound, which makes it an
/// alias for the bound.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T> MaybeSend for T {}

/// Runs `work` on a new thread, with its parallel loops on the background
/// pool, then calls `done`: natively on the new thread, on the web on this
/// one once it's back in its event loop (call `spawn` from the UI thread).
#[cfg(threads)]
pub fn spawn(
    work: impl FnOnce() + Send + 'static,
    done: impl FnOnce(Result<(), Crashed>) + MaybeSend + 'static,
) {
    let pool = background_pool();
    let work = move || {
        // `AssertUnwindSafe`: nothing `work` leaves half-done is used after
        // it panics; `done` only hears that it crashed.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool.install(work)))
            .map_err(|_| Crashed)
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || done(work()));
    #[cfg(target_arch = "wasm32")]
    web::spawn(Box::new(work), Box::new(done), true);
}

/// The pool [`spawn`]'s work runs on (with its parallel loops), a thread per
/// core, started by the first `spawn`.
#[cfg(all(threads, not(target_arch = "wasm32")))]
fn background_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .thread_name(|i| format!("background {i}"))
            .build()
            .expect("can't start the background threads")
    })
}

#[cfg(all(threads, target_arch = "wasm32"))]
use web::background_pool;

#[cfg(all(threads, target_arch = "wasm32"))]
mod web {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    use rayon::{ThreadPool, ThreadPoolBuilder};
    use wasm_bindgen::prelude::*;

    use super::Crashed;

    /// Work for a worker: a boxed closure. A trait object (`dyn`) has no size
    /// known at compile time, so it lives behind a pointer; boxing it again
    /// gives a thin pointer (one `usize`) that can pass through JavaScript.
    type Work = Box<dyn FnOnce() -> Result<(), Crashed> + Send>;
    type Done = Box<dyn FnOnce(Result<(), Crashed>)>;

    #[wasm_bindgen(module = "/src/worker.js")]
    extern "C" {
        fn spawn_worker(
            glue: &str,
            module: &JsValue,
            memory: &JsValue,
            work: usize,
            done: JsValue,
            job: bool,
        );
        fn hardware_concurrency() -> usize;
    }

    #[wasm_bindgen]
    extern "C" {
        /// The URL of the wasm-bindgen glue (this reads `import.meta.url` in
        /// it), which each worker imports.
        #[wasm_bindgen(thread_local_v2, js_namespace = ["import", "meta"], js_name = url)]
        static GLUE: String;
    }

    /// Runs `work` on a worker, then `done` on this thread. `job`: a worker
    /// for [`super::spawn`], which may be one an earlier job left idle (one
    /// that isn't is the pool's, always new).
    pub fn spawn(work: Work, done: Done, job: bool) {
        let work = Box::into_raw(Box::new(work)) as usize;
        // Called once, on this thread, when the worker has finished (`ok`)
        // or failed. A worker that fails leaks `work`: it may have been
        // half run, so it can't be dropped safely here.
        let done =
            Closure::once_into_js(move |ok: bool| done(if ok { Ok(()) } else { Err(Crashed) }));
        let (module, memory) = (wasm_bindgen::module(), wasm_bindgen::memory());
        GLUE.with(|glue| spawn_worker(glue, &module, &memory, work, done, job));
    }

    /// Runs the work [`spawn`] handed to a worker (`worker.js` calls it);
    /// `false` if it crashed.
    #[wasm_bindgen]
    pub fn gw_threads_run(work: usize) -> bool {
        // SAFETY: `work` came from `Box::into_raw` in `spawn` and is taken
        // back exactly once, by the one worker it was sent to.
        let work = unsafe { Box::from_raw(work as *mut Work) };
        work().is_ok()
    }

    thread_local! {
        /// The background pool and its number. It lives on the UI thread,
        /// which starts its workers: a worker's would end with it.
        static POOL: RefCell<Option<(u32, Arc<ThreadPool>)>> = const { RefCell::new(None) };
        static POOLS_STARTED: Cell<u32> = const { Cell::new(0) };
    }

    /// The background pool, started if there is none. With `panic = abort`
    /// (wasm-bindgen can't unwind with our dependencies), a panic traps its
    /// worker, which leaves the pool short and the work waiting on that
    /// worker hanging: `worker.js` then ends the jobs running, as crashed,
    /// and the next one gets a new pool.
    pub fn background_pool() -> Arc<ThreadPool> {
        POOL.with_borrow_mut(|pool| {
            let (_, threads) = pool.get_or_insert_with(|| {
                let id = POOLS_STARTED.get();
                POOLS_STARTED.set(id + 1);
                (id, Arc::new(start_pool(id)))
            });
            Arc::clone(threads)
        })
    }

    fn start_pool(id: u32) -> ThreadPool {
        // Rayon's global pool gets just this thread, so the UI thread's
        // parallel loops run on it. Started by a worker, its first user, it
        // would leave them waiting for that worker.
        let _ = ThreadPoolBuilder::new()
            .num_threads(1)
            .use_current_thread()
            .build_global();
        ThreadPoolBuilder::new()
            .num_threads(hardware_concurrency().max(1))
            .spawn_handler(move |thread| {
                let work = Box::new(move || {
                    thread.run();
                    Ok(())
                });
                let done = Box::new(move |result: Result<(), Crashed>| {
                    if result.is_err() {
                        log::error!("a background worker crashed");
                        POOL.with_borrow_mut(|pool| {
                            if pool.as_ref().is_some_and(|(p, _)| *p == id) {
                                *pool = None;
                            }
                        });
                    }
                });
                spawn(work, done, false);
                Ok(())
            })
            .build()
            .expect("can't start the background workers")
    }
}

#[cfg(all(test, threads))]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn spawn_runs_work_on_the_background_pool() {
        let (tx, rx) = mpsc::channel();
        let report = tx.clone();
        spawn(
            move || {
                let _ = tx.send(rayon::current_thread_index().is_some());
            },
            move |result| {
                let _ = report.send(result.is_ok());
            },
        );
        assert_eq!(rx.recv(), Ok(true), "the work ran on a pool thread");
        assert_eq!(rx.recv(), Ok(true), "it finished");
    }

    #[test]
    fn a_panic_reports_a_crash() {
        let (tx, rx) = mpsc::channel();
        spawn(
            || panic!("on purpose"),
            move |result| {
                let _ = tx.send(result);
            },
        );
        assert_eq!(rx.recv(), Ok(Err(Crashed)));
    }
}
