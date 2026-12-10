//! On wcmp (the web) a plugin's file formats and jobs run in a second
//! instance of it, its side instance, rather than in a fresh one per file or
//! job as natively: instantiating waits for the browser there, and a
//! format's `read` (called by the app's loader, which can't wait) must
//! answer at once. The side instance is made as the plugin starts, so it's
//! ready by the first file. Each call gets its store's data afresh (what the
//! call reads and writes), but the guest's own memory carries over from one
//! call to the next. A trap, or a format's call over its time limit, ends
//! only the side instance, as natively it ends only that file's: the
//! plugin's menus, panels and tools carry on, and another side instance is
//! made, ready a moment later.
//!
//! The browser's objects stay on the thread that made them, so side
//! instances are kept in a thread-local map, and a [`crate::Template`]
//! (which formats and jobs share, and which must be `Send + Sync`) holds
//! only its [`Key`]. In the single-threaded web build formats and jobs run
//! on the UI thread, where the plugin started; in the threaded one the side
//! instance is on a worker of the plugin's own instead (`lane.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::bindings::exports::gausswerk::plugin::{formats, jobs};
use crate::calls::Marking;
use crate::engine::{self, Linker, Store};
use crate::host::State;

/// What making a side instance takes.
pub(crate) struct Source {
    pub engine: wcmp::Engine,
    pub linker: Rc<Linker<State>>,
    pub component: wcmp::Component,
    /// Makes the data of its store, as the plugin's first instance got it.
    pub state: Box<dyn Fn() -> State>,
    /// Where its calls are marked while they run: as the plugin's others,
    /// so one that never returns switches the plugin off at the next start.
    pub marking: Marking,
}

/// A side instance's store and the exports called on it.
pub(crate) struct Side {
    pub store: Store<State>,
    pub formats: Option<formats::Guest>,
    pub jobs: Option<jobs::Guest>,
}

impl Side {
    pub(crate) async fn make(source: &Source) -> engine::Result<Self> {
        let mut store = Store::new(&source.engine, (source.state)())?;
        let instance = (source.linker)
            .instantiate(&mut store, &source.component)
            .await?;
        Ok(Self {
            formats: formats::Guest::new(&instance).ok(),
            jobs: jobs::Guest::new(&instance).ok(),
            store,
        })
    }
}

/// Where a plugin's side instance is.
enum Slot {
    Ready(Side),
    /// Not to hand, for this reason: being made, or lent to a call.
    Busy(&'static str),
    /// It couldn't be made, for this reason.
    Failed(String),
}

struct Entry {
    source: Rc<Source>,
    slot: Slot,
}

thread_local! {
    static SIDES: RefCell<HashMap<u64, Entry>> = RefCell::default();
}

#[cfg_attr(
    web_threads,
    allow(
        dead_code,
        reason = "in the threaded web build the side instance starts on the plugin's worker (`lane.rs`)"
    )
)]
const STARTING: &str = "its formats and jobs are still starting: try again in a moment";
const STARTING_AGAIN: &str =
    "its formats and jobs are starting again after it stopped: try again in a moment";
const LENT: &str = "its formats and jobs are already running a call";

/// Which plugin's side instance: a [`crate::Template`]'s, which removes it
/// when it goes.
pub(crate) struct Key(u64);

impl Key {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // `try_with`: the map may be gone already, as the thread ends.
        let _ = SIDES.try_with(|sides| {
            if let Ok(mut sides) = sides.try_borrow_mut() {
                sides.remove(&self.0);
            }
        });
    }
}

/// Makes `key`'s side instance from `source`, waiting for the browser.
/// Failing doesn't stop the plugin starting: its formats and jobs then fail,
/// saying why.
#[cfg_attr(
    web_threads,
    allow(
        dead_code,
        reason = "in the threaded web build the side instance starts on the plugin's worker (`lane.rs`)"
    )
)]
pub(crate) async fn start(key: &Key, source: Source) {
    let source = Rc::new(source);
    SIDES.with(|sides| {
        let slot = Slot::Busy(STARTING);
        let entry = Entry {
            source: Rc::clone(&source),
            slot,
        };
        sides.borrow_mut().insert(key.0, entry);
    });
    settle(key.0, Side::make(&source).await);
}

/// Puts what making `key`'s side instance came to in its slot, if the
/// plugin is still there.
fn settle(key: u64, made: engine::Result<Side>) {
    let slot = match made {
        Ok(side) => Slot::Ready(side),
        Err(error) => {
            let why = engine::why(&error);
            log::error!("a side instance for formats and jobs failed: {why}");
            Slot::Failed(format!("its formats and jobs couldn't start: {why}"))
        }
    };
    SIDES.with(|sides| {
        if let Some(entry) = sides.borrow_mut().get_mut(&key) {
            entry.slot = slot;
        }
    });
}

/// Makes `key`'s side instance again, after the last stopped. In the
/// browser that waits, so it's spawned, and calls meanwhile fail saying so.
fn remake(key: u64, source: Rc<Source>) {
    SIDES.with(|sides| {
        if let Some(entry) = sides.borrow_mut().get_mut(&key) {
            entry.slot = Slot::Busy(STARTING_AGAIN);
        }
    });
    let made = async move { settle(key, Side::make(&source).await) };
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(made);
    // Natively (the tests, over wasmtime) instantiating finishes when first
    // polled.
    #[cfg(not(target_arch = "wasm32"))]
    let _ = engine::now(async move {
        made.await;
        Ok::<_, engine::Error>(())
    });
}

/// Calls `f` on `key`'s side instance, with its store's data made afresh
/// (but for its handles and what's left of its stderr's line). A trap, or a
/// call that took longer than `limit`, ends the side instance (another is
/// made) and fails the call, saying why; the plugin's other calls carry on.
/// Like the plugin's other calls, it can't be stopped while it runs.
pub(crate) fn call<R>(
    key: &Key,
    name: &str,
    limit: Option<Duration>,
    f: impl FnOnce(&mut Side) -> engine::Result<Result<R, String>>,
) -> Result<R, String> {
    let (mut side, source) = SIDES.with(|sides| {
        let mut sides = sides.borrow_mut();
        let entry = sides.get_mut(&key.0).ok_or(
            "a plugin's formats and jobs run only on the thread it started on (on the web, the \
             page's own: not in the threaded build yet)",
        )?;
        match std::mem::replace(&mut entry.slot, Slot::Busy(LENT)) {
            Slot::Ready(side) => Ok((side, Rc::clone(&entry.source))),
            Slot::Busy(why) => {
                entry.slot = Slot::Busy(why);
                Err(why.to_owned())
            }
            Slot::Failed(why) => {
                entry.slot = Slot::Failed(why.clone());
                Err(why)
            }
        }
    })?;
    afresh(side.store.data_mut(), (source.state)());
    let marked = source.marking.begin();
    let started = web_time::Instant::now();
    let result = f(&mut side);
    drop(marked);
    let took = started.elapsed();
    let why = match result {
        Err(trap) => engine::why(&trap),
        Ok(_) if limit.is_some_and(|limit| took > limit) => format!(
            "it ran for {} ms, over its time limit of {} ms",
            took.as_millis(),
            limit.unwrap_or_default().as_millis()
        ),
        Ok(result) => {
            SIDES.with(|sides| {
                if let Some(entry) = sides.borrow_mut().get_mut(&key.0) {
                    entry.slot = Slot::Ready(side);
                }
            });
            return result;
        }
    };
    log::error!("{name}: {why}");
    drop(side);
    remake(key.0, source);
    Err(format!("the plugin stopped: {why}"))
}

/// `state` with what a call reads and writes taken from `fresh`: its
/// handles' table stays (a call's handles are borrowed, gone when it
/// returns), and its stderr's line.
pub(crate) fn afresh(state: &mut State, fresh: State) {
    let State {
        file,
        mesh,
        files,
        job,
        edit,
        tool,
        ..
    } = fresh;
    state.file = file;
    state.mesh = mesh;
    state.files = files;
    state.job = job;
    state.edit = edit;
    state.tool = tool;
}
