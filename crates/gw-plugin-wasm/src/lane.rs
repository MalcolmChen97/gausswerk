//! A plugin's lane: on the web its formats and jobs run on a worker of
//! their own, apart from its menus, panels and tools
//! (`calls/worker.rs`), so a long job holds up neither those nor the page. The
//! worker shares the app's memory: a call takes the file, or a snapshot of
//! the document, as it is, and what it came to is handed back the same way.
//!
//! The loader and jobs call from workers of the app, which may wait: each
//! puts its call in the lane's queue and waits for the answer. The worker
//! makes the calls one at a time, each on an instance of its own
//! (`side.rs`), as natively: one is made ahead, once the last call is
//! answered.
//!
//! A call cancelled or over its time limit is given up: its caller goes on,
//! another worker takes the lane over, and the call traps at its next request
//! to the host (`worker::wanted`), after which the old worker leaves. In a
//! call that asks for nothing (an endless loop) it's ended (`guard.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gw_plugin_api::gw_core::progress::Progress;
use web_time::Instant;

use crate::call::{Call, Return};
use crate::calls::worker::{self, Seed};
use crate::engine;
use crate::guard::{self, Guard, Guarded};
use crate::side::Side;

/// A call in the queue.
struct Posted {
    call: Call,
    progress: Option<Progress>,
    turn: Arc<Turn>,
    answer: gw_threads::Sender<Result<Return, String>>,
}

/// How far a call has come, which its caller and the worker share.
#[derive(Default)]
struct Turn {
    /// [`WAITING`], [`WITHDRAWN`], or the generation of the worker running it.
    state: AtomicU32,
    /// Its caller doesn't wait for it any more.
    given_up: Arc<AtomicBool>,
}

const WAITING: u32 = 0;
const WITHDRAWN: u32 = u32::MAX;

impl Turn {
    /// Moves it on from [`WAITING`] to `state`, unless it has moved on.
    fn move_to(&self, state: u32) -> bool {
        (self.state)
            .compare_exchange(WAITING, state, SeqCst, SeqCst)
            .is_ok()
    }
}

/// What a lane's workers and callers share.
struct Line {
    /// Only workers lock it, to look: the page may not wait for a lock.
    posted: Mutex<gw_threads::Receiver<Posted>>,
    /// Rung when a call is posted, and when the lane changes hands.
    bell: gw_threads::Bell,
    /// The worker whose lane it is, counted from 1: one of another
    /// generation leaves.
    generation: AtomicU32,
    /// That worker isn't there: it stopped, or was given up.
    vacant: AtomicBool,
}

impl Line {
    /// Takes the lane from the worker of `generation`, if it still has it.
    fn retire(&self, generation: u32) {
        let next = generation + 1;
        if (self.generation)
            .compare_exchange(generation, next, SeqCst, SeqCst)
            .is_ok()
        {
            self.vacant.store(true, SeqCst);
            self.bell.ring();
        }
    }
}

/// What the page starts a lane's workers from.
struct Keeper {
    seed: Seed,
    line: Arc<Line>,
    /// The worker whose lane it is, or was last.
    worker: Option<Guarded>,
}

thread_local! {
    /// On the page: the lanes', by their key.
    static KEEPERS: RefCell<HashMap<u32, Keeper>> = RefCell::default();
}

/// A plugin's worker for formats and jobs, as a [`crate::Template`] holds it.
/// Dropping it ends the worker, once its call is done.
pub(crate) struct Lane {
    key: u32,
    posting: gw_threads::Sender<Posted>,
    line: Arc<Line>,
}

/// How often a waiting caller looks at its time limit and cancel.
const POLL: Duration = Duration::from_millis(20);
/// How often an idle worker looks again (the bell wakes it before).
const IDLE: Duration = Duration::from_secs(1);
/// How many workers may stop before a call is made, until its caller goes
/// without.
const TRIES: u32 = 3;

impl Lane {
    /// Starts the plugin's worker. Call it on the page's thread.
    pub(crate) fn new(seed: Seed) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let key = NEXT.fetch_add(1, SeqCst);
        let (posting, posted) = gw_threads::queue();
        let line = Arc::new(Line {
            bell: posted.bell(),
            posted: Mutex::new(posted),
            generation: AtomicU32::new(1),
            vacant: AtomicBool::new(true),
        });
        let keeper = Keeper {
            seed,
            line: Arc::clone(&line),
            worker: None,
        };
        KEEPERS.with_borrow_mut(|keepers| keepers.insert(key, keeper));
        fill(key);
        Self { key, posting, line }
    }

    /// Makes `call` on the plugin's worker and waits for what it came to.
    /// One running over `limit`, or whose `progress` is cancelled, is given
    /// up and fails, saying why. The limit counts from when it starts
    /// running, not while it waits its turn. Not on the page's thread, which
    /// can't wait.
    pub(crate) fn call(
        &self,
        name: &str,
        call: Call,
        limit: Option<Duration>,
        progress: Option<&Progress>,
    ) -> Result<Return, String> {
        if gw_threads::is_page() {
            return Err("a plugin's formats and jobs run on its worker, which the \
                 page's own thread can't wait for"
                .into());
        }
        let cancelled = || progress.is_some_and(Progress::is_cancelled);
        let turn = Arc::new(Turn::default());
        let (answer, answered) = gw_threads::queue();
        let answers = answered.bell();
        let posted = Posted {
            call,
            progress: progress.cloned(),
            turn: Arc::clone(&turn),
            answer,
        };
        let first = self.line.generation.load(SeqCst);
        if self.posting.send(posted).is_err() {
            return Err("its worker is gone".into());
        }
        let mut running = None;
        loop {
            let count = answers.count();
            match answered.try_recv() {
                Ok(made) => return made,
                // Dropped unanswered: the lane's queue went with the plugin.
                Err(TryRecvError::Disconnected) => return Err("its worker is gone".into()),
                Err(TryRecvError::Empty) => answers.wait(count, POLL),
            }
            let generation = turn.state.load(SeqCst);
            if generation == WAITING {
                let stopped = self.line.generation.load(SeqCst).wrapping_sub(first);
                let why = match cancelled() {
                    true => "cancelled",
                    false if stopped >= TRIES => "its worker kept stopping: try again",
                    false => {
                        self.refill();
                        continue;
                    }
                };
                if turn.move_to(WITHDRAWN) {
                    return Err(why.into());
                }
                continue;
            }
            let took = running.get_or_insert_with(Instant::now).elapsed();
            let why = match limit.filter(|limit| took > *limit) {
                _ if cancelled() => "cancelled".to_owned(),
                Some(limit) => format!(
                    "it ran for {} ms, over its time limit of {} ms",
                    took.as_millis(),
                    limit.as_millis()
                ),
                // Its worker crashed (one given up is by its caller alone).
                None if self.line.generation.load(SeqCst) != generation => {
                    return Err("its worker stopped".into());
                }
                None => continue,
            };
            match cancelled() {
                true => log::info!("{name}: {why}"),
                false => log::error!("{name}: {why}"),
            }
            turn.given_up.store(true, SeqCst);
            self.line.retire(generation);
            self.refill();
            return Err(format!("the plugin stopped: {why}"));
        }
    }

    /// Has the page start a worker if the lane has none.
    fn refill(&self) {
        if self.line.vacant.load(SeqCst) {
            let key = self.key;
            gw_threads::on_page(move || fill(key));
        }
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        // The worker leaves as the queue closes. (The last [`crate::Template`]
        // may go with a job, on a worker.)
        let key = self.key;
        gw_threads::on_page(move || {
            KEEPERS.with_borrow_mut(|keepers| keepers.remove(&key));
        });
    }
}

/// On the page: starts a worker for lane `key`, if it has none, and ends the
/// last if it was given up.
fn fill(key: u32) {
    let Some((seed, line)) = KEEPERS.with_borrow(|keepers| {
        let keeper = keepers.get(&key)?;
        (keeper.line.vacant.swap(false, SeqCst))
            .then(|| (keeper.seed.clone(), Arc::clone(&keeper.line)))
    }) else {
        return;
    };
    let generation = line.generation.load(SeqCst);
    let (name, theirs) = (seed.name.clone(), Arc::clone(&line));
    let guard = Guard::new();
    let guarding = Arc::clone(&guard);
    let worker = gw_threads::spawn_own(
        move || async move {
            guarding.stand();
            serve(&theirs, generation, &seed).await;
        },
        move |ended| {
            // One given up isn't this lane's any more.
            if ended.is_err() && line.generation.load(SeqCst) == generation {
                // The next call has another started.
                log::error!("{name}: its formats' and jobs' worker stopped");
                line.retire(generation);
            }
        },
    );
    let last = KEEPERS.with_borrow_mut(|keepers| {
        let keeper = keepers.get_mut(&key)?;
        let last = keeper.worker.replace(Guarded { guard, worker })?;
        Some((last, keeper.seed.name.clone()))
    });
    if let Some((last, name)) = last {
        last.end(name, Duration::ZERO);
    }
}

/// On the worker: makes the calls as they come, until the lane is another's
/// or gone.
async fn serve(line: &Line, generation: u32, seed: &Seed) {
    let started = Instant::now();
    let failed = |error: engine::Error| {
        let why = engine::why(&error);
        log::error!("{}: its formats and jobs couldn't start: {why}", seed.name);
        format!("its formats and jobs couldn't start: {why}")
    };
    let source = seed.source().await.map(Rc::new).map_err(failed);
    let make = async || match &source {
        Ok(source) => Side::make(source).await.map_err(failed),
        Err(why) => Err(why.clone()),
    };
    let mut first = Some(started);
    // The last call's instance, and its memory, go before the next is made.
    while line.generation.load(SeqCst) == generation {
        let mut side = make().await;
        if let Some(started) = first.take() {
            log::info!(
                "{}: its formats and jobs are ready on a worker ({} ms)",
                seed.name,
                started.elapsed().as_millis()
            );
        }
        let posted = loop {
            worker::breathe().await;
            let Some(posted) = next(line, generation) else {
                return;
            };
            if posted.turn.move_to(generation) {
                break posted;
            }
        };
        worker::heed(Arc::clone(&posted.turn.given_up));
        let made = match &mut side {
            Ok(side) => run(side, posted.call, seed, posted.progress),
            Err(why) => Err(why.clone()),
        };
        // Its caller may have given it up.
        let _ = posted.answer.send(made);
        worker::heed(Arc::default());
    }
}

/// Waits for the next call: `None` once the lane is another's or gone.
fn next(line: &Line, generation: u32) -> Option<Posted> {
    loop {
        let count = line.bell.count();
        if line.generation.load(SeqCst) != generation {
            return None;
        }
        // A worker that crashed holding it left the queue whole.
        let posted = line.posted.lock().unwrap_or_else(PoisonError::into_inner);
        let next = posted.try_recv();
        drop(posted);
        match next {
            Ok(posted) => return Some(posted),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => line.bell.wait(count, IDLE),
        }
    }
}

/// Runs `call` on `side`: what it came to.
fn run(
    side: &mut Side,
    mut call: Call,
    seed: &Seed,
    progress: Option<Progress>,
) -> Result<Return, String> {
    // SAFETY: both stay where they are until the call is over. Both are
    // fit to drop on another thread: the call is `Send`, and `host.rs`
    // checks the store's data.
    let _left = unsafe {
        (
            guard::leave(&raw mut call),
            guard::leave(&raw mut *side.store.data_mut()),
        )
    };
    call.run(side, seed.limits.host_memory, progress)
        .unwrap_or_else(|trap| {
            let why = engine::why(&trap);
            log::error!("{}: {why}", seed.name);
            Err(format!("the plugin stopped: {why}"))
        })
}
