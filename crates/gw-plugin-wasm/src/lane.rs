//! In the threaded web build a plugin's formats and jobs run on a worker of
//! its own (a spike: see docs/design/sandboxed-plugins.md, step 7), not on
//! the page's thread, so the page carries on drawing while they run. The
//! worker makes its side instance (`side.rs`) from the plugin's bytes,
//! waiting for the browser in its event loop, then serves calls one at a
//! time. The loader and jobs call from workers, which may wait: each sends
//! its call down the plugin's [`Lane`] and waits for the answer.
//!
//! A call over its time limit, or a job cancelled, ends the plugin's worker
//! (the browser's `terminate`), and the page's keeper starts another: the
//! web's first real time limit. Calls already queued behind it fail. Calls
//! own what they use (the file's bytes are shared, not lent: see
//! `SplatFormat::read_shared`), since their caller may give up and go on
//! while the worker still runs them; the browser ends a worker soon after
//! it's told to, not at once.

use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gw_plugin_api::gw_core::progress::Progress;

use crate::Limits;
use crate::calls::Marking;
use crate::engine;
use crate::side::{self, Side, Source};

/// What a plugin's worker makes its side instance from: what's `Send` of
/// it, so it can go to the worker.
#[derive(Clone)]
pub(crate) struct Seed {
    /// The component, its memories limited (`memory.rs`).
    pub bytes: Arc<Vec<u8>>,
    pub name: String,
    pub id: String,
    pub limits: Limits,
    pub jobs: bool,
}

impl Seed {
    /// Compiles the component and links it, on this thread.
    async fn source(&self) -> engine::Result<Source> {
        let engine = engine::engine()?;
        let linker = crate::linker(&engine)?;
        let component = wcmp::Component::new(&engine, &self.bytes).await?;
        let (name, limits, jobs) = (self.name.clone(), self.limits, self.jobs);
        Ok(Source {
            engine,
            linker: Rc::new(linker),
            component,
            state: Box::new(move || crate::new_state(&name, limits, jobs)),
            // A call that never returns is ended by its time limit here.
            marking: Marking::new(&self.id, None),
        })
    }
}

/// A call, run on the worker's side instance, or told why there is none.
/// Returns why the side instance stopped, if it trapped.
type Run = Box<dyn FnOnce(Result<&mut Side, &str>) -> Option<String> + Send>;

/// Where a call is: the worker starts it only if its caller hasn't given up.
const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const ABANDONED: u8 = 2;

struct Request {
    run: Run,
    state: Arc<AtomicU8>,
}

/// What callers and the page's keeper share.
struct Shared {
    /// The worker of the moment's generation and its calls. Locked by
    /// callers (workers) to send; the page only tries to, to replace it.
    requests: Mutex<(u64, async_channel::Sender<Request>)>,
    /// How many generations of workers have ended: the one of generation
    /// `g` is gone once this passes `g`.
    ended: AtomicU64,
}

/// A plugin's worker for formats and jobs, as a [`crate::Template`] holds
/// it. Dropping it ends the worker.
pub(crate) struct Lane {
    shared: Arc<Shared>,
    /// To the page's keeper: end the worker of this generation and start
    /// another.
    restart: async_channel::Sender<u64>,
}

/// How often a waiting caller looks at its time limit and cancel.
const POLL: Duration = Duration::from_millis(20);

impl Lane {
    /// Starts the plugin's worker. Call it on the page's thread, which
    /// keeps the worker (and starts another when it's ended).
    pub fn new(seed: Seed) -> Self {
        let (requests, received) = async_channel::unbounded();
        let shared = Arc::new(Shared {
            requests: Mutex::new((0, requests)),
            ended: AtomicU64::new(0),
        });
        let (restart, restarts) = async_channel::unbounded();
        wasm_bindgen_futures::spawn_local(keep(seed, Arc::clone(&shared), received, restarts));
        Self { shared, restart }
    }
}

/// The page's side: starts a worker for each generation, and ends it when a
/// caller asks (or when the [`Lane`] is dropped, which closes `restarts`).
async fn keep(
    seed: Seed,
    shared: Arc<Shared>,
    received: async_channel::Receiver<Request>,
    restarts: async_channel::Receiver<u64>,
) {
    let mut generation = 0;
    let mut worker = start(&seed, &shared, generation, received);
    loop {
        // Wait for a caller to ask for this generation to end (others are
        // late: it ended already).
        let dropped = loop {
            match restarts.recv().await {
                Ok(asked) if asked == generation => break false,
                Ok(_) => continue,
                Err(_) => break true,
            }
        };
        // What it held (the call it ran, with what that owns) is leaked:
        // nothing on its thread will drop it now.
        worker.terminate();
        if dropped {
            shared.ended.fetch_max(generation + 1, Ordering::AcqRel);
            return;
        }
        // The next worker is in place before the last is marked ended, so
        // a caller that waits for that sends its next call to the new one.
        let (requests, received) = async_channel::unbounded();
        worker = start(&seed, &shared, generation + 1, received);
        // Callers hold the lock only to send; the page can't wait for it.
        loop {
            if let Ok(mut current) = shared.requests.try_lock() {
                *current = (generation + 1, requests);
                break;
            }
            std::hint::spin_loop();
        }
        shared.ended.fetch_max(generation + 1, Ordering::AcqRel);
        generation += 1;
        log::info!("{}: its formats and jobs start again", seed.name);
    }
}

/// Starts generation `generation` of the plugin's worker, on `received`.
fn start(
    seed: &Seed,
    shared: &Arc<Shared>,
    generation: u64,
    received: async_channel::Receiver<Request>,
) -> gw_threads::Own {
    let (seed, shared) = (seed.clone(), Arc::clone(shared));
    let name = seed.name.clone();
    gw_threads::spawn_own(
        move || serve(seed, received),
        move |result| {
            if result.is_err() {
                log::error!("{name}: its formats' and jobs' worker stopped");
                // Callers waiting on it then give up, and the next call
                // has it started again.
                shared.ended.fetch_max(generation + 1, Ordering::AcqRel);
            }
        },
    )
}

/// The worker's side: makes the side instance, then runs calls as they
/// come, until the [`Lane`] is gone.
async fn serve(seed: Seed, received: async_channel::Receiver<Request>) {
    let started = web_time::Instant::now();
    let source = match seed.source().await {
        Ok(source) => Ok(Rc::new(source)),
        Err(error) => Err(format!(
            "its formats and jobs couldn't start: {}",
            engine::why(&error)
        )),
    };
    let make = async |source: &Rc<Source>| {
        side::Side::make(source).await.map_err(|error| {
            let why = engine::why(&error);
            log::error!("{}: its formats and jobs couldn't start: {why}", seed.name);
            format!("its formats and jobs couldn't start: {why}")
        })
    };
    let mut side = match &source {
        Ok(source) => make(source).await,
        Err(why) => Err(why.clone()),
    };
    log::info!(
        "{}: its formats and jobs are ready on a worker ({} ms)",
        seed.name,
        started.elapsed().as_millis()
    );
    while let Ok(request) = received.recv().await {
        let begun =
            request
                .state
                .compare_exchange(QUEUED, RUNNING, Ordering::AcqRel, Ordering::Acquire);
        if begun.is_err() {
            // Its caller gave up: dropped unrun.
            continue;
        }
        let stopped = match (&mut side, &source) {
            (Ok(side), Ok(source)) => {
                side::afresh(side.store.data_mut(), (source.state)());
                let _marked = source.marking.begin();
                (request.run)(Ok(side))
            }
            (Err(why), _) => (request.run)(Err(why)),
            (Ok(_), Err(why)) => (request.run)(Err(why)),
        };
        if let (Some(why), Ok(source)) = (stopped, &source) {
            log::error!("{}: {why}", seed.name);
            side = make(source).await;
        }
    }
}

/// Whether this is the page's thread, which may not wait.
fn on_page() -> bool {
    js_sys::Reflect::has(&js_sys::global(), &"document".into()).unwrap_or(false)
}

/// [`side::call`] on the plugin's worker: sends `f` there and waits for it.
/// A call over `limit`, or whose `progress` is cancelled, ends the worker
/// (another is started) and fails, saying why. `f` owns what it uses
/// (`'static`): the worker may still run it after this has given up.
pub(crate) fn call<R: Send + 'static>(
    lane: &Lane,
    name: &str,
    limit: Option<Duration>,
    progress: Option<&Progress>,
    f: impl FnOnce(&mut Side) -> engine::Result<Result<R, String>> + Send + 'static,
) -> Result<R, String> {
    if on_page() {
        return Err(
            "a plugin's formats and jobs run on its worker in the threaded build, which the \
             page's own thread can't wait for"
                .into(),
        );
    }
    let (answer, answered) = mpsc::channel();
    let run: Run = Box::new(move |side| {
        let (result, stopped) = match side.map(f) {
            Err(why) => (Err(why.to_owned()), None),
            Ok(Ok(result)) => (result, None),
            Ok(Err(trap)) => {
                let why = engine::why(&trap);
                (Err(format!("the plugin stopped: {why}")), Some(why))
            }
        };
        let _ = answer.send(result);
        stopped
    });
    let state = Arc::new(AtomicU8::new(QUEUED));
    let request = Request {
        run,
        state: Arc::clone(&state),
    };
    let generation = {
        let current = lane
            .shared
            .requests
            .lock()
            .map_err(|_| "the plugin's worker is gone")?;
        let (generation, requests) = &*current;
        // Fails only once the worker's gone: the request is dropped here.
        requests
            .try_send(request)
            .map_err(|_| "the plugin's worker is gone")?;
        *generation
    };
    let started = web_time::Instant::now();
    // Polled: `recv_timeout` needs `std::time::Instant`, which the web
    // hasn't (`thread::sleep` waits on an atomic there).
    let why = loop {
        match answered.try_recv() {
            Ok(result) => return result,
            // Dropped unrun: its worker ended before it started.
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err("its formats and jobs started again: try again".into());
            }
            Err(mpsc::TryRecvError::Empty) => std::thread::sleep(POLL),
        }
        let took = started.elapsed();
        if let Some(limit) = limit.filter(|limit| took > *limit) {
            break format!(
                "it ran for {} ms, over its time limit of {} ms",
                took.as_millis(),
                limit.as_millis()
            );
        }
        if progress.is_some_and(Progress::is_cancelled) {
            break "cancelled".to_owned();
        }
        if lane.shared.ended.load(Ordering::Acquire) > generation {
            break "its worker stopped".to_owned();
        }
    };
    // Not started (queued behind another call): given up, never to run
    // (the worker drops it).
    let abandoned = state.compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire);
    if abandoned.is_ok() {
        // A worker that crashed is started again only when asked (the
        // keeper ignores a generation it has ended already).
        if lane.shared.ended.load(Ordering::Acquire) > generation {
            let _ = lane.restart.try_send(generation);
        }
        return Err(format!("the plugin's call didn't start: {why}"));
    }
    // Running: its worker is ended. Waiting until the next is in place
    // means a call made right after this goes to that one.
    log::error!("{name}: {why}");
    let _ = lane.restart.try_send(generation);
    while lane.shared.ended.load(Ordering::Acquire) <= generation {
        // Its answer may come meanwhile: the call is over, then.
        if answered.try_recv().is_ok() {
            break;
        }
        std::thread::sleep(POLL);
    }
    Err(format!("the plugin stopped: {why}"))
}
