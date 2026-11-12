//! Threads for Gausswerk, natively and on the web.
//!
//! - [`spawn`] runs work away from the calling thread: on a thread of its
//!   own natively, or in the threaded web build on a Web Worker that shares
//!   the wasm memory (`worker.js`).
//! - Parallel loops use [rayon]. In work started with [`spawn`] they run on
//!   the background pool: rayon serves calls from outside a pool only after
//!   the work already in it, so a long job doesn't hold up the UI thread's
//!   loops. The UI thread's run on a pool of their own, a thread per core:
//!   natively rayon's global pool; on the web the one [`start`] makes, of
//!   the UI thread and workers.
//!
//! `cfg(threads)` (set by `build.rs`) says whether there are other threads:
//! always natively, on the web only in the threaded build. Without them
//! there is no [`spawn`], and rayon runs everything on the calling thread.
//!
//! On the web the UI thread may never wait for a lock (the browser traps
//! `memory.atomic.wait` there). Rayon's own waits spin there instead
//! (`wasm_sync`), but a `std::sync::Mutex`, `OnceLock` or channel `recv`
//! that the UI thread finds taken traps it. So work handed to [`spawn`] must
//! not share a `Mutex` with the UI (send results back through a channel),
//! and a parallel loop the UI thread runs must not lock one either: its
//! pieces run on workers at the same time.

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

/// Gives the calling thread's parallel loops a thread per core. Call it once,
/// on the UI thread, before anything else uses rayon. Only the threaded web
/// build needs it: there the UI thread joins a pool with a worker per other
/// core (rayon's global pool can't have workers: making it would wait for
/// them to start, which they can't while the UI thread waits). Elsewhere it
/// does nothing; natively rayon's global pool has a thread per core.
///
/// On the web a worker that traps during one of the UI thread's loops (a
/// panic: the web build can't unwind) leaves the UI thread waiting for it
/// for good, as a panic on the UI thread itself would stop the app.
pub fn start() {
    #[cfg(all(threads, target_arch = "wasm32"))]
    web::start();
}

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
pub use web::{Own, spawn_own};

#[cfg(all(threads, target_arch = "wasm32"))]
mod web {
    use std::cell::{Cell, RefCell};
    use std::pin::Pin;
    use std::sync::Arc;

    use rayon::{ThreadPool, ThreadPoolBuilder};
    use wasm_bindgen::prelude::*;

    use super::Crashed;

    /// Work for a worker: a boxed closure. A trait object (`dyn`) has no size
    /// known at compile time, so it lives behind a pointer; boxing it again
    /// gives a thin pointer (one `usize`) that can pass through JavaScript.
    type Work = Box<dyn FnOnce() -> Result<(), Crashed> + Send>;
    type Done = Box<dyn FnOnce(Result<(), Crashed>)>;

    /// [`spawn_own`]'s work: it makes a future, on the worker.
    type OwnWork = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()>>> + Send>;

    #[wasm_bindgen(module = "/src/worker.js")]
    extern "C" {
        /// Returns the function that ends the worker.
        fn spawn_worker(
            glue: &str,
            module: &JsValue,
            memory: &JsValue,
            work: usize,
            done: JsValue,
            kind: &str,
        ) -> js_sys::Function;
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
        start_worker(work, done, if job { "job" } else { "pool" });
    }

    /// Starts a worker on `work` (a pointer to a boxed [`Work`] or
    /// [`OwnWork`], as `kind` says) and returns what ends it.
    fn start_worker(work: usize, done: Done, kind: &str) -> js_sys::Function {
        // Called once, on this thread, when the worker has finished (`ok`)
        // or failed. A worker that fails leaks `work`: it may have been
        // half run, so it can't be dropped safely here.
        let done =
            Closure::once_into_js(move |ok: bool| done(if ok { Ok(()) } else { Err(Crashed) }));
        let (module, memory) = (wasm_bindgen::module(), wasm_bindgen::memory());
        GLUE.with(|glue| spawn_worker(glue, &module, &memory, work, done, kind))
    }

    /// A worker of its own, from [`spawn_own`]. Dropping this leaves it
    /// running.
    pub struct Own {
        end: js_sys::Function,
    }

    impl Own {
        /// Ends the worker at once, wherever it is in its work (its `done`
        /// hears it crashed). Anything it holds stays held: a lock in the
        /// shared memory stays locked, and what it owns is leaked.
        pub fn terminate(&self) {
            let _ = self.end.call0(&JsValue::NULL);
        }
    }

    /// Starts a worker of its own that runs the future `make` makes there,
    /// in its event loop, so it can wait for the browser (and other threads'
    /// wakers wake it), then calls `done` on this thread. Its parallel loops
    /// run on it alone. Call it from the UI thread: a worker's own workers
    /// end with it.
    pub fn spawn_own<F>(
        make: impl FnOnce() -> F + Send + 'static,
        done: impl FnOnce(Result<(), Crashed>) + 'static,
    ) -> Own
    where
        F: Future<Output = ()> + 'static,
    {
        let work: OwnWork = Box::new(move || Box::pin(make()));
        let work = Box::into_raw(Box::new(work)) as usize;
        Own {
            end: start_worker(work, Box::new(done), "own"),
        }
    }

    /// Starts the future of the work [`spawn_own`] handed to a worker
    /// (`worker.js` calls it): the promise resolves when it's done.
    #[wasm_bindgen]
    pub fn gw_threads_run_own(work: usize) -> js_sys::Promise {
        // SAFETY: as in `gw_threads_run`, from `spawn_own`.
        let make = unsafe { Box::from_raw(work as *mut OwnWork) };
        // This thread alone, for good: rayon's loops on it then run on it,
        // rather than going to the global pool (which on the web may be
        // the UI thread alone, busy in its event loop).
        match ThreadPoolBuilder::new()
            .num_threads(1)
            .use_current_thread()
            .build()
        {
            Ok(pool) => std::mem::forget(pool),
            Err(e) => log::warn!("a worker's parallel loops have no pool: {e}"),
        }
        wasm_bindgen_futures::future_to_promise(async move {
            make().await;
            Ok(JsValue::TRUE)
        })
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

    /// See [`super::start`]: the UI thread becomes thread 0 of a pool of a
    /// thread per core, so its parallel loops run there. It runs pieces of
    /// them itself, and while it waits for the workers' pieces rayon spins
    /// (`web_spin_lock`) instead of trapping. The workers start once the UI
    /// thread is back in its event loop; until then it runs whole loops
    /// alone, as nothing takes its pieces.
    pub fn start() {
        let pool = with_workers(
            ThreadPoolBuilder::new()
                .num_threads(hardware_concurrency().max(1))
                .use_current_thread(),
            || log::error!("a worker of the UI thread's pool crashed"),
        );
        match pool {
            // The UI thread belongs to it from now on, through a
            // thread-local of rayon's: it must never be dropped.
            Ok(pool) => {
                log::info!(
                    "the UI thread's parallel loops have {} threads",
                    pool.current_num_threads()
                );
                std::mem::forget(pool);
            }
            Err(e) => log::warn!("the UI thread's parallel loops run on it alone: {e}"),
        }
    }

    fn start_pool(id: u32) -> ThreadPool {
        // Without `start`, rayon's global pool gets just this thread, so the
        // UI thread's parallel loops run on it. Started by a worker, its
        // first user, it would leave them waiting for that worker. After
        // `start` this fails harmlessly: the UI thread is in a pool already.
        let _ = ThreadPoolBuilder::new()
            .num_threads(1)
            .use_current_thread()
            .build_global();
        with_workers(
            ThreadPoolBuilder::new().num_threads(hardware_concurrency().max(1)),
            move || {
                log::error!("a background worker crashed");
                POOL.with_borrow_mut(|pool| {
                    if pool.as_ref().is_some_and(|(p, _)| *p == id) {
                        *pool = None;
                    }
                });
            },
        )
        .expect("can't start the background workers")
    }

    /// Builds the pool `builder` describes with a worker per thread (but the
    /// UI thread, if it's `use_current_thread`). `crashed` runs on this
    /// thread for each worker that fails.
    fn with_workers(
        builder: ThreadPoolBuilder,
        crashed: impl Fn() + Clone + 'static,
    ) -> Result<ThreadPool, rayon::ThreadPoolBuildError> {
        builder
            .spawn_handler(move |thread| {
                let work = Box::new(move || {
                    thread.run();
                    Ok(())
                });
                let crashed = crashed.clone();
                let done = Box::new(move |result: Result<(), Crashed>| {
                    if result.is_err() {
                        crashed();
                    }
                });
                spawn(work, done, false);
                Ok(())
            })
            .build()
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
