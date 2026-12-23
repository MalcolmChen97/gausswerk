//! A queue to a worker, for the threaded web build: [`Sender::send`] never
//! waits for a lock, so the UI thread may call it, which std's channels only
//! allow the other way round (a receiver waiting in `recv` shares a `Mutex`
//! with its senders). Here the receiver only ever looks (`try_recv`), and
//! waits on a [`Bell`] the senders ring.

use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use js_sys::{Atomics, Int32Array, WebAssembly};
use wasm_bindgen::JsCast as _;

/// How often it was rung, which a worker waits to change.
#[derive(Clone, Default)]
pub struct Bell(Arc<AtomicU32>);

impl Bell {
    /// This memory as `i32`s, as the browser's `Atomics` take it, and the
    /// count's index there.
    fn place(&self) -> (Int32Array, u32) {
        let memory: WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
        let index = Arc::as_ptr(&self.0) as u32 / 4;
        (Int32Array::new(&memory.buffer()), index)
    }

    pub fn ring(&self) {
        self.0.fetch_add(1, SeqCst);
        let (view, index) = self.place();
        let _ = Atomics::notify(&view, index);
    }

    /// The count so far. Take it before looking for what the bell
    /// announces, so that a ring in between ends the [`Self::wait`] at once.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.0.load(SeqCst)
    }

    /// Waits until it's rung again after `count`, for `timeout` at most. On a
    /// worker: the UI thread can't wait.
    pub fn wait(&self, count: u32, timeout: Duration) {
        let (view, index) = self.place();
        let ms = timeout.as_secs_f64() * 1000.0;
        let _ = Atomics::wait_with_timeout(&view, index, count as i32, ms);
    }
}

/// The end of a [`queue`] that puts things in.
pub struct Sender<T> {
    /// `None` only while it's dropped.
    tx: Option<mpsc::Sender<T>>,
    bell: Bell,
}

/// The end of a [`queue`] that takes things out, in the order sent.
pub struct Receiver<T> {
    rx: mpsc::Receiver<T>,
    bell: Bell,
}

/// A queue to a worker. Any thread may send, the UI's too.
pub fn queue<T>() -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    let bell = Bell::default();
    let sender = Sender {
        tx: Some(tx),
        bell: bell.clone(),
    };
    (sender, Receiver { rx, bell })
}

impl<T> Sender<T> {
    /// Puts `thing` in, or gives it back if the receiver is gone. Never
    /// waits.
    pub fn send(&self, thing: T) -> Result<(), T> {
        let Some(tx) = &self.tx else {
            return Err(thing);
        };
        tx.send(thing).map_err(|unsent| unsent.0)?;
        self.bell.ring();
        Ok(())
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            bell: self.bell.clone(),
        }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // Before the bell, so whoever it wakes finds the queue closed.
        self.tx = None;
        self.bell.ring();
    }
}

impl<T> Receiver<T> {
    /// The bell the senders ring, also when the last is dropped.
    #[must_use]
    pub fn bell(&self) -> Bell {
        self.bell.clone()
    }

    /// The next thing, if there's one. Never waits.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        self.rx.try_recv()
    }

    /// Waits for the next thing: `None` once the queue is empty and every
    /// sender gone. On a worker, whose event loop waits too.
    pub fn recv(&self) -> Option<T> {
        loop {
            let count = self.bell.count();
            match self.rx.try_recv() {
                Ok(thing) => return Some(thing),
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => self.bell.wait(count, Duration::from_secs(1)),
            }
        }
    }
}
