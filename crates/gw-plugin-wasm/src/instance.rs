//! The instance handle: a started component's store on its thread, the
//! UI's side of it that menu items, panels and tools call through, and the
//! template a fresh instance is started from for formats and jobs.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, mpsc};

use gw_plugin_api::glam::Vec3;
#[cfg(wcmp)]
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::gw_core::{Base, Document, Named, ShaderColors, Trs};
use gw_plugin_api::{EditorContext, JobHandle};
#[cfg(not(wcmp))]
use wasmtime::StoreLimitsBuilder;
#[cfg(not(wcmp))]
use wasmtime::component::InstancePre;

use crate::answer::{Answer, Asking, Pending, Reply};
#[cfg(not(wcmp))]
use crate::bindings::exports::gausswerk::plugin::formats;
#[cfg(not(wcmp))]
use crate::bindings::exports::gausswerk::plugin::jobs;
use crate::bindings::exports::gausswerk::plugin::{
    answering, events, menus, panels, sections, tools,
};
use crate::bindings::gausswerk::plugin::viewport::InputKind;
use crate::calls::Calls;
#[cfg(wcmp)]
use crate::calls::Marking;
#[cfg(not(wcmp))]
use crate::deadline;
use crate::engine::{Resource, ResourceTable, Store};
use crate::host::{Lent, LentDocument, Seen, State};
use crate::registry::{Change, Command, Looks, MenuLook, ToolLook, ToolSpec};
#[cfg(not(wcmp))]
use crate::ticks;
use crate::viewport::{Camera, HandleDrag, InputEvent, Mark};
use crate::widget::{Event, Row, Widget};
use crate::{Action, Limits, allowing, allowing_tool, apply_gpu, shader_colors};

/// `event` as the WIT file's `app-event` names it (its kind and name), if
/// it's of a kind the file names.
pub(crate) fn app_event(event: &gw_plugin_api::AppEvent) -> Option<(String, Option<String>)> {
    use gw_plugin_api::AppEvent as E;
    let (kind, name) = match event {
        E::Opened { name } => ("opened", Some(name.clone())),
        E::Closed => ("closed", None),
        E::Edited { name } => ("edited", Some(name.clone())),
        E::Undone { name } => ("undone", Some(name.clone())),
        E::Redone { name } => ("redone", Some(name.clone())),
        E::Saved { path } => ("saved", Some(path.clone())),
        E::ToolChanged { tool } => ("tool-changed", tool.clone()),
        _ => return None,
    };
    Some((kind.into(), name))
}

/// What starting an instance of a plugin takes. Unlike an [`Instance`], it
/// can be shared with worker threads (`Send + Sync`, in an `Arc`), so
/// formats and jobs keep one and start a fresh instance from it for each
/// file or job.
pub(crate) struct Template {
    /// The plugin's file name, to tag its log lines.
    pub(crate) name: String,
    /// The component, compiled and linked.
    #[cfg(not(wcmp))]
    pub(crate) pre: InstancePre<State>,
    pub(crate) limits: Limits,
    /// Where its `formats` exports are, if it has them.
    #[cfg(not(wcmp))]
    pub(crate) formats: Option<formats::GuestIndices>,
    #[cfg(not(wcmp))]
    pub(crate) jobs: Option<jobs::GuestIndices>,
    /// Whether it exports `jobs`, so it may ask for one.
    #[cfg(wcmp)]
    pub(crate) jobs: bool,
    /// Its formats' and jobs' instance, on wcmp (see `side.rs`).
    #[cfg(wcmp)]
    pub(crate) side: crate::side::Key,
    /// Its formats' and jobs' worker, in the threaded web build, if it has
    /// either (`lane.rs`).
    #[cfg(web_threads)]
    pub(crate) lane: Option<crate::lane::Lane>,
}

/// The data of a store for one instance of plugin `name`, which exports
/// `jobs` if `jobs`.
pub(crate) fn new_state(name: &str, limits: Limits, jobs: bool) -> State {
    State {
        name: name.to_owned(),
        // Its stderr goes to the log, so a guest's panic message shows
        // tagged with its name.
        stderr: crate::stderr::StderrLines::new(name),
        table: ResourceTable::new(),
        #[cfg(not(wcmp))]
        limits: StoreLimitsBuilder::new().memory_size(limits.memory).build(),
        file: Default::default(),
        mesh: Default::default(),
        files: Default::default(),
        job: crate::job::JobState::new(jobs),
        edit: crate::edit::EditState::new(limits.host_memory),
        tool: Default::default(),
        app: Default::default(),
        requests: Default::default(),
        registry: Default::default(),
        ui: Default::default(),
        view: Default::default(),
        source: None,
        event: None,
        seen: Seen::default(),
    }
}

impl Template {
    /// The data of a store for one instance.
    pub(crate) fn state(&self) -> State {
        #[cfg(not(wcmp))]
        let jobs = self.jobs.is_some();
        #[cfg(wcmp)]
        let jobs = self.jobs;
        new_state(&self.name, self.limits, jobs)
    }

    /// A store for one instance, with the plugin's limits.
    #[cfg(not(wcmp))]
    pub(crate) fn store(&self) -> Store<State> {
        let mut store = Store::new(self.pre.engine(), self.state());
        store.limiter(|state| &mut state.limits);
        store
    }

    /// Makes `call` on the plugin's side instance (`side.rs`), or in the
    /// threaded build on its worker apart (`lane.rs`), with its time limit
    /// and a job's `progress`. A trap ends only the side instance (or the
    /// worker): the plugin's menus, panels and tools carry on.
    #[cfg(wcmp)]
    pub(crate) fn call(
        &self,
        call: crate::call::Call,
        progress: Option<&Progress>,
    ) -> Result<crate::call::Return, String> {
        let limit = call.limit(&self.limits);
        #[cfg(web_threads)]
        if let Some(lane) = &self.lane {
            return lane.call(&self.name, &call, limit, progress);
        }
        let room = self.limits.host_memory;
        let reporting = progress.map(|progress| crate::job::Reporting::To(progress.clone()));
        #[cfg(not(target_arch = "wasm32"))]
        let call = crate::call::through_wire(call)?;
        let made = crate::side::call(&self.side, &self.name, limit, move |side| {
            call.run(side, room, reporting)
        })?;
        #[cfg(not(target_arch = "wasm32"))]
        let made = crate::call::back_through_wire(made)?;
        Ok(made)
    }

    /// Calls `f` with a fresh instance's `formats` exports, with `file` in
    /// its store and the time limit for files, and returns what `file`
    /// holds then. A trap ends only this instance: the plugin's others
    /// carry on.
    #[cfg(not(wcmp))]
    pub(crate) fn file_call(
        &self,
        file: crate::format::FileState,
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> crate::engine::Result<Result<(), String>>,
    ) -> Result<crate::format::FileState, String> {
        let indices = self.formats.as_ref().ok_or("the plugin has no formats")?;
        self.fresh_call(|store, instance| {
            store.data_mut().file = file;
            let guest = indices.load(&mut *store, instance)?;
            let result = f(&guest, store)?;
            Ok(result.map(|()| std::mem::take(&mut store.data_mut().file)))
        })
    }

    /// As [`Self::file_call`], for mesh formats: `setup` readies the store
    /// for `f`, and `take` takes what it made.
    #[cfg(not(wcmp))]
    pub(crate) fn mesh_call<R>(
        &self,
        setup: impl FnOnce(&mut State),
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> crate::engine::Result<Result<(), String>>,
        take: impl FnOnce(&mut State) -> R,
    ) -> Result<R, String> {
        let indices = self.formats.as_ref().ok_or("the plugin has no formats")?;
        self.fresh_call(|store, instance| {
            setup(store.data_mut());
            let guest = indices.load(&mut *store, instance)?;
            let result = f(&guest, store)?;
            Ok(result.map(|()| take(store.data_mut())))
        })
    }

    /// Calls `f` with a fresh instance and its store, with the time limit
    /// for files. A trap ends only this instance: the plugin's others carry
    /// on.
    #[cfg(not(wcmp))]
    fn fresh_call<R>(
        &self,
        f: impl FnOnce(
            &mut Store<State>,
            &wasmtime::component::Instance,
        ) -> crate::engine::Result<Result<R, String>>,
    ) -> Result<R, String> {
        // A closure, so `?` can be used on wasmtime's errors inside it, and
        // they be turned into messages in one place below.
        let run = || -> crate::engine::Result<Result<R, String>> {
            let mut store = self.store();
            deadline(&mut store, ticks(self.limits.file_time));
            let instance = self.pre.instantiate(&mut store)?;
            f(&mut store, &instance)
        };
        run().unwrap_or_else(|trap| {
            let why = format!("{trap:#}");
            log::error!("{}: {why}", self.name);
            Err(format!("the plugin stopped: {why}"))
        })
    }
}

/// A loaded component, shared by its menu items, panels and tools. Its
/// store is on a thread of its own (see `calls.rs`): this is the UI's side.
pub(crate) struct Instance {
    /// Sends its calls to its thread.
    pub(crate) calls: Calls,
    /// The calls asked for since the last were sent: sent at the end of
    /// the frame ([`Instance::send`]), after its edits, each with a
    /// snapshot of the document as they left it. (Sent earlier, a call
    /// still running when the edits are made would make them copy what
    /// they change, as its snapshot still holds it.)
    pub(crate) outbox: RefCell<Vec<Outgoing>>,
    /// What the app says about the scene, as the frame hook last saw it,
    /// lent with the document.
    pub(crate) seen: Cell<Seen>,
    /// For the formats and jobs, which run in instances of their own.
    pub(crate) template: Arc<Template>,
    /// Each call's time limit, in clock ticks.
    pub(crate) ticks: u64,
    /// A panel's `view`'s and `overlay`'s.
    pub(crate) view_ticks: u64,
    /// Counts the calls that may change what the plugin shows (menu
    /// items, events, loaded settings), so views, overlays and tool
    /// options kept from before can tell they're out of date.
    pub(crate) changes: Cell<u64>,
    /// The answers to its menu items, panels' events and tools' hits, for
    /// its frame hook to do.
    pub(crate) answers: crate::answer::Answers,
    /// The answers still to come to a tool's calls when it was
    /// deactivated, and its name: the frame hook makes their edits.
    pub(crate) left: RefCell<Vec<(String, Pending<crate::tool::ToolAnswer>)>>,
    /// Its panels and tools, whose settings are kept.
    pub(crate) owners: Vec<Owner>,
    /// Their settings, asked for again after each change.
    pub(crate) settings: RefCell<Asking<u64, SettingsAnswer>>,
    /// It exports `events`, so it's told what happens.
    pub(crate) hears_events: bool,
    /// The GPU work its finished jobs handed back, for its frame hook.
    pub(crate) after_jobs: crate::job::AfterJobs,
    /// It exports `answering`, so its requests are made.
    pub(crate) takes_answers: bool,
    /// The looks of its menu items and tools as its calls changed them
    /// ([`Self::take_changes`]).
    pub(crate) looks: RefCell<Looks>,
    /// Where its calls send the changes they made through kept handles,
    /// and where they come in.
    pub(crate) change_sender: mpsc::Sender<Vec<Change>>,
    pub(crate) change_receiver: mpsc::Receiver<Vec<Change>>,
    /// How many times changes came in: an item that saw this many since
    /// its last look has the latest.
    pub(crate) looks_changed: Cell<u64>,
    /// The requests its calls made (menu items', panels', tools' and
    /// `answered`), for the frame hook to ask the app for, with whose they
    /// are (to tag a failure) and the ids the plugin was given. Through the
    /// hook, whose frame comes whether or not a panel is shown or a tool
    /// active (see `requests.rs`).
    pub(crate) hook_asks: RefCell<Vec<(String, u64, gw_plugin_api::Request)>>,
    /// The jobs whose ends the plugin asked to hear, for the frame hook to
    /// ask the app for: the id the plugin was given, the job's name and
    /// its handle.
    pub(crate) watching: RefCell<Vec<(u64, String, JobHandle)>>,
    /// Their settings as last answered, for the app to save.
    pub(crate) saved: RefCell<BTreeMap<Owner, String>>,
    /// Its panels' titles ([`crate::panel::WasmPanel`]): the colors a call made
    /// for one sets (an event's, an answer's to what it asked) are the
    /// panel's (`panel_colors`).
    pub(crate) panel_titles: RefCell<BTreeSet<String>>,
    /// The colors (`set-splat-colors`) its panels' calls set, by the
    /// panel's title, for the panel to set with its own context: the app
    /// keeps a panel's colors only while it's open, and tells them by the
    /// context they're set with. Set by the frame hook, the hook's would
    /// stay.
    pub(crate) panel_colors: RefCell<BTreeMap<String, Option<ShaderColors>>>,
}

/// A started component's store and the exports called on it, on its
/// thread.
pub(crate) struct Running {
    pub(crate) store: Store<State>,
    pub(crate) menus: Option<menus::Guest>,
    pub(crate) panels: Option<panels::Guest>,
    pub(crate) sections: Option<sections::Guest>,
    pub(crate) tools: Option<tools::Guest>,
    pub(crate) events: Option<events::Guest>,
    pub(crate) answering: Option<answering::Guest>,
    /// Where its calls are marked while they run, on wcmp.
    #[cfg(wcmp)]
    pub(crate) marking: Marking,
}

/// A panel or tool, by id, whose settings are kept.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Owner {
    Panel(String),
    Tool(String),
}

/// Each panel's and tool's answer to `save-settings`.
pub(crate) type SettingsAnswer = Vec<(Owner, Result<Option<String>, CallError>)>;

/// Why a call failed.
#[derive(Debug)]
pub enum CallError {
    /// The plugin returned an error.
    Plugin(String),
    /// The plugin trapped (and is now switched off), or was already.
    Trapped(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plugin(message) => f.write_str(message),
            Self::Trapped(message) => write!(f, "the plugin stopped: {message}"),
        }
    }
}

/// A call asked for, to send with the document as the frame left it (if
/// one is open). On the UI's side, so not `Send` itself.
pub(crate) type Outgoing = Box<dyn FnOnce(&Calls, Option<&Lent>)>;

/// What a call into a tool does on the plugin's thread: `input`,
/// `picked`, `gizmo-moved`, `command` or `set-option`, with its
/// arguments moved in.
pub(crate) type ToolCall = dyn FnOnce(
        &mut Store<State>,
        &tools::Guest,
        Resource<LentDocument>,
    ) -> crate::engine::Result<Result<(), String>>
    + Send;

impl Instance {
    /// Why the plugin was switched off, if it was.
    pub(crate) fn broken(&self) -> Option<&str> {
        self.calls.shared.broken.get().map(String::as_str)
    }

    fn changed(&self) {
        self.changes.set(self.changes.get() + 1);
    }

    /// Asks for `outgoing` to be sent at the end of the frame.
    fn post(&self, outgoing: impl FnOnce(&Calls, Option<&Lent>) + 'static) {
        self.outbox.borrow_mut().push(Box::new(outgoing));
    }

    /// Sends the calls asked for since the last time, in order, those that
    /// take the document with `doc` (as the frame's edits left it). Called
    /// by the frame hook at the end of each frame, and by [`crate::WasmPlugin`]'s
    /// own calls.
    pub(crate) fn send(&self, doc: Option<&Document>) {
        let outgoing = std::mem::take(&mut *self.outbox.borrow_mut());
        if outgoing.is_empty() {
            return;
        }
        let lent = doc.map(|doc| Lent {
            doc: doc.snapshot(),
            seen: self.seen.get(),
        });
        for outgoing in outgoing {
            outgoing(&self.calls, lent.as_ref());
        }
    }

    /// Makes a call (`f`), on the document if `on_doc`, with `ticks` to
    /// run, once sent; `deliver` gets its answer, or an error if it needs
    /// the document and none is open by then. The changes the call made
    /// through the plugin's kept handles go to the UI's side before its
    /// answer does.
    fn call<R: Send + 'static>(
        &self,
        ticks: u64,
        on_doc: bool,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> crate::engine::Result<R>
        + Send
        + 'static,
        deliver: impl FnOnce(Result<R, CallError>) + Send + 'static,
    ) {
        let changes = self.change_sender.clone();
        let f = move |running: &mut Running, doc| {
            let result = f(running, doc);
            let made = running.store.data_mut().registry.take_changes();
            if !made.is_empty() {
                // Dropped with the UI's side, which no longer needs them.
                let _ = changes.send(made);
            }
            result
        };
        self.post(move |calls, doc| match (on_doc, doc) {
            (true, None) => deliver(Err(CallError::Plugin("no document is open".into()))),
            (true, Some(doc)) => calls.call(ticks, Some(doc.clone()), f, deliver),
            (false, _) => calls.call(ticks, None, f, deliver),
        });
    }

    /// Makes a call (`f`), on the document if `on_doc`, whose answer
    /// (or why it failed) is to come.
    fn ask_flat<R: Send + 'static>(
        &self,
        ticks: u64,
        on_doc: bool,
        f: impl FnOnce(
            &mut Running,
            Resource<LentDocument>,
        ) -> crate::engine::Result<Result<R, CallError>>
        + Send
        + 'static,
    ) -> Pending<Result<R, CallError>> {
        let (deliver, pending) = crate::answer::pending();
        let deliver =
            move |answer: Result<Result<R, CallError>, CallError>| deliver(answer.and_then(|r| r));
        self.call(ticks, on_doc, f, deliver);
        pending
    }

    /// Makes a call (`f`) that answers nothing. A trap is logged, and
    /// switches the plugin off.
    fn tell(
        &self,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> crate::engine::Result<()>
        + Send
        + 'static,
    ) {
        self.call(self.ticks, false, f, |_| {});
    }

    /// The changes the plugin's calls made to its menu items and tools,
    /// applied to their looks.
    fn take_changes(&self) {
        let mut looks = self.looks.borrow_mut();
        for changes in self.change_receiver.try_iter() {
            for change in changes {
                looks.apply(change);
            }
            self.looks_changed.set(self.looks_changed.get() + 1);
        }
    }

    /// Menu item `index`'s look as the plugin's calls left it, if changes
    /// came in since `seen` said, which is brought up to date: an item
    /// asks every frame, and its look almost never changes.
    pub(crate) fn menu_look(&self, index: usize, seen: &mut u64) -> Option<MenuLook> {
        self.take_changes();
        let changed = self.looks_changed.get();
        if changed == *seen {
            return None;
        }
        *seen = changed;
        self.looks.borrow().menu_items.get(index).cloned()
    }

    /// `f` of tool `index`'s look as the plugin's calls left it.
    pub(crate) fn with_tool_look<R>(&self, index: usize, f: impl FnOnce(&ToolLook) -> R) -> R {
        self.take_changes();
        let looks = self.looks.borrow();
        match looks.tools.get(index) {
            Some(look) => f(look),
            None => f(&ToolLook::default()),
        }
    }

    /// Makes a call that may edit (`f`, a menu item, a panel's event, an
    /// answer, a tool's `deactivate`) on `doc`, and hands `deliver` what
    /// it asked for.
    fn call_editing(
        &self,
        f: impl FnOnce(
            &mut Running,
            Resource<LentDocument>,
        ) -> crate::engine::Result<Result<(), String>>
        + Send
        + 'static,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        self.changed();
        let call = move |running: &mut Running, doc| {
            let returned = f(running, doc)?;
            let base = crate::host::base()?;
            // Taken now, with the answer they belong to: the store's next
            // call starts with none. (A failed call leaves none: see
            // `edit::allowing`.)
            let asked = Reply::take(base, &mut running.store);
            Ok(returned.map(|()| asked))
        };
        let deliver = move |reply: Result<Result<Reply, String>, CallError>| {
            deliver(reply.and_then(|r| r.map_err(CallError::Plugin)))
        };
        self.call(self.ticks, true, call, deliver);
    }

    /// Runs menu item `id`; `deliver` gets its reply.
    pub(crate) fn run_menu_item(
        &self,
        id: &str,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let id = id.to_owned();
        let call = move |Running { store, menus, .. }: &mut Running, doc| {
            let menus = menus.as_ref().expect("only menus' plugins have menu items");
            allowing(store, |store| {
                crate::engine::now(menus.call_run_menu_item(store, &id, doc))
            })
        };
        self.call_editing(call, deliver);
    }

    /// Runs menu item `id`, and sends the answer to the frame hook;
    /// `label` tags a failure.
    pub(crate) fn ask_menu_item(&self, label: &str, id: &str) {
        // What it asks the GPU for is asked by the frame hook: a menu item
        // gets no answers.
        self.run_menu_item(id, self.answers.deliver(label, false));
    }

    /// Tells panel `panel` what the user did; `deliver` gets its reply.
    pub(crate) fn update(
        &self,
        panel: &str,
        event: &Event,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let (panel, event) = (panel.to_owned(), event.clone());
        let call = move |Running { store, panels, .. }: &mut Running, doc| {
            let panels = panels.as_ref().expect(NO_PANELS);
            lending(
                store,
                |state| state.ui.lend(Some(event)),
                |store| {
                    allowing(store, |store| {
                        let event = Resource::new_borrow(0);
                        crate::engine::now(panels.call_update(store, &panel, event, doc))
                    })
                },
            )
        };
        self.call_editing(call, deliver);
    }

    /// What section `panel`'s row says, whose answer is to come: an empty
    /// row from a plugin without `sections`.
    pub(crate) fn ask_row(&self, panel: &str) -> Pending<Result<Row, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, true, move |running, doc| {
            let Running {
                store, sections, ..
            } = running;
            let Some(sections) = sections.as_ref() else {
                return Ok(Ok(Row::default()));
            };
            store.data_mut().ui.lend_row();
            let rowed = crate::engine::now(sections.call_row(
                &mut *store,
                &panel,
                Resource::new_borrow(0),
                doc,
            ));
            let row = store.data_mut().ui.take_row();
            Ok(rowed?.map(|()| row).map_err(CallError::Plugin))
        })
    }

    /// Resets section `panel`, and sends what it asks for to the frame
    /// hook; `title` tags a failure.
    pub(crate) fn ask_reset(&self, title: &str, panel: &str) {
        let panel = panel.to_owned();
        let call = move |Running {
                             store, sections, ..
                         }: &mut Running,
                         doc| {
            let Some(sections) = sections.as_ref() else {
                return Ok(Err("the plugin doesn't export `sections`".into()));
            };
            allowing(store, |store| {
                crate::engine::now(sections.call_reset(store, &panel, doc))
            })
        };
        self.call_editing(call, self.answers.deliver(title, false));
    }

    /// Tells section `panel` where the drag of one of its handles took it,
    /// and sends what it asks for to the frame hook; `title` tags a
    /// failure.
    pub(crate) fn ask_handle_moved(&self, title: &str, panel: &str, drag: HandleDrag) {
        let panel = panel.to_owned();
        let call = move |Running {
                             store, sections, ..
                         }: &mut Running,
                         doc| {
            let Some(sections) = sections.as_ref() else {
                return Ok(Err("the plugin doesn't export `sections`".into()));
            };
            lending(
                store,
                |state| state.view.handle_drag = Some(drag),
                |store| {
                    allowing(store, |store| {
                        let drag = Resource::new_borrow(0);
                        crate::engine::now(sections.call_handle_moved(store, &panel, drag, doc))
                    })
                },
            )
        };
        self.call_editing(call, self.answers.deliver(title, false));
    }

    /// Tells panel `panel` what the user did, and sends the answer to the
    /// frame hook; `title` tags a failure.
    pub(crate) fn ask_update(&self, title: &str, panel: &str, event: &Event) {
        self.update(panel, event, self.answers.deliver(title, false));
    }

    /// Tells the plugin the answer to its request `id`, which `from`'s
    /// call made, and sends what it asks for to the frame hook.
    pub(crate) fn ask_answered(&self, from: &str, id: u64, answer: crate::requests::Answered) {
        let call = move |running: &mut Running, doc| {
            let Running {
                store, answering, ..
            } = running;
            let answering = answering
                .as_ref()
                .expect("only plugins that take answers ask");
            crate::requests::answering(store, id, answer, |store| {
                allowing(store, |store| {
                    crate::engine::now(answering.call_answered(store, id, doc))
                })
            })
        };
        self.call_editing(call, self.answers.deliver(from, false));
    }

    /// Takes the colors `reply` sets out of it if `from` is one of the
    /// plugin's panels, for that panel to set (`panel_colors`); says
    /// whether it took any.
    pub(crate) fn keep_panel_colors(&self, from: &str, reply: &mut Reply) -> bool {
        if !self.panel_titles.borrow().contains(from) {
            return false;
        }
        let (colors, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut reply.actions)
            .into_iter()
            .partition(|action| matches!(action, Action::SetSplatColors(_)));
        reply.actions = rest;
        let mut kept = self.panel_colors.borrow_mut();
        let took = !colors.is_empty();
        for action in colors {
            if let Action::SetSplatColors(shader) = action {
                kept.insert(from.to_owned(), shader.map(shader_colors));
            }
        }
        took
    }

    /// Keeps the requests `reply` made, for the frame hook to ask for,
    /// `from`'s; dropped if the plugin doesn't take answers.
    pub(crate) fn keep_asks(&self, from: &str, reply: &mut Reply) {
        let asks = std::mem::take(&mut reply.asks);
        if self.takes_answers {
            let asks = asks.into_iter().map(|(id, r)| (from.to_owned(), id, r));
            self.hook_asks.borrow_mut().extend(asks);
        }
    }

    /// Asks for panel `panel`'s widgets, or why they can't be shown.
    pub(crate) fn ask_view(&self, panel: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            store.data_mut().ui.begin();
            let viewed = crate::engine::now(panels.call_view(
                &mut *store,
                &panel,
                Resource::new_borrow(0),
                doc,
            ));
            let widgets = store.data_mut().ui.end();
            Ok(viewed?.and(widgets).map_err(CallError::Plugin))
        })
    }

    /// Asks for panel `panel`'s marks in the viewport, as `camera` sees
    /// the scene: none keeps those drawn.
    pub(crate) fn ask_overlay(
        &self,
        panel: &str,
        camera: Camera,
    ) -> Pending<Result<Option<Vec<Mark>>, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            let marks = lending(
                store,
                |state| state.view.camera = Some(camera),
                |store| {
                    painting(store, |store| {
                        let (camera, painter) = (Resource::new_borrow(0), Resource::new_borrow(0));
                        crate::engine::now(panels.call_overlay(store, &panel, camera, painter, doc))
                    })
                },
            )?;
            Ok(marks.map_err(CallError::Plugin))
        })
    }

    /// Does what a call asked for: its edits, each an undo step of its own,
    /// then its GPU work and status, then what it asked of the app, then
    /// the job it started, if any; and says whether it started one. Its
    /// edits are made after those asked for earlier in the frame.
    pub(crate) fn finish(&self, reply: Reply, ctx: &mut EditorContext<'_>) -> bool {
        let Reply {
            actions,
            edits,
            job,
            requests,
            base,
            ..
        } = reply;
        for crate::edit::Labeled { label, edit } in edits {
            ctx.edit_named(Named {
                name: label,
                edit,
                base,
            });
        }
        for action in actions {
            match action {
                Action::Status(message) => ctx.say(message),
                gpu => apply_gpu(gpu, ctx),
            }
        }
        for request in requests {
            crate::app_control::apply(request, ctx);
        }
        let started = job.is_some();
        if let Some(request) = job {
            let (ended, name) = (request.ended, request.name.clone());
            let handle = crate::job::start(ctx, &self.template, request, &self.after_jobs);
            // Asked for by the frame hook, which hears it whoever started
            // the job.
            if let Some(id) = ended {
                self.watching.borrow_mut().push((id, name, handle));
            }
        }
        started
    }

    /// Makes tool `tool`'s call (`call`: `input`, `picked`,
    /// `gizmo-moved`, `command` or `set-option`), lending what `lend`
    /// puts in the store, with the store told whether its gizmo is being
    /// `dragged`. One that fails is dropped whole, with all it asked for; a
    /// `one_step` one's edits are one undo step named `name`. One that asks
    /// for a redraw has its marks, as `camera` sees the scene, asked for
    /// at once, in the same turn, so they're drawn with what it did rather
    /// than a frame later (a brush's circle would trail the pointer); if
    /// they fail, so does the call.
    fn ask_tool(
        &self,
        tool: String,
        camera: Option<Camera>,
        dragged: bool,
        one_step: Option<String>,
        lend: impl FnOnce(&mut State) + Send + 'static,
        call: Box<ToolCall>,
    ) -> Pending<crate::tool::ToolAnswer> {
        let f = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            store.data_mut().tool.gizmo_dragged = dragged;
            let response = lending(store, lend, |store| {
                allowing_tool(store, |store| call(store, tools, doc))
            })?;
            if let Err(e) = response {
                discard(store);
                return Ok(Err(e));
            }
            let mut asked = crate::tool::take(store);
            let mut marks = None;
            if asked.redraw
                && let Some(camera) = camera
            {
                asked.redraw = false;
                match marks_of(store, tools, &tool, camera, Resource::new_borrow(0))? {
                    Ok(drawn) => marks = drawn,
                    Err(e) => {
                        discard(store);
                        return Ok(Err(e));
                    }
                }
            }
            let mut reply = Reply::take(crate::host::base()?, store);
            if let Some(name) = one_step {
                reply.one_step(&name);
            }
            Ok(Ok(crate::tool::ToolReply {
                marks,
                asked,
                reply,
            }))
        };
        self.ask_tool_call(self.ticks, f)
    }

    /// Makes `f`, one of a tool's calls on the document, with `ticks` to
    /// run, whose answer is to come.
    fn ask_tool_call(
        &self,
        ticks: u64,
        f: impl FnOnce(
            &mut Running,
            Resource<LentDocument>,
        ) -> crate::engine::Result<crate::tool::ToolAnswer>
        + Send
        + 'static,
    ) -> Pending<crate::tool::ToolAnswer> {
        let (deliver, pending) = crate::answer::pending();
        let deliver = move |answer: Result<crate::tool::ToolAnswer, CallError>| {
            deliver(answer.unwrap_or_else(|e| Err(e.to_string())))
        };
        self.call(ticks, true, f, deliver);
        pending
    }

    /// Tool `tool`'s marks, as `camera` sees the scene: an answer with
    /// nothing else in it, or none in place of the marks to keep those
    /// drawn. Nothing can be asked of the app: it runs outside
    /// [`allowing`]. Short, as a view is: it's asked as the tool is drawn.
    pub(crate) fn ask_marks(
        &self,
        tool: &str,
        camera: Camera,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        let base = Base::of(doc);
        let tool = tool.to_owned();
        let f = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            let marks = marks_of(store, tools, &tool, camera, doc)?;
            Ok(marks.map(|marks| crate::tool::ToolReply {
                marks,
                asked: crate::tool::Asked::default(),
                reply: Reply::take(base, store),
            }))
        };
        self.ask_tool_call(self.view_ticks, f)
    }

    /// What tool `tool` does about `input`. A press, release or key counts
    /// as a change (for panels' views and its options); moves don't.
    pub(crate) fn ask_input(
        &self,
        tool: &str,
        input: InputEvent,
        dragged: bool,
    ) -> Pending<crate::tool::ToolAnswer> {
        if !matches!(
            input.kind,
            InputKind::Hover | InputKind::Drag | InputKind::Leave
        ) {
            self.changed();
        }
        let (tool, camera) = (tool.to_owned(), input.camera.clone());
        let id = tool.clone();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_input(store, &id, Resource::new_borrow(0), doc))
        };
        self.ask_tool(
            tool,
            Some(camera),
            dragged,
            None,
            move |state| state.view.input = Some(input),
            Box::new(call),
        )
    }

    /// What tool `tool` does about a surface point it asked for. Not a
    /// change, as moves aren't: a tool following the pointer asks at every
    /// move.
    pub(crate) fn ask_picked(
        &self,
        tool: &str,
        pick: (crate::tool::PickRequest, Option<Vec3>),
        camera: Option<Camera>,
        dragged: bool,
    ) -> Pending<crate::tool::ToolAnswer> {
        let tool = tool.to_owned();
        let id = tool.clone();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_picked(store, &id, Resource::new_borrow(0), doc))
        };
        let lent = camera.clone();
        self.ask_tool(
            tool,
            camera,
            dragged,
            None,
            move |state| {
                state.tool.pick = Some(pick);
                state.tool.pick_camera = lent;
            },
            Box::new(call),
        )
    }

    /// What tool `tool` does about a drag of its gizmo, which has taken it
    /// where `drag` says. The end of one counts as a change, as a release
    /// does.
    pub(crate) fn ask_gizmo_moved(
        &self,
        tool: &str,
        drag: (Trs, bool),
        camera: Option<Camera>,
        dragged: bool,
    ) -> Pending<crate::tool::ToolAnswer> {
        if drag.1 {
            self.changed();
        }
        let tool = tool.to_owned();
        let id = tool.clone();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_gizmo_moved(store, &id, Resource::new_borrow(0), doc))
        };
        self.ask_tool(
            tool,
            camera,
            dragged,
            None,
            move |state| state.tool.drag = Some(drag),
            Box::new(call),
        )
    }

    /// What tool `spec` does about `command`, one it takes: a change, its
    /// edits one undo step named after the tool.
    pub(crate) fn ask_command(
        &self,
        spec: &ToolSpec,
        command: Command,
        camera: Option<Camera>,
        dragged: bool,
    ) -> Pending<crate::tool::ToolAnswer> {
        self.changed();
        let id = spec.id.clone();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_command(store, &id, command.name(), doc))
        };
        let name = Some(spec.name.clone());
        let call = Box::new(call);
        self.ask_tool(spec.id.clone(), camera, dragged, name, |_| {}, call)
    }

    /// What tool `tool` does about a change to one of its options: a
    /// change.
    pub(crate) fn ask_set_option(
        &self,
        tool: &str,
        event: Event,
        camera: Option<Camera>,
        dragged: bool,
    ) -> Pending<crate::tool::ToolAnswer> {
        self.changed();
        let tool = tool.to_owned();
        let id = tool.clone();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_set_option(store, &id, Resource::new_borrow(0), doc))
        };
        self.ask_tool(
            tool,
            camera,
            dragged,
            None,
            move |state| state.ui.lend(Some(event)),
            Box::new(call),
        )
    }

    /// Hands tool `tool` (named `name`) a stroke's hits; the frame hook
    /// makes what it asks for, as one undo step.
    pub(crate) fn ask_hits(&self, name: &str, tool: &str, hits: Vec<u32>) {
        self.changed();
        let tool = tool.to_owned();
        let call = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            let done = lending(
                store,
                |state| state.tool.hits = Some(hits),
                |store| {
                    crate::edit::allowing(store, |store| {
                        crate::app_control::allowing(store, |store| {
                            let hits = Resource::new_borrow(0);
                            crate::engine::now(tools.call_hits(store, &tool, hits, doc))
                        })
                    })
                },
            )?;
            let base = crate::host::base()?;
            Ok(done.map(|()| Reply {
                actions: crate::edit::take_actions(store),
                edits: crate::edit::take(store),
                job: None,
                requests: crate::app_control::take(store),
                asks: Vec::new(),
                base,
            }))
        };
        let deliver = self.answers.deliver(name, true);
        let deliver = move |reply: Result<Result<Reply, String>, CallError>| {
            deliver(reply.and_then(|r| r.map_err(CallError::Plugin)))
        };
        self.call(self.ticks, true, call, deliver);
    }

    /// Tells the plugin what happened in the app, if it hears events: those
    /// of the kinds the WIT file names, one call each. A change, as they
    /// may change what its panels show.
    pub(crate) fn tell_events(&self, events: &[gw_plugin_api::AppEvent]) {
        if !self.hears_events {
            return;
        }
        let events: Vec<(String, Option<String>)> = events.iter().filter_map(app_event).collect();
        if events.is_empty() {
            return;
        }
        self.changed();
        self.tell(
            move |Running {
                      store,
                      events: guest,
                      ..
                  },
                  _| {
                let guest = guest
                    .as_ref()
                    .expect("only plugins that hear events are told");
                for event in events {
                    let told = lending(
                        store,
                        |state| state.event = Some(event),
                        |store| {
                            crate::engine::now(guest.call_on_event(store, Resource::new_borrow(0)))
                        },
                    )?;
                    if let Err(e) = told {
                        log::warn!("[{}] on-event: {e}", store.data().name);
                    }
                }
                Ok(())
            },
        );
    }

    /// Tells tool `spec` it was deactivated: what it holds lands then, as
    /// one undo step named after it, made by the frame hook.
    pub(crate) fn deactivate(&self, spec: &ToolSpec) {
        let tool = spec.id.clone();
        let call = move |Running { store, tools, .. }: &mut Running, doc| {
            let tools = tools.as_ref().expect(NO_TOOLS);
            allowing(store, |store| {
                crate::engine::now(tools.call_deactivate(store, &tool, doc))
            })
        };
        self.call_editing(call, self.answers.deliver(&spec.name, true));
    }

    /// Asks for tool `tool`'s options, or why they can't be shown.
    pub(crate) fn ask_options(&self, tool: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let tool = tool.to_owned();
        self.ask_flat(
            self.view_ticks,
            true,
            move |Running { store, tools, .. }, doc| {
                let tools = tools.as_ref().expect(NO_TOOLS);
                store.data_mut().ui.begin();
                let viewed = crate::engine::now(tools.call_options(
                    &mut *store,
                    &tool,
                    Resource::new_borrow(0),
                    doc,
                ));
                let widgets = store.data_mut().ui.end();
                Ok(viewed?.and(widgets).map_err(CallError::Plugin))
            },
        )
    }

    pub(crate) fn load_settings(&self, panel: &str, saved: &str) {
        self.changed();
        let (panel, saved) = (panel.to_owned(), saved.to_owned());
        self.tell(move |Running { store, panels, .. }, _| {
            let panels = panels.as_ref().expect(NO_PANELS);
            crate::engine::now(panels.call_load_settings(store, &panel, &saved))
        });
    }

    /// Hands tool `tool` its saved settings. A change: its options are
    /// asked for again.
    pub(crate) fn load_tool_settings(&self, tool: &str, saved: &str) {
        self.changed();
        let (tool, saved) = (tool.to_owned(), saved.to_owned());
        self.tell(move |Running { store, tools, .. }, _| {
            let tools = tools.as_ref().expect(NO_TOOLS);
            crate::engine::now(tools.call_load_tool_settings(store, &tool, &saved))
        });
    }

    /// Leaves the answers still to come of tool `name`, deactivated, to
    /// the frame hook.
    pub(crate) fn leave_answers(
        &self,
        name: &str,
        answers: impl IntoIterator<Item = Pending<crate::tool::ToolAnswer>>,
    ) {
        let left = answers.into_iter().map(|a| (name.to_owned(), a));
        self.left.borrow_mut().extend(left);
    }

    /// Hands those left answers that have come to the frame hook, for their
    /// edits: the rest of what they say (marks, a stroke, picks, a gizmo)
    /// is for a tool no longer active, and dropped.
    pub(crate) fn adopt_left_answers(&self) {
        self.left.borrow_mut().retain(|(name, pending)| {
            let Some(answer) = pending.try_take() else {
                return true;
            };
            // What it asked the GPU for too: the frame hook asks for it.
            self.answers.send(Answer {
                from: name.clone(),
                reply: answer.map(|r| r.reply).map_err(CallError::Plugin),
                one_step: false,
            });
            false
        });
    }

    /// Asks for its panels' and tools' settings again if it changed since
    /// they were last asked for, and keeps those that have come.
    pub(crate) fn refresh_settings(&self) {
        let mut settings = self.settings.borrow_mut();
        settings.ask_for(self.changes.get(), || {
            let (deliver, pending) = crate::answer::pending();
            let (owners, ticks) = (self.owners.clone(), self.ticks);
            // All in one go on the plugin's thread, each a call of its own.
            self.post(move |calls, _| {
                calls.submit(move |running, shared| {
                    let save = |running: &mut Running, owner: &Owner| {
                        running.call(shared, ticks, None, |running, _| {
                            let Running {
                                store,
                                panels,
                                tools,
                                ..
                            } = running;
                            match owner {
                                Owner::Panel(id) => {
                                    let panels = panels.as_ref().expect(NO_PANELS);
                                    crate::engine::now(panels.call_save_settings(store, id))
                                }
                                Owner::Tool(id) => {
                                    let tools = tools.as_ref().expect(NO_TOOLS);
                                    crate::engine::now(tools.call_save_tool_settings(store, id))
                                }
                            }
                        })
                    };
                    let answers = owners
                        .into_iter()
                        .map(|owner| {
                            let answer = save(running, &owner);
                            (owner, answer)
                        })
                        .collect();
                    deliver(answers);
                })
            });
            pending
        });
        let Some(answers) = settings.answer() else {
            return;
        };
        let mut saved = self.saved.borrow_mut();
        for (owner, answer) in answers {
            match answer {
                Ok(Some(settings)) => {
                    saved.insert(owner, settings);
                }
                // Nothing to keep: the app keeps what it saved before.
                Ok(None) => {
                    saved.remove(&owner);
                }
                // A trap has been logged, and has switched the plugin off
                // (see `saved_settings`).
                Err(_) => {}
            }
        }
    }

    /// `owner`'s settings to save, as last answered (asked for again first
    /// if out of date: the answer is used once it has come). None once the
    /// plugin has stopped, whose state may be half updated: the app keeps
    /// what it saved before.
    pub(crate) fn saved_settings(&self, owner: &Owner) -> Option<String> {
        self.refresh_settings();
        if self.broken().is_some() {
            return None;
        }
        self.saved.borrow().get(owner).cloned()
    }
}

/// Calls `f` with what `lend` puts in the store lent to it, and takes
/// everything lent back once it returns.
fn lending<R>(
    store: &mut Store<State>,
    lend: impl FnOnce(&mut State),
    f: impl FnOnce(&mut Store<State>) -> R,
) -> R {
    lend(store.data_mut());
    let result = f(store);
    let state = store.data_mut();
    state.view.input = None;
    state.view.camera = None;
    state.tool.pick = None;
    state.tool.hits = None;
    state.tool.drag = None;
    state.view.handle_drag = None;
    state.ui.lend(None);
    state.event = None;
    result
}

/// Tool `tool`'s marks, as `camera` sees the scene (`tools.marks`):
/// none to keep those drawn. Outside [`allowing`]: nothing can be asked
/// of the app.
fn marks_of(
    store: &mut Store<State>,
    tools: &tools::Guest,
    tool: &str,
    camera: Camera,
    doc: Resource<LentDocument>,
) -> crate::engine::Result<Result<Option<Vec<crate::viewport::Mark>>, String>> {
    lending(
        store,
        |state| state.view.camera = Some(camera),
        |store| {
            painting(store, |store| {
                let (camera, painter) = (Resource::new_borrow(0), Resource::new_borrow(0));
                crate::engine::now(tools.call_marks(store, tool, camera, painter, doc))
            })
        },
    )
}

/// Calls `f` with a painter lent, and takes the marks it drew (none: keep
/// those drawn), or why they can't be drawn.
fn painting(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> crate::engine::Result<Result<(), String>>,
) -> crate::engine::Result<Result<Option<Vec<Mark>>, String>> {
    store.data_mut().view.painting.begin();
    let drawn = f(store);
    let marks = store.data_mut().view.painting.end();
    Ok(drawn?.and(marks))
}

/// Drops the edits, job, pick and preview the last call asked for,
/// unmade.
pub(crate) fn discard(store: &mut Store<State>) {
    crate::edit::take(store);
    crate::job::take(store);
    crate::tool::take(store);
    crate::app_control::take(store);
    crate::requests::take(store);
}

/// The answer of one of [`crate::WasmPlugin`]'s own calls, waited for.
pub(crate) fn wait<T>(pending: Pending<Result<T, CallError>>) -> Result<T, CallError> {
    let stopped = || Err(CallError::Trapped("the thread it runs on stopped".into()));
    pending.wait().unwrap_or_else(stopped)
}

pub(crate) const NO_PANELS: &str = "only panels' plugins have panels";
pub(crate) const NO_TOOLS: &str = "only tools' plugins have tools";

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use gw_plugin_api::AppEvent as E;

    #[test]
    fn the_app_events_kinds_are_names_txt_s() {
        let events = [
            E::Opened { name: "a".into() },
            E::Closed,
            E::Edited { name: "a".into() },
            E::Undone { name: "a".into() },
            E::Redone { name: "a".into() },
            E::Saved { path: "a".into() },
            E::ToolChanged { tool: None },
        ];
        let kinds: BTreeSet<String> = events
            .iter()
            .map(|e| super::app_event(e).expect("a kind the WIT names").0)
            .collect();
        let listed: BTreeSet<String> = crate::names::set("event")
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(kinds, listed);
    }
}
