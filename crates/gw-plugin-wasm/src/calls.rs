//! A plugin's calls, made on a thread of its own.
//!
//! A started plugin's store (its instance, memory and host state) lives on
//! a thread that does nothing but run what the UI's side sends it, in the
//! order sent: the UI never waits for a plugin, whatever it does or however
//! long it takes (up to its time limit). Each call takes the document with
//! it as a [`Snapshot`](gw_plugin_api::gw_core::Snapshot), which copies nothing, and hands its answer to a
//! closure that sends it back through a channel (see `answer.rs`); then the
//! thread wakes the UI, so the frame that uses the answer comes without
//! waiting for input.
//!
//! A `Store` may be moved to another thread (it's `Send`) but not shared,
//! which is why it moves to this thread for good and only closures cross.
//!
//! On wcmp (the web) a store holds the browser's objects, which stay on the
//! thread that made them. In the threaded build that's a worker, where the
//! plugin is started (`calls/worker.rs`). In the single-threaded one (and
//! natively, for the tests) there is no such thread: the calls are made as
//! they're sent, on the UI thread, and their answers delivered the same way,
//! so the rest of the host doesn't change, and the UI waits for them. A call
//! there can't be stopped (see `CallMarks`).

#[cfg(all(wcmp, not(web_threads)))]
use std::cell::RefCell;
#[cfg(wcmp)]
use std::rc::Rc;
use std::sync::OnceLock;
#[cfg(not(wcmp))]
use std::sync::mpsc;
#[cfg(not(web_threads))]
use std::sync::{Arc, Condvar, Mutex};

#[cfg(not(web_threads))]
use gw_plugin_api::egui;

#[cfg(web_threads)]
pub(crate) use self::worker::Calls;
use crate::engine::Resource;
use crate::host::{self, Lent, LentDocument};
use crate::{CallError, Running, engine};

#[cfg(web_threads)]
pub(crate) mod worker;

/// Where calls into plugins are marked while they run, on the web, where a
/// call can't be stopped: one that ran over its time limit switches the
/// plugin off once it returns (`Running::call`), and one that never returns
/// (an endless loop) hangs the page, which the user closes, and leaves its
/// mark. The app keeps the
/// marks where they outlast the page, and switches off a plugin whose mark
/// it finds when it starts. Calls into one plugin don't overlap; another
/// plugin's may begin while one starts (instantiating waits for the
/// browser, so it isn't marked: what the plugin is asked then is).
#[cfg(wcmp)]
pub trait CallMarks {
    /// A call into the plugin `id` (as [`crate::Prepared::id`] says) begins.
    fn begin(&self, id: &str);
    /// It returned, or trapped.
    fn end(&self, id: &str);
}

/// A plugin's id, with where its calls are marked, if anywhere.
#[cfg(wcmp)]
#[derive(Clone)]
pub(crate) struct Marking {
    id: Rc<str>,
    marks: Option<Rc<dyn CallMarks>>,
}

#[cfg(wcmp)]
impl Marking {
    pub(crate) fn new(id: &str, marks: Option<Rc<dyn CallMarks>>) -> Self {
        Self {
            id: id.into(),
            marks,
        }
    }

    /// Marks a call, until what's returned is dropped (also when the call
    /// traps; not if it never returns).
    pub(crate) fn begin(&self) -> Marked {
        if let Some(marks) = &self.marks {
            marks.begin(&self.id);
        }
        Marked(self.clone())
    }
}

/// A call marked, until it's dropped.
#[cfg(wcmp)]
pub(crate) struct Marked(Marking);

#[cfg(wcmp)]
impl Drop for Marked {
    fn drop(&mut self) {
        if let Some(marks) = &self.0.marks {
            marks.end(&self.0.id);
        }
    }
}

/// What the plugin's thread and the UI's side both read.
pub(crate) struct Shared {
    /// The plugin's file name, to tag its log lines.
    pub name: String,
    /// Why the plugin was switched off, once it trapped. Never cleared, so
    /// a [`OnceLock`] (a `OnceCell` threads can share), which can lend out
    /// its contents for as long as it lives: `disabled_hint` returns a
    /// `&str` of it.
    pub broken: OnceLock<String>,
    /// The UI to wake when an answer has been sent, once known (the frame
    /// hook sets it).
    #[cfg(not(web_threads))]
    pub wake: OnceLock<egui::Context>,
    #[cfg(web_threads)]
    clock: worker::Clock,
}

/// Work for the plugin's thread: usually one call, with what to do with
/// its answer. `Box<dyn ..>`: closures of different types can go through
/// one channel as trait objects; `Send`, as they go to another thread.
#[cfg(not(wcmp))]
type Job = Box<dyn FnOnce(&mut Running, &Shared) + Send>;

/// The UI's side of a plugin's thread.
#[cfg(not(web_threads))]
pub(crate) struct Calls {
    #[cfg(not(wcmp))]
    jobs: mpsc::Sender<Job>,
    /// The plugin's store, on wcmp, where its calls are made as they're sent.
    #[cfg(wcmp)]
    running: RefCell<Running>,
    pub shared: Arc<Shared>,
}

#[cfg(not(web_threads))]
impl Calls {
    /// Starts the thread for plugin `name`, which owns `running` from now
    /// on and runs what's sent to it until this is dropped (the channel
    /// then closes, and the thread drops the store and ends).
    #[cfg(not(wcmp))]
    pub(crate) fn start(running: Running, name: String) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            name,
            broken: OnceLock::new(),
            wake: OnceLock::new(),
        });
        let (jobs, received) = mpsc::channel::<Job>();
        let theirs = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(format!("plugin {}", shared.name))
            .spawn(move || {
                let mut running = running;
                for job in received {
                    job(&mut running, &theirs);
                }
            })?;
        Ok(Self { jobs, shared })
    }

    /// Keeps `running` for plugin `name`'s calls, made as they're sent.
    #[cfg(wcmp)]
    pub(crate) fn start(running: Running, name: String) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            name,
            broken: OnceLock::new(),
            wake: OnceLock::new(),
        });
        Ok(Self {
            running: RefCell::new(running),
            shared,
        })
    }

    /// Runs `job` now, on wcmp. A job sent while another runs (which the
    /// host never does: calls are sent between frames) switches the plugin
    /// off rather than run inside it.
    #[cfg(wcmp)]
    pub(crate) fn submit(&self, job: impl FnOnce(&mut Running, &Shared) + Send + 'static) {
        let flight = Flight::start();
        match self.running.try_borrow_mut() {
            Ok(mut running) => job(&mut running, &self.shared),
            Err(_) => {
                let why = || "a call was sent while another ran".to_owned();
                self.shared.broken.get_or_init(why);
            }
        }
        if let Some(ui) = self.shared.wake.get() {
            ui.request_repaint();
        }
        drop(flight);
    }

    /// Sends `job` to the plugin's thread, to run after those sent before.
    /// Once it has run, the thread wakes the UI.
    #[cfg(not(wcmp))]
    pub(crate) fn submit(&self, job: impl FnOnce(&mut Running, &Shared) + Send + 'static) {
        let flight = Flight::start();
        let job: Job = Box::new(move |running, shared| {
            job(running, shared);
            if let Some(ui) = shared.wake.get() {
                ui.request_repaint();
            }
            drop(flight);
        });
        // Only if the thread has ended, which it does early only if the
        // host panicked in one of its calls. (The job, and its flight, are
        // dropped with the error.)
        if self.jobs.send(job).is_err() {
            let why = || "the thread it runs on stopped".to_owned();
            self.shared.broken.get_or_init(why);
        }
    }

    /// Why the plugin was switched off, if it was.
    pub(crate) fn broken(&self) -> Option<&str> {
        self.shared.broken.get().map(String::as_str)
    }

    /// Has answers sent from now on wake `ui`. Those sent before are picked
    /// up by one more frame. Called each frame.
    pub(crate) fn watch(&self, ui: &egui::Context) {
        let wake = &self.shared.wake;
        if wake.get().is_none() {
            wake.get_or_init(|| ui.clone());
            ui.request_repaint();
        }
    }
}

impl Calls {
    /// Makes a call into the plugin (`f`) on its thread, with `doc` lent
    /// to it, if any, stopping it after `ticks`, and hands `deliver` its
    /// answer there. A trap switches the plugin off.
    pub(crate) fn call<R>(
        &self,
        ticks: u64,
        doc: Option<Lent>,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<R> + Send + 'static,
        deliver: impl FnOnce(Result<R, CallError>) + Send + 'static,
    ) {
        self.submit(move |running, shared| {
            deliver(running.call(shared, ticks, doc.as_ref(), f));
        });
    }
}

impl Running {
    /// Makes a call into the plugin (`f`) with `doc` lent to it, if any,
    /// stopping it after `ticks`. A trap switches the plugin off. On the
    /// plugin's thread.
    pub(crate) fn call<R>(
        &mut self,
        shared: &Shared,
        ticks: u64,
        doc: Option<&Lent>,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<R>,
    ) -> Result<R, CallError> {
        if let Some(why) = shared.broken.get() {
            return Err(CallError::Trapped(why.clone()));
        }
        #[cfg(web_threads)]
        shared.clock.begin(crate::time_of(ticks));
        crate::deadline(&mut self.store, ticks);
        #[cfg(wcmp)]
        let (marked, started) = (self.marking.begin(), web_time::Instant::now());
        // A borrowed handle: the component model drops it when the call
        // returns, so the plugin can't keep the document.
        let handle = Resource::<LentDocument>::new_borrow(0);
        let result = match doc {
            Some(lent) => {
                self.store.data_mut().seen = lent.seen;
                host::DOCUMENT.set(&lent.doc, || f(self, handle))
            }
            None => f(self, handle),
        };
        // Not stopped at its limit, but switched off after it, as it would
        // have been.
        #[cfg(wcmp)]
        let result = {
            drop(marked);
            let (took, limit) = (started.elapsed(), crate::time_of(ticks));
            result.and_then(|answer| {
                if took <= limit {
                    return Ok(answer);
                }
                Err(engine::format_err!(
                    "it ran for {} ms, over its time limit of {} ms",
                    took.as_millis(),
                    limit.as_millis()
                ))
            })
        };
        #[cfg(web_threads)]
        shared.clock.end();
        result.map_err(|trap| {
            // With its cause, e.g. "wasm trap: interrupt".
            let why = engine::why(&trap);
            log::error!("{}: {why}", shared.name);
            CallError::Trapped(shared.broken.get_or_init(|| why).clone())
        })
    }
}

/// How many jobs have been sent to plugins' threads and not run yet, all
/// plugins together, for [`wait_for_calls`]. The UI only ever holds the
/// lock for a moment, as does a plugin's thread.
#[cfg(not(web_threads))]
static IN_FLIGHT: Mutex<usize> = Mutex::new(0);
#[cfg(not(web_threads))]
static SETTLED: Condvar = Condvar::new();

/// One job in flight, counted in [`IN_FLIGHT`] until it's dropped: once
/// its job has run, or when the job is dropped unrun (its thread ended, or
/// it panicked, which drops what the closure held while unwinding).
#[cfg(not(web_threads))]
struct Flight;

#[cfg(not(web_threads))]
impl Flight {
    fn start() -> Self {
        *lock() += 1;
        Self
    }
}

#[cfg(not(web_threads))]
impl Drop for Flight {
    fn drop(&mut self) {
        let mut count = lock();
        *count -= 1;
        if *count == 0 {
            SETTLED.notify_all();
        }
    }
}

/// [`IN_FLIGHT`], whether or not a thread panicked holding it (a count
/// stays right: it's changed in one step).
#[cfg(not(web_threads))]
fn lock() -> std::sync::MutexGuard<'static, usize> {
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits until every call sent to a plugin (of any plugin) has been made
/// and its answer sent: for tests, which can then step a frame and find
/// the answers there. The app itself never waits for a plugin.
#[cfg(not(web_threads))]
pub fn wait_for_calls() {
    let count = lock();
    let _settled = SETTLED
        .wait_while(count, |count| *count > 0)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
}
