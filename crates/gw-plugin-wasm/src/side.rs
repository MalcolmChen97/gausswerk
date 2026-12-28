//! On wcmp a plugin's file formats, jobs and commands run in a second instance of it,
//! its side instance, so that a trap, or a format's call over its time
//! limit, ends only that: the plugin's menus, panels and tools carry on.
//! Instantiating waits for the browser, so it's made ahead of the call.
//!
//! On the web a worker makes one per call (`lane.rs`). Natively, for the
//! tests, it's kept between calls (`slots.rs`): each gets its store's data
//! afresh (what the call reads and writes), but the guest's own memory
//! carries over from one call to the next.

use std::rc::Rc;

use crate::bindings::exports::gausswerk::plugin::{commands, formats, jobs};
use crate::engine::{self, Linker, Store};
use crate::host::State;

#[cfg(not(target_arch = "wasm32"))]
mod slots;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use self::slots::{Key, call, start};

/// What making a side instance takes.
pub(crate) struct Source {
    pub engine: wcmp::Engine,
    pub linker: Rc<Linker<State>>,
    pub component: wcmp::Component,
    /// Makes the data of its store, as the plugin's first instance got it.
    pub state: Box<dyn Fn() -> State>,
}

/// A side instance's store and the exports called on it.
pub(crate) struct Side {
    pub store: Store<State>,
    pub formats: Option<formats::Guest>,
    pub jobs: Option<jobs::Guest>,
    pub commands: Option<commands::Guest>,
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
            commands: commands::Guest::new(&instance).ok(),
            store,
        })
    }
}
