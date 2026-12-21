//! A plugin's lane: in the threaded web build its formats and jobs run on
//! a worker apart, not on the page's thread, so the page carries on drawing while
//! they run: a worker with an instance of the app's module on a memory of
//! its own (gw-threads'
//! `spawn_apart`), not the app's. The worker makes its side instance
//! (`side.rs`) from the plugin's bytes, then serves calls one at a time.
//! The loader and jobs call from workers of the app, which may wait: each
//! puts its call in the plugin's [`Mailbox`] and waits for the answer.
//!
//! Nothing of the app's memory is the worker's: a call's data is copied
//! there as bytes (`wire.rs`, a [`Call`]), and what it came to copied back
//! ([`Return`]). So a call over its time limit, or a job cancelled, can end
//! the worker (the browser's `terminate`) wherever it is, and nothing the
//! app has stays locked or leaks: the worker's memory goes with it. The
//! page's keeper then starts another.
//!
//! The mailbox is the only thing both touch: a few numbers in the app's
//! memory, changed with atomics alone (the worker can't take a lock of the
//! app's, and mustn't). Its `state` says whose turn it is and of which
//! generation of worker; each step is a compare-and-swap on the whole of
//! it, so a step of a worker already replaced always fails. The worker
//! reads a call's bytes, and writes its answer's, only in the steps where
//! the caller waits for that, so the caller's buffers outlive both.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use gw_plugin_api::gw_core::progress::Progress;
use js_sys::{Atomics, Int32Array, Uint8Array, WebAssembly};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

use crate::call::{Call, Return};
use crate::calls::Marking;
use crate::job::Reporting;
use crate::side::{self, Side, Source};
use crate::wire::{self, In, Out, Wire};
use crate::{Limits, engine};

/// What a plugin's worker makes its side instance from, sent there as
/// bytes.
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
        let linker = crate::loading::linker(&engine)?;
        let component = wcmp::Component::new(&engine, &self.bytes).await?;
        let (name, limits, jobs) = (self.name.clone(), self.limits, self.jobs);
        Ok(Source {
            engine,
            linker: Rc::new(linker),
            component,
            state: Box::new(move || crate::instance::new_state(&name, limits, jobs)),
            marking: Marking::new(&self.id, None),
        })
    }
}

fn put_duration(out: &mut Out, d: Duration) {
    out.u64(d.as_nanos().try_into().unwrap_or(u64::MAX));
}

fn get_duration(input: &mut In<'_>) -> wire::Result<Duration> {
    Ok(Duration::from_nanos(input.u64()?))
}

impl Wire for Seed {
    fn put(&self, out: &mut Out) {
        out.pod(&self.bytes);
        out.str(&self.name);
        out.str(&self.id);
        let l = self.limits;
        for d in [l.time, l.view_time, l.file_time] {
            put_duration(out, d);
        }
        out.len(l.memory);
        out.len(l.host_memory);
        out.bool(self.jobs);
    }

    fn get(input: &mut In<'_>) -> wire::Result<Self> {
        let bytes = Arc::new(input.pod()?);
        let (name, id) = (input.str()?, input.str()?);
        let limits = Limits {
            time: get_duration(input)?,
            view_time: get_duration(input)?,
            file_time: get_duration(input)?,
            memory: input.u64()? as usize,
            host_memory: input.u64()? as usize,
        };
        Ok(Self {
            bytes,
            name,
            id,
            limits,
            jobs: input.bool()?,
        })
    }
}

/// What a worker apart answers a call with.
struct Envelope {
    made: Result<Return, String>,
    /// Its memory has grown large (a big file): it should be replaced, as
    /// a memory never shrinks.
    retire: bool,
}

impl Wire for Envelope {
    fn put(&self, out: &mut Out) {
        out.put(&self.made);
        out.bool(self.retire);
    }

    fn get(input: &mut In<'_>) -> wire::Result<Self> {
        Ok(Self {
            made: input.get()?,
            retire: input.bool()?,
        })
    }
}

/// A worker whose memory has grown past this after a call is replaced.
const RETIRE: f64 = 256.0 * 1024.0 * 1024.0;

/// Whose turn it is in a [`Mailbox`]: the low bits of its `state`, under
/// the worker's generation.
mod phase {
    /// No call: a caller may claim it.
    pub(super) const IDLE: u32 = 0;
    /// A caller is putting its call in.
    pub(super) const CLAIMED: u32 = 1;
    /// The call is in: the worker may take it (or the caller withdraw it).
    pub(super) const POSTED: u32 = 2;
    /// The worker is copying the call: the caller waits.
    pub(super) const TAKEN: u32 = 3;
    /// The worker is running it: the caller may end it.
    pub(super) const RUNNING: u32 = 4;
    /// The answer is made, `answer_len` bytes: the caller makes room.
    pub(super) const READY: u32 = 5;
    /// The room is at `answer`: the worker is copying the answer there.
    pub(super) const ROOM: u32 = 6;
    /// The answer is in the room.
    pub(super) const ANSWERED: u32 = 7;
    /// The caller ended it: the keeper is replacing the worker.
    pub(super) const ENDED: u32 = 8;
    /// The worker stopped (or is to be replaced): the next caller asks the
    /// keeper for another.
    pub(super) const DEAD: u32 = 9;
}

const PHASE_BITS: u32 = 4;

fn word(generation: u32, phase: u32) -> u32 {
    (generation << PHASE_BITS) | phase
}

fn generation_of(word: u32) -> u32 {
    word >> PHASE_BITS
}

fn phase_of(word: u32) -> u32 {
    word & ((1 << PHASE_BITS) - 1)
}

/// The generation after `generation` (wrapping in the bits there are).
fn next(generation: u32) -> u32 {
    (generation + 1) & (u32::MAX >> PHASE_BITS)
}

/// The numbers a plugin's callers and its worker apart share, in the app's
/// memory. The worker reads and writes them by their index (as `i32`s),
/// with the browser's `Atomics`.
#[derive(Default)]
#[repr(C)]
pub(crate) struct Mailbox {
    state: AtomicU32,
    /// Where the call's bytes are, in the app's memory.
    request: AtomicU32,
    request_len: AtomicU32,
    /// Where the room for the answer is, and how many bytes it needs.
    answer: AtomicU32,
    answer_len: AtomicU32,
    /// A job's progress, as `f32` bits.
    done: AtomicU32,
}

/// The fields' indices, from the mailbox's.
const STATE: u32 = 0;
const REQUEST: u32 = 1;
const REQUEST_LEN: u32 = 2;
const ANSWER: u32 = 3;
const ANSWER_LEN: u32 = 4;
const DONE: u32 = 5;

/// The app's memory as `i32`s, as the browser's `Atomics` take it.
fn app_view() -> Int32Array {
    let memory: WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
    Int32Array::new(&memory.buffer())
}

/// `atomic`'s index in [`app_view`].
fn index(atomic: &AtomicU32) -> u32 {
    std::ptr::from_ref(atomic) as u32 / 4
}

/// Wakes whoever waits on `atomic`.
fn notify(atomic: &AtomicU32) {
    let _ = Atomics::notify(&app_view(), index(atomic));
}

/// Waits until `atomic` isn't `seen` (or it's woken), for `timeout` at most.
/// Not on the page's thread, which can't wait.
fn wait(atomic: &AtomicU32, seen: u32, timeout: Duration) {
    let ms = timeout.as_secs_f64() * 1000.0;
    let _ = Atomics::wait_with_timeout(&app_view(), index(atomic), seen as i32, ms);
}

/// A plugin's worker apart for formats and jobs, as a [`crate::Template`]
/// holds it. Dropping it ends the worker.
pub(crate) struct Lane {
    /// Leaked (a few bytes per plugin started): a worker ended may touch it
    /// a moment after, until the browser has stopped it.
    mailbox: &'static Mailbox,
    /// To the page's keeper: end the worker of this generation and start
    /// another.
    restart: async_channel::Sender<u32>,
}

/// How often a waiting caller looks at its time limit and cancel.
const POLL: Duration = Duration::from_millis(20);

impl Lane {
    /// Starts the plugin's worker. Call it on the page's thread, which
    /// keeps the worker (and starts another when it's ended).
    pub(crate) fn new(seed: Seed) -> Self {
        let mailbox: &'static Mailbox = Box::leak(Box::default());
        let (restart, restarts) = async_channel::unbounded();
        let name = seed.name.clone();
        // In the browser's memory, not the app's: sent to each worker.
        let seed = Uint8Array::from(&wire::encode(&seed)[..]);
        wasm_bindgen_futures::spawn_local(keep(name, seed, mailbox, restarts));
        Self { mailbox, restart }
    }

    fn restart(&self, generation: u32) {
        let _ = self.restart.try_send(generation);
    }
}

/// The page's side: starts a worker for each generation, and ends it when a
/// caller asks (or when the [`Lane`] is dropped, which closes `restarts`).
async fn keep(
    name: String,
    seed: Uint8Array,
    mailbox: &'static Mailbox,
    restarts: async_channel::Receiver<u32>,
) {
    // The generation being ended, so its worker's end isn't taken for a
    // crash.
    let ending = Rc::new(Cell::new(None));
    let mut generation = 0;
    let mut worker = start(&name, &seed, mailbox, generation, &ending);
    while let Ok(asked) = restarts.recv().await {
        // Others are late: that generation ended already.
        if asked != generation {
            continue;
        }
        ending.set(Some(generation));
        worker.terminate();
        generation = next(generation);
        mailbox.state.store(word(generation, phase::IDLE), SeqCst);
        notify(&mailbox.state);
        worker = start(&name, &seed, mailbox, generation, &ending);
        log::info!("{name}: its formats and jobs start again");
    }
    ending.set(Some(generation));
    worker.terminate();
    mailbox
        .state
        .store(word(next(generation), phase::DEAD), SeqCst);
    notify(&mailbox.state);
}

/// Starts generation `generation` of the plugin's worker.
fn start(
    name: &str,
    seed: &Uint8Array,
    mailbox: &'static Mailbox,
    generation: u32,
    ending: &Rc<Cell<Option<u32>>>,
) -> gw_threads::Apart {
    let args = js_sys::Array::of4(
        &wasm_bindgen::memory(),
        &index(&mailbox.state).into(),
        &generation.into(),
        seed,
    );
    let (name, ending) = (name.to_owned(), Rc::clone(ending));
    gw_threads::spawn_apart("gw_plugin_wasm_apart", &args, move |_| {
        if ending.get() == Some(generation) {
            return;
        }
        // It stopped of itself: callers waiting on it give up, and the next
        // call has it started again.
        log::error!("{name}: its formats' and jobs' worker stopped");
        let state = &mailbox.state;
        let mut seen = state.load(SeqCst);
        while generation_of(seen) == generation {
            match state.compare_exchange(seen, word(generation, phase::DEAD), SeqCst, SeqCst) {
                Ok(_) => break,
                Err(now) => seen = now,
            }
        }
        notify(state);
    })
}

/// Whether this is the page's thread, which may not wait.
fn on_page() -> bool {
    js_sys::Reflect::has(&js_sys::global(), &"document".into()).unwrap_or(false)
}

/// How many times a call is put in again when its worker was replaced
/// before it ran.
const TRIES: u32 = 3;

impl Lane {
    /// Makes `call` on the plugin's worker and waits for what it came to.
    /// One running over `limit`, or whose `progress` is cancelled, ends the
    /// worker (another is started) and fails, saying why. The limit counts
    /// from when it starts running, not while it waits its turn.
    pub(crate) fn call(
        &self,
        name: &str,
        call: &Call,
        limit: Option<Duration>,
        progress: Option<&Progress>,
    ) -> Result<Return, String> {
        if on_page() {
            return Err(
                "a plugin's formats and jobs run on its worker in the threaded build, which the \
                 page's own thread can't wait for"
                    .into(),
            );
        }
        let request = wire::encode(call);
        let cancelled = || progress.is_some_and(Progress::is_cancelled);
        for _ in 0..TRIES {
            let Some(generation) = self.claim(&cancelled)? else {
                return Err("cancelled".into());
            };
            match self.post(name, generation, &request, limit, progress)? {
                Some(made) => return made,
                // Its worker was replaced before it ran: put it in again.
                None => continue,
            }
        }
        Err("its worker kept stopping: try again".into())
    }

    /// Waits for the mailbox and claims it: its generation, or `None` if
    /// cancelled meanwhile.
    fn claim(&self, cancelled: &impl Fn() -> bool) -> Result<Option<u32>, String> {
        let state = &self.mailbox.state;
        loop {
            if cancelled() {
                return Ok(None);
            }
            let seen = state.load(SeqCst);
            let generation = generation_of(seen);
            match phase_of(seen) {
                phase::IDLE => {
                    let claimed = word(generation, phase::CLAIMED);
                    if state
                        .compare_exchange(seen, claimed, SeqCst, SeqCst)
                        .is_ok()
                    {
                        return Ok(Some(generation));
                    }
                    continue;
                }
                phase::DEAD => self.restart(generation),
                _ => {}
            }
            wait(state, seen, POLL);
        }
    }

    /// Puts `request` in the mailbox claimed for `generation` and waits for
    /// its answer: `None` if the worker was replaced before it ran it.
    fn post(
        &self,
        name: &str,
        generation: u32,
        request: &[u8],
        limit: Option<Duration>,
        progress: Option<&Progress>,
    ) -> Result<Option<Result<Return, String>>, String> {
        let mailbox = self.mailbox;
        let state = &mailbox.state;
        mailbox.request.store(request.as_ptr() as u32, SeqCst);
        mailbox.request_len.store(request.len() as u32, SeqCst);
        mailbox.done.store(0, SeqCst);
        let claimed = word(generation, phase::CLAIMED);
        let posted = word(generation, phase::POSTED);
        if state
            .compare_exchange(claimed, posted, SeqCst, SeqCst)
            .is_err()
        {
            return Ok(None);
        }
        notify(state);
        // The room for the answer: the worker writes there only in `ROOM`,
        // which this waits out.
        let mut room = Vec::new();
        let mut running = None;
        loop {
            let seen = state.load(SeqCst);
            if generation_of(seen) != generation {
                return match running {
                    None => Ok(None),
                    Some(_) => Err("its worker stopped".into()),
                };
            }
            match phase_of(seen) {
                phase::POSTED if progress.is_some_and(Progress::is_cancelled) => {
                    let withdrawn = word(generation, phase::IDLE);
                    if state
                        .compare_exchange(seen, withdrawn, SeqCst, SeqCst)
                        .is_ok()
                    {
                        notify(state);
                        return Ok(Some(Err("cancelled".into())));
                    }
                    continue;
                }
                phase::RUNNING => {
                    let since = *running.get_or_insert_with(web_time::Instant::now);
                    if let Some(progress) = progress {
                        let _ = progress.set(f32::from_bits(mailbox.done.load(SeqCst)));
                    }
                    let took = since.elapsed();
                    let why = match limit.filter(|limit| took > *limit) {
                        Some(limit) => Some(format!(
                            "it ran for {} ms, over its time limit of {} ms",
                            took.as_millis(),
                            limit.as_millis()
                        )),
                        None if progress.is_some_and(Progress::is_cancelled) => {
                            Some("cancelled".to_owned())
                        }
                        None => None,
                    };
                    if let Some(why) = why {
                        let ended = word(generation, phase::ENDED);
                        if state.compare_exchange(seen, ended, SeqCst, SeqCst).is_ok() {
                            log::error!("{name}: {why}");
                            self.restart(generation);
                            return Ok(Some(Err(format!("the plugin stopped: {why}"))));
                        }
                        // It answered meanwhile.
                        continue;
                    }
                }
                phase::READY => {
                    room = vec![0; mailbox.answer_len.load(SeqCst) as usize];
                    mailbox.answer.store(room.as_ptr() as u32, SeqCst);
                    let ready = word(generation, phase::ROOM);
                    if state.compare_exchange(seen, ready, SeqCst, SeqCst).is_ok() {
                        notify(state);
                    }
                    continue;
                }
                phase::ANSWERED => {
                    let envelope = wire::decode::<Envelope>(&room);
                    let retire = envelope.as_ref().is_ok_and(|e| e.retire);
                    // A worker grown large is replaced before the next call.
                    let next = if retire { phase::DEAD } else { phase::IDLE };
                    state.store(word(generation, next), SeqCst);
                    notify(state);
                    if retire {
                        self.restart(generation);
                    }
                    return Ok(Some(match envelope {
                        Ok(envelope) => envelope.made,
                        Err(why) => Err(format!("its answer couldn't be read: {why}")),
                    }));
                }
                phase::DEAD => {
                    self.restart(generation);
                    return match running {
                        None => Ok(None),
                        Some(_) => Err("its worker stopped".into()),
                    };
                }
                phase::POSTED | phase::TAKEN | phase::ROOM => {}
                other => return Err(format!("its mailbox is in step {other}, not this call's")),
            }
            wait(state, seen, POLL);
        }
    }
}

/// The app's memory and the plugin's mailbox in it, as a worker apart sees
/// them: through the browser.
struct App {
    memory: WebAssembly::Memory,
    /// The mailbox's first field's index in `view`: it was there before,
    /// so a view made now always reaches it.
    at: u32,
    view: Int32Array,
}

impl App {
    fn new(memory: WebAssembly::Memory, at: u32) -> Self {
        let view = Int32Array::new(&memory.buffer());
        Self { memory, at, view }
    }

    fn load(&self, field: u32) -> u32 {
        Atomics::load(&self.view, self.at + field).unwrap_or_default() as u32
    }

    fn store(&self, field: u32, value: u32) {
        let _ = Atomics::store(&self.view, self.at + field, value as i32);
    }

    /// Changes `field` from `from` to `to`, if it's `from` still.
    fn swap(&self, field: u32, from: u32, to: u32) -> bool {
        let at = self.at + field;
        Atomics::compare_exchange(&self.view, at, from as i32, to as i32)
            .is_ok_and(|was| was as u32 == from)
    }

    fn notify(&self, field: u32) {
        let _ = Atomics::notify(&self.view, self.at + field);
    }

    /// Waits until `field` isn't `seen`, for `timeout` at most.
    fn wait(&self, field: u32, seen: u32, timeout: Duration) {
        let ms = timeout.as_secs_f64() * 1000.0;
        let _ = Atomics::wait_with_timeout(&self.view, self.at + field, seen as i32, ms);
    }

    /// Copies `len` bytes at `at` in the app's memory.
    fn read(&self, at: u32, len: u32) -> Vec<u8> {
        let from = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, len);
        let mut bytes = vec![0; len as usize];
        from.copy_to(&mut bytes);
        bytes
    }

    /// Copies `bytes` to `at` in the app's memory.
    fn write(&self, at: u32, bytes: &[u8]) {
        let len = bytes.len() as u32;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, len)
            .copy_from(bytes);
    }
}

/// How long an idle worker apart waits before looking again (a call or the
/// keeper wakes it before).
const IDLE: Duration = Duration::from_secs(1);

/// A worker apart's start (gw-threads' `worker.js` calls it, after `main`):
/// serves generation `generation`'s calls in the mailbox at index
/// `mailbox` of the app's `memory`, with the plugin's [`Seed`] in `seed`.
#[wasm_bindgen]
#[expect(
    unreachable_pub,
    reason = "gw-threads' worker.js calls it by name: wasm-bindgen exports it whatever its path"
)]
pub fn gw_plugin_wasm_apart(
    memory: WebAssembly::Memory,
    mailbox: u32,
    generation: u32,
    seed: Vec<u8>,
) -> js_sys::Promise {
    gw_threads::alone();
    wasm_bindgen_futures::future_to_promise(async move {
        match wire::decode::<Seed>(&seed) {
            Ok(seed) => serve(App::new(memory, mailbox), generation, seed).await,
            Err(why) => log::error!("a plugin's worker got a seed it couldn't read: {why}"),
        }
        Ok(JsValue::TRUE)
    })
}

/// Lets the worker's event loop run what's queued (wcmp's and the futures'
/// work): it waits for calls without it.
async fn breathe() {
    let _ = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&JsValue::NULL)).await;
}

/// The worker's side: makes the side instance, then runs calls as they
/// come, until it's replaced.
async fn serve(app: App, generation: u32, seed: Seed) {
    let started = web_time::Instant::now();
    let source = match seed.source().await {
        Ok(source) => Ok(Rc::new(source)),
        Err(error) => Err(format!(
            "its formats and jobs couldn't start: {}",
            engine::why(&error)
        )),
    };
    let make = async |source: &Rc<Source>| {
        Side::make(source).await.map_err(|error| {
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
    let app = Rc::new(app);
    let at = |phase| word(generation, phase);
    loop {
        let seen = app.load(STATE);
        if generation_of(seen) != generation {
            // Replaced: the keeper ends this worker.
            return;
        }
        if seen != at(phase::POSTED) || !app.swap(STATE, seen, at(phase::TAKEN)) {
            app.wait(STATE, seen, IDLE);
            breathe().await;
            continue;
        }
        let request = app.read(app.load(REQUEST), app.load(REQUEST_LEN));
        if !app.swap(STATE, at(phase::TAKEN), at(phase::RUNNING)) {
            return;
        }
        app.notify(STATE);
        let (made, stopped) = run(&app, &mut side, &source, &seed, &request);
        let grown = wasm_bindgen::memory()
            .unchecked_into::<WebAssembly::Memory>()
            .buffer()
            .unchecked_into::<js_sys::SharedArrayBuffer>()
            .byte_length() as f64;
        let answer = wire::encode(&Envelope {
            made,
            retire: grown > RETIRE,
        });
        app.store(ANSWER_LEN, answer.len() as u32);
        // Fails if the caller ended it meanwhile (it's being replaced).
        if !app.swap(STATE, at(phase::RUNNING), at(phase::READY)) {
            return;
        }
        app.notify(STATE);
        loop {
            let seen = app.load(STATE);
            if seen == at(phase::ROOM) {
                break;
            }
            if seen != at(phase::READY) {
                return;
            }
            app.wait(STATE, seen, IDLE);
        }
        app.write(app.load(ANSWER), &answer);
        if !app.swap(STATE, at(phase::ROOM), at(phase::ANSWERED)) {
            return;
        }
        app.notify(STATE);
        if let (Some(why), Ok(source)) = (stopped, &source) {
            log::error!("{}: {why}", seed.name);
            side = make(source).await;
        }
        breathe().await;
    }
}

/// Runs the call in `request` on `side`: what it came to, and why the side
/// instance stopped, if it trapped.
fn run(
    app: &Rc<App>,
    side: &mut Result<Side, String>,
    source: &Result<Rc<Source>, String>,
    seed: &Seed,
    request: &[u8],
) -> (Result<Return, String>, Option<String>) {
    let call = match wire::decode::<Call>(request) {
        Ok(call) => call,
        Err(why) => return (Err(format!("a call it couldn't read: {why}")), None),
    };
    let (side, source) = match (side, source) {
        (Ok(side), Ok(source)) => (side, source),
        (Err(why), _) => return (Err(why.clone()), None),
        (Ok(_), Err(why)) => return (Err(why.clone()), None),
    };
    side::afresh(side.store.data_mut(), (source.state)());
    let reporting = {
        let app = Rc::clone(app);
        Reporting::Through(Box::new(move |fraction: f32| {
            app.store(DONE, fraction.to_bits());
        }))
    };
    let _marked = source.marking.begin();
    match call.run(side, seed.limits.host_memory, Some(reporting)) {
        Ok(made) => (made, None),
        Err(trap) => {
            let why = engine::why(&trap);
            (Err(format!("the plugin stopped: {why}")), Some(why))
        }
    }
}
