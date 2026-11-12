//! A plugin's calls, made on a thread of its own.
//!
//! A started plugin's store (its instance, memory and host state) lives on
//! a thread that does nothing but run what the UI's side sends it, in the
//! order sent: the UI never waits for a plugin, whatever it does or however
//! long it takes (up to its time limit). Each call takes the document with
//! it as a [`Snapshot`], which copies nothing, and hands its answer to a
//! closure that sends it back through a channel (see `answer.rs`); then the
//! thread wakes the UI, so the frame that uses the answer comes without
//! waiting for input. See `docs/design/sandboxed-plugins.md`, "Calls off
//! the UI thread".
//!
//! A `Store` may be moved to another thread (it's `Send`) but not shared,
//! which is why it moves to this thread for good and only closures cross.

use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};

use crate::engine;
use crate::engine::Resource;
use gw_plugin_api::egui;
use gw_plugin_api::gw_core::Snapshot;

use crate::host::{self, LentDocument};
use crate::{CallError, Running};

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
    pub wake: OnceLock<egui::Context>,
}

/// Work for the plugin's thread: usually one call, with what to do with
/// its answer. `Box<dyn ..>`: closures of different types can go through
/// one channel as trait objects; `Send`, as they go to another thread.
type Job = Box<dyn FnOnce(&mut Running, &Shared) + Send>;

/// The UI's side of a plugin's thread.
pub(crate) struct Calls {
    jobs: mpsc::Sender<Job>,
    pub shared: Arc<Shared>,
}

impl Calls {
    /// Starts the thread for plugin `name`, which owns `running` from now
    /// on and runs what's sent to it until this is dropped (the channel
    /// then closes, and the thread drops the store and ends).
    pub fn start(running: Running, name: String) -> std::io::Result<Self> {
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

    /// Sends `job` to the plugin's thread, to run after those sent before.
    /// Once it has run, the thread wakes the UI.
    pub fn submit(&self, job: impl FnOnce(&mut Running, &Shared) + Send + 'static) {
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

    /// Makes a call into the plugin (`f`) on its thread, with `doc` lent
    /// to it, if any, stopping it after `ticks`, and hands `deliver` its
    /// answer there. A trap switches the plugin off.
    pub fn call<R>(
        &self,
        ticks: u64,
        doc: Option<Snapshot>,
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
        doc: Option<&Snapshot>,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<R>,
    ) -> Result<R, CallError> {
        if let Some(why) = shared.broken.get() {
            return Err(CallError::Trapped(why.clone()));
        }
        self.store.set_epoch_deadline(ticks);
        // A borrowed handle: the component model drops it when the call
        // returns, so the plugin can't keep the document.
        let handle = Resource::<LentDocument>::new_borrow(0);
        let result = match doc {
            Some(doc) => host::DOCUMENT.set(doc, || f(self, handle)),
            None => f(self, handle),
        };
        result.map_err(|trap| {
            // `{:#}` includes the cause, e.g. "wasm trap: interrupt".
            let why = format!("{trap:#}");
            log::error!("{}: {why}", shared.name);
            CallError::Trapped(shared.broken.get_or_init(|| why).clone())
        })
    }
}

/// How many jobs have been sent to plugins' threads and not run yet, all
/// plugins together, for [`wait_for_calls`]. The UI only ever holds the
/// lock for a moment, as does a plugin's thread.
static IN_FLIGHT: Mutex<usize> = Mutex::new(0);
static SETTLED: Condvar = Condvar::new();

/// One job in flight, counted in [`IN_FLIGHT`] until it's dropped: once
/// its job has run, or when the job is dropped unrun (its thread ended, or
/// it panicked, which drops what the closure held while unwinding).
struct Flight;

impl Flight {
    fn start() -> Self {
        *lock() += 1;
        Self
    }
}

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
fn lock() -> std::sync::MutexGuard<'static, usize> {
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits until every call sent to a plugin (of any plugin) has been made
/// and its answer sent: for tests, which can then step a frame and find
/// the answers there. The app itself never waits for a plugin.
pub fn wait_for_calls() {
    let count = lock();
    let _settled = SETTLED
        .wait_while(count, |count| *count > 0)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
}
