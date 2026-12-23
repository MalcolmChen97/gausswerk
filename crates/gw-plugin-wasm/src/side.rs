//! On wcmp (the web) a plugin's file formats and jobs run in a second
//! instance of it, its side instance, rather than in a fresh one per file or
//! job as natively: instantiating waits for the browser there, and a
//! format's `read` (called by the app's loader, which can't wait) must
//! answer at once. The side instance is made as the plugin starts, so it's
//! ready by the first file. A trap, or a format's call over its time limit,
//! ends only the side instance, as natively it ends only that file's: the
//! plugin's menus, panels and tools carry on, and another side instance is
//! made, ready a moment later.
//!
//! In the single-threaded web build it's kept between calls (`slots.rs`):
//! each gets its store's data afresh (what the call reads and writes), but
//! the guest's own memory carries over from one call to the next. The
//! threaded one has a worker for them, which makes an instance per call
//! (`lane.rs`).

use std::rc::Rc;

use crate::bindings::exports::gausswerk::plugin::{formats, jobs};
use crate::calls::Marking;
use crate::engine::{self, Linker, Store};
use crate::host::State;

#[cfg(not(web_threads))]
mod slots;

#[cfg(not(web_threads))]
pub(crate) use self::slots::{Key, call, start};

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
