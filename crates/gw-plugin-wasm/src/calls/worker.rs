//! On the web a plugin's calls are made on a Web Worker of its
//! own, which shares the app's memory: the desktop's thread, but for what
//! the browser asks.
//!
//! - The browser's objects stay on the thread that made them, so the worker
//!   compiles and starts the plugin itself, from its bytes ([`Seed`]), and
//!   tells the page what it adds ([`Began`]).
//! - The page's thread may not wait for a lock, so calls go through
//!   gw-threads' queue, and nothing here shares a `Mutex` with the page.
//! - egui's `Context` isn't `Send` here: the page keeps it ([`UI`]), and a
//!   worker wakes it through `gw_threads::on_page`.
//! - A call that hasn't returned a while after its limit is given up
//!   ([`Calls::watch`]): the plugin is switched off, as for a trap, and its
//!   call traps at its next request to the host ([`wanted`]). One that asks
//!   for nothing (an endless loop) has its worker ended (`guard.rs`).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Duration;

use gw_plugin_api::egui;
use js_sys::{Function, Promise};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_time::Instant;

use super::Shared;
use crate::engine::{self, Store};
use crate::guard::{self, Guard, Guarded};
use crate::loading::Began;
use crate::side::Source;
use crate::{CallError, Limits, Running};

/// What a worker makes a plugin's instance from.
#[derive(Clone)]
pub(crate) struct Seed {
    /// The component, its memories limited (`memory.rs`).
    pub bytes: Arc<Vec<u8>>,
    pub name: String,
    pub id: String,
    pub limits: Limits,
    /// It exports `jobs`.
    pub jobs: bool,
}

impl Seed {
    /// Compiles the component and links it, on this thread.
    pub(crate) async fn source(&self) -> engine::Result<Source> {
        let engine = engine::engine()?;
        let linker = crate::loading::linker(&engine)?;
        let component = wcmp::Component::new(&engine, &self.bytes).await?;
        let (name, id) = (self.name.clone(), self.id.clone());
        let (limits, jobs) = (self.limits, self.jobs);
        Ok(Source {
            engine,
            linker: Rc::new(linker),
            component,
            state: Box::new(move || crate::instance::new_state(&name, &id, limits, jobs)),
        })
    }
}

/// How the worker's calls are going, for the page to look at.
#[derive(Default)]
pub(crate) struct Clock {
    /// Counts the calls' beginnings and ends: odd while one runs.
    turns: AtomicU32,
    /// The running call's time limit, in milliseconds.
    limit: AtomicU32,
    /// How many jobs were run, of those sent.
    done: AtomicU32,
    /// The page gave up on a call: no more are made.
    given_up: Arc<AtomicBool>,
}

impl Clock {
    pub(super) fn begin(&self, limit: Duration) {
        self.limit.store(limit.as_millis() as u32, SeqCst);
        self.turns.fetch_add(1, SeqCst);
    }

    pub(super) fn end(&self) {
        self.turns.fetch_add(1, SeqCst);
    }
}

thread_local! {
    /// On the page: the UI the workers wake, once known.
    static UI: OnceCell<egui::Context> = const { OnceCell::new() };
    /// On the page: what ends the wait for each plugin being started.
    static STARTS: RefCell<HashMap<u32, Function>> = RefCell::default();
    /// On a worker: whether the call it runs was given up.
    static GIVEN_UP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Makes `given_up` what [`wanted`] goes by on this worker.
pub(crate) fn heed(given_up: Arc<AtomicBool>) {
    GIVEN_UP.set(Some(given_up));
}

/// Fails if the call running on this worker was given up: the host's
/// functions ask, so that it ends there.
pub(crate) fn wanted() -> engine::Result<()> {
    let given_up = GIVEN_UP.with_borrow(|g| g.as_ref().is_some_and(|g| g.load(SeqCst)));
    if given_up {
        engine::bail!("the app no longer waits for it");
    }
    Ok(())
}

/// Wakes the UI, on the page.
fn wake() {
    UI.with(|ui| {
        if let Some(ui) = ui.get() {
            ui.request_repaint();
        }
    });
}

/// Lets the worker's event loop run what's queued (wcmp's and the futures'
/// work): waiting for calls doesn't.
pub(crate) async fn breathe() {
    let _ = JsFuture::from(Promise::resolve(&JsValue::NULL)).await;
}

type Job = Box<dyn FnOnce(&mut Running, &Shared) + Send>;

/// A call's answer still to be given. Dropped before it is, as when the worker
/// is ended in the call or in one sent before it, it says that the plugin
/// stopped, so that whoever waits for the answer hears of it.
pub(crate) struct Owed<R, D: FnOnce(Result<R, CallError>)> {
    /// `None` once given.
    deliver: Option<D>,
    /// `D` takes an `R`, which the compiler wants named in a field.
    answer: PhantomData<fn(R)>,
}

impl<R, D: FnOnce(Result<R, CallError>)> Owed<R, D> {
    pub(crate) fn new(deliver: D) -> Self {
        Self {
            deliver: Some(deliver),
            answer: PhantomData,
        }
    }

    pub(crate) fn give(mut self, answer: Result<R, CallError>) {
        if let Some(deliver) = self.deliver.take() {
            deliver(answer);
        }
    }
}

impl<R, D: FnOnce(Result<R, CallError>)> Drop for Owed<R, D> {
    fn drop(&mut self) {
        if let Some(deliver) = self.deliver.take() {
            let why = "a call ran on past its time limit".to_owned();
            deliver(Err(CallError::Trapped(why)));
        }
    }
}

/// The page's side of a plugin's worker.
pub(crate) struct Calls {
    jobs: gw_threads::Sender<Job>,
    pub shared: Arc<Shared>,
    /// How many jobs were sent.
    sent: Cell<u32>,
    /// The turn of the clock last seen, and since when.
    seen: Cell<(u32, Instant)>,
    /// Why the page switched the plugin off. (The worker's reason is
    /// [`Shared::broken`], which the page can't set: it might wait there.)
    given_up: Rc<OnceCell<String>>,
    /// The worker, until it's being ended.
    worker: Cell<Option<Guarded>>,
}

/// How long after its limit a call is given up: it's stopped by its own
/// worker if it returns before.
const GRACE: Duration = Duration::from_secs(1);
/// How often the page looks at a call still running.
const LOOK: Duration = Duration::from_millis(250);

impl Calls {
    /// Starts the plugin on a worker, which runs what's sent to it until
    /// this is dropped, and waits (as a future) for what it adds.
    pub(crate) async fn start(seed: Seed) -> engine::Result<(Self, Began)> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let key = NEXT.fetch_add(1, SeqCst);
        let shared = Arc::new(Shared {
            name: seed.name.clone(),
            broken: OnceLock::new(),
            clock: Clock::default(),
        });
        let patience = seed.limits.file_time;
        let (jobs, received) = gw_threads::queue::<Job>();
        let (tell, told) = mpsc::channel();
        let given_up = Rc::new(OnceCell::new());
        let started = Promise::new(&mut |resolve, _| {
            STARTS.with_borrow_mut(|starts| starts.insert(key, resolve));
        });
        let late = guard::after(patience);
        let (theirs, stopped) = (Arc::clone(&shared), Rc::clone(&given_up));
        let guard = Guard::new();
        let guarding = Arc::clone(&guard);
        let worker = gw_threads::spawn_own(
            move || async move {
                guarding.stand();
                heed(Arc::clone(&theirs.clock.given_up));
                let running = match begin(&seed).await {
                    Ok((running, began)) => {
                        let _ = tell.send(Ok(began));
                        Some(running)
                    }
                    Err(error) => {
                        let _ = tell.send(Err(engine::why(&error)));
                        None
                    }
                };
                gw_threads::on_page(move || settle(key));
                if let Some(running) = running {
                    serve(running, &theirs, received).await;
                }
            },
            move |ended| {
                if ended.is_err() {
                    let _ = stopped.set("the worker it runs on stopped".to_owned());
                    settle(key);
                    wake();
                }
            },
        );
        let worker = Guarded { guard, worker };
        let _ = JsFuture::from(Promise::race(&js_sys::Array::of2(&started, &late))).await;
        STARTS.with_borrow_mut(|starts| starts.remove(&key));
        match told.try_recv() {
            Ok(Ok(began)) => Ok((
                Self {
                    jobs,
                    shared,
                    sent: Cell::new(0),
                    seen: Cell::new((0, Instant::now())),
                    given_up,
                    worker: Cell::new(Some(worker)),
                },
                began,
            )),
            Ok(Err(why)) => Err(engine::format_err!("{why}")),
            Err(_) => {
                shared.clock.given_up.store(true, SeqCst);
                worker.end(shared.name.clone(), Duration::ZERO);
                Err(match given_up.get() {
                    Some(why) => engine::format_err!("{why}"),
                    None => engine::format_err!("it didn't start within {} s", patience.as_secs()),
                })
            }
        }
    }

    /// Why the plugin was switched off, if it was.
    pub(crate) fn broken(&self) -> Option<&str> {
        let theirs = self.shared.broken.get();
        theirs.or(self.given_up.get()).map(String::as_str)
    }

    /// Sends `job` to the plugin's worker, to run after those sent before.
    /// Once it has run, the worker wakes the UI.
    pub(crate) fn submit(&self, job: impl FnOnce(&mut Running, &Shared) + Send + 'static) {
        if self.jobs.send(Box::new(job)).is_err() {
            let _ = self
                .given_up
                .set("the worker it runs on stopped".to_owned());
            return;
        }
        self.sent.set(self.sent.get().wrapping_add(1));
    }

    /// Has the worker wake `ui`, and gives up on a call long over its limit.
    /// Called each frame, which this keeps coming while calls are out.
    pub(crate) fn watch(&self, ui: &egui::Context) {
        UI.with(|known| {
            known.get_or_init(|| ui.clone());
        });
        let clock = &self.shared.clock;
        if self.broken().is_some() || clock.done.load(SeqCst) == self.sent.get() {
            return;
        }
        let turn = clock.turns.load(SeqCst);
        let (seen, since) = self.seen.get();
        if seen != turn {
            self.seen.set((turn, Instant::now()));
        } else if turn % 2 == 1 {
            let limit = Duration::from_millis(clock.limit.load(SeqCst).into());
            if since.elapsed() > limit + GRACE {
                clock.given_up.store(true, SeqCst);
                let why = format!(
                    "it still ran {} ms after its time limit of {} ms",
                    since.elapsed().saturating_sub(limit).as_millis(),
                    limit.as_millis()
                );
                log::error!("{}: {why}", self.shared.name);
                let _ = self.given_up.set(why);
                self.end_worker(Duration::ZERO);
                ui.request_repaint();
                return;
            }
        }
        ui.request_repaint_after(LOOK);
    }

    fn end_worker(&self, patience: Duration) {
        if let Some(worker) = self.worker.take() {
            worker.end(self.shared.name.clone(), patience);
        }
    }
}

impl Drop for Calls {
    /// The worker leaves by itself once the calls sent are made: it's ended
    /// only if one runs on (nobody watches it any more).
    fn drop(&mut self) {
        let clock = &self.shared.clock;
        if clock.done.load(SeqCst) != self.sent.get() {
            let limit = Duration::from_millis(clock.limit.load(SeqCst).into());
            self.end_worker(limit + GRACE);
        }
    }
}

/// Ends the page's wait for the plugin started as `key`.
fn settle(key: u32) {
    if let Some(resolve) = STARTS.with_borrow_mut(|starts| starts.remove(&key)) {
        let _ = resolve.call0(&JsValue::NULL);
    }
}

/// On the worker: compiles and starts the plugin, and asks what it adds.
async fn begin(seed: &Seed) -> engine::Result<(Running, Began)> {
    let source = seed.source().await?;
    let mut store = Store::new(&source.engine, (source.state)())?;
    let instance = (source.linker)
        .instantiate(&mut store, &source.component)
        .await?;
    crate::loading::begin(store, &instance, seed.limits)
}

/// On the worker: runs the jobs as they come, until the page's side has
/// gone or gave up.
async fn serve(mut running: Running, shared: &Shared, mut jobs: gw_threads::Receiver<Job>) {
    // With the calls waiting in it, which answer as they're dropped.
    // SAFETY: it stays here, in the future, which the worker has pinned, and
    // is `Send`.
    let _jobs = unsafe { guard::leave(&raw mut jobs) };
    loop {
        breathe().await;
        let Some(job) = jobs.recv() else { return };
        job(&mut running, shared);
        shared.clock.done.fetch_add(1, SeqCst);
        gw_threads::on_page(wake);
        if shared.clock.given_up.load(SeqCst) {
            return;
        }
    }
}
