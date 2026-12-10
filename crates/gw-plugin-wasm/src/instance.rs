//! The instance handle: a started component's store on its thread, the
//! UI's side of it that menu items, panels and tools call through, and the
//! template a fresh instance is started from for formats and jobs.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(wcmp)]
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::gw_core::{Base, Document, Named, ShaderColors, Snapshot};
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
use crate::bindings::exports::gausswerk::plugin::menus;
use crate::bindings::exports::gausswerk::plugin::panels::{Event, Shape, Widget};
use crate::bindings::exports::gausswerk::plugin::{answering, events, panels, tool_marks, tools};
use crate::bindings::gausswerk::plugin::tool_control::GizmoTransform;
use crate::bindings::gausswerk::plugin::types::Action;
use crate::calls::Calls;
#[cfg(wcmp)]
use crate::calls::Marking;
#[cfg(not(wcmp))]
use crate::deadline;
use crate::engine::{Resource, ResourceTable, Store};
use crate::host::{LentDocument, State};
#[cfg(not(wcmp))]
use crate::ticks;
use crate::tool::check_response;
use crate::{Limits, allowing, allowing_tool, apply_gpu, shader_colors};

/// `event` as the WIT file's `app-event`, if it's of a kind the file names.
pub(crate) fn app_event(event: &gw_plugin_api::AppEvent) -> Option<events::AppEvent> {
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
    Some(events::AppEvent {
        kind: kind.into(),
        name,
    })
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
    /// It exports `tool-marks`, so its active tool's marks are asked for
    /// after each change.
    pub(crate) redraws_marks: bool,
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
    pub(crate) tools: Option<tools::Guest>,
    pub(crate) events: Option<events::Guest>,
    pub(crate) answering: Option<answering::Guest>,
    pub(crate) tool_marks: Option<tool_marks::Guest>,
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
pub(crate) type Outgoing = Box<dyn FnOnce(&Calls, Option<&Snapshot>)>;

/// What a call into a tool does on the plugin's thread: `input`, `key`,
/// `picked` or `gizmo-moved`, with its arguments moved in.
pub(crate) type ToolCall = dyn FnOnce(
        &mut Store<State>,
        &tools::Guest,
        Resource<LentDocument>,
    ) -> crate::engine::Result<Result<tools::Response, String>>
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
    fn post(&self, outgoing: impl FnOnce(&Calls, Option<&Snapshot>) + 'static) {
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
        let snapshot = doc.map(Document::snapshot);
        for outgoing in outgoing {
            outgoing(&self.calls, snapshot.as_ref());
        }
    }

    /// Makes a call (`f`), on the document if `on_doc`, with `ticks` to
    /// run, once sent; `deliver` gets its answer, or an error if it needs
    /// the document and none is open by then.
    fn call<R: Send + 'static>(
        &self,
        ticks: u64,
        on_doc: bool,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> crate::engine::Result<R>
        + Send
        + 'static,
        deliver: impl FnOnce(Result<R, CallError>) + Send + 'static,
    ) {
        self.post(move |calls, doc| match (on_doc, doc) {
            (true, None) => deliver(Err(CallError::Plugin("no document is open".into()))),
            (true, Some(doc)) => calls.call(ticks, Some(doc.clone()), f, deliver),
            (false, _) => calls.call(ticks, None, f, deliver),
        });
    }

    /// Makes a call (`f`), on the document if `on_doc`, whose answer is to
    /// come.
    fn ask<R: Send + 'static>(
        &self,
        ticks: u64,
        on_doc: bool,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> crate::engine::Result<R>
        + Send
        + 'static,
    ) -> Pending<Result<R, CallError>> {
        let (deliver, pending) = crate::answer::pending();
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

    /// Makes a call that may edit (`f`, a menu item or a panel's event)
    /// on `doc`, and hands `deliver` what it returned with what it asked
    /// for.
    fn call_editing(
        &self,
        doc: &Document,
        f: impl FnOnce(
            &mut Running,
            Resource<LentDocument>,
        ) -> crate::engine::Result<Result<Vec<Action>, String>>
        + Send
        + 'static,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        self.changed();
        let base = Base::of(doc);
        let call = move |running: &mut Running, doc| {
            let returned = f(running, doc)?;
            // Taken now, with the answer they belong to: the store's next
            // call starts with none. (A failed call leaves none: see
            // `edit::allowing`.)
            let asked = Reply::take(Vec::new(), base, &mut running.store);
            // `..asked`: the rest of the fields (the edits, the job) from
            // `asked`.
            Ok(returned.map(|actions| Reply { actions, ..asked }))
        };
        let deliver = move |reply: Result<Result<Reply, String>, CallError>| {
            deliver(reply.and_then(|r| r.map_err(CallError::Plugin)))
        };
        self.call(self.ticks, true, call, deliver);
    }

    /// Runs menu item `id` on `doc`; `deliver` gets its reply.
    pub(crate) fn run_menu_item(
        &self,
        id: &str,
        doc: &Document,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let id = id.to_owned();
        let call = move |Running { store, menus, .. }: &mut Running, doc| {
            let menus = menus.as_ref().expect("only menus' plugins have menu items");
            allowing(store, |store| {
                crate::engine::now(menus.call_run_menu_item(store, &id, doc))
            })
        };
        self.call_editing(doc, call, deliver);
    }

    /// Runs menu item `id` on `doc`, and sends the answer to the frame
    /// hook; `label` tags a failure.
    pub(crate) fn ask_menu_item(&self, label: &str, id: &str, doc: &Document) {
        // What it asks the GPU for is asked by the frame hook: a menu item
        // gets no answers.
        self.run_menu_item(id, doc, self.answers.deliver(label, false));
    }

    /// Tells panel `panel` what the user did; `deliver` gets its reply.
    pub(crate) fn update(
        &self,
        panel: &str,
        event: &Event,
        doc: &Document,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let (panel, event) = (panel.to_owned(), event.clone());
        let call = move |Running { store, panels, .. }: &mut Running, doc| {
            let panels = panels.as_ref().expect(NO_PANELS);
            allowing(store, |store| {
                crate::engine::now(panels.call_update(store, &panel, &event, doc))
            })
        };
        self.call_editing(doc, call, deliver);
    }

    /// Tells panel `panel` what the user did, and sends the answer to the
    /// frame hook; `title` tags a failure.
    pub(crate) fn ask_update(&self, title: &str, panel: &str, event: &Event, doc: &Document) {
        self.update(panel, event, doc, self.answers.deliver(title, false));
    }

    /// Tells the plugin the answer to its request `id`, which `from`'s
    /// call made, and sends what it returns to the frame hook.
    pub(crate) fn ask_answered(
        &self,
        from: &str,
        id: u64,
        answer: crate::requests::Answered,
        doc: &Document,
    ) {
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
        self.call_editing(doc, call, self.answers.deliver(from, false));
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

    /// Asks for panel `panel`'s widgets.
    pub(crate) fn ask_view(&self, panel: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let panel = panel.to_owned();
        self.ask(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            crate::engine::now(panels.call_view(store, &panel, doc))
        })
    }

    /// Asks for panel `panel`'s shapes in the scene.
    pub(crate) fn ask_overlay(&self, panel: &str) -> Pending<Result<Vec<Shape>, CallError>> {
        let panel = panel.to_owned();
        self.ask(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            crate::engine::now(panels.call_overlay(store, &panel, doc))
        })
    }

    /// Does what a call asked for: its edits, each an undo step of its own,
    /// then its actions, then what it asked of the app, then the job it
    /// started, if any; and says whether it started one. Its edits are made
    /// after those asked for earlier in the frame.
    pub(crate) fn finish(&self, reply: Reply, ctx: &mut EditorContext<'_>) -> bool {
        let Reply {
            actions,
            edits,
            job,
            requests,
            base,
            ..
        } = reply;
        let len = ctx.document().splats().len() + crate::edit::added(&edits);
        let named = |crate::edit::Labeled { label, edit }| Named {
            name: label,
            edit,
            base,
        };
        for edit in edits {
            ctx.edit_named(named(edit));
        }
        for action in actions {
            match action {
                Action::Select((indices, mode, label)) => {
                    ctx.edit_named(named(crate::edit::select(indices, mode.into(), label, len)));
                }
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

    /// Makes a tool's call (`call`: `input`, `key`, `picked` or
    /// `gizmo-moved`) on `doc`, with the store told whether its gizmo is
    /// being `dragged`, and checks its answer. One that fails the checks
    /// is dropped whole, with all it asked for.
    fn ask_tool(
        &self,
        dragged: bool,
        doc: &Document,
        call: Box<ToolCall>,
    ) -> Pending<crate::tool::ToolAnswer> {
        let base = Base::of(doc);
        let f = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            store.data_mut().tool.gizmo_dragged = dragged;
            let response = allowing_tool(store, |store| call(store, tools, doc))?;
            Ok(
                match response.and_then(|r| check_response(&r).map(|()| r)) {
                    Ok(tools::Response {
                        actions,
                        stroke,
                        marks,
                    }) => {
                        let asked = crate::tool::take(store);
                        let reply = Reply::take(actions, base, store);
                        Ok(crate::tool::ToolReply {
                            marks: Some(marks),
                            stroke,
                            asked,
                            reply,
                        })
                    }
                    Err(e) => {
                        discard(store);
                        Err(e)
                    }
                },
            )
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

    /// Tool `tool`'s marks (`tool-marks`), as `camera` sees the scene:
    /// an answer with nothing else in it, or none in place of the marks to
    /// keep those drawn. Nothing can be asked of the app: it runs outside
    /// [`allowing`]. Short, as a view is: it's asked as the tool is drawn.
    pub(crate) fn ask_marks(
        &self,
        tool: &str,
        camera: tools::Camera,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        let base = Base::of(doc);
        let tool = tool.to_owned();
        let f = move |running: &mut Running, doc| {
            let Running {
                store, tool_marks, ..
            } = running;
            let guest = tool_marks
                .as_ref()
                .expect("asked only of plugins that export it");
            // Reborrowed (`&mut *`): the call takes its store by value, a
            // generic `impl AsContextMut`, which would move the reference.
            let marks = crate::engine::now(guest.call_marks(&mut *store, &tool, &camera, doc))?;
            let checked = marks.and_then(|marks| {
                marks.as_deref().map_or(Ok(()), crate::tool::check_marks)?;
                Ok(marks)
            });
            Ok(checked.map(|marks| crate::tool::ToolReply {
                marks,
                stroke: None,
                asked: crate::tool::Asked::default(),
                reply: Reply::take(Vec::new(), base, store),
            }))
        };
        self.ask_tool_call(self.view_ticks, f)
    }

    /// What tool `tool` does about `pointer`. A press or release counts as
    /// a change (for panels' views); moves don't.
    pub(crate) fn ask_input(
        &self,
        tool: &str,
        pointer: tools::Pointer,
        dragged: bool,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        if matches!(
            pointer.kind,
            tools::PointerKind::Press | tools::PointerKind::Release
        ) {
            self.changed();
        }
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_input(store, &tool, &pointer, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about one of its keys. A change, as a key
    /// may change its options (a brush's size).
    pub(crate) fn ask_key(
        &self,
        tool: &str,
        event: tools::KeyEvent,
        dragged: bool,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        self.changed();
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_key(store, &tool, &event, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about a surface point it asked for. Not a
    /// change, as moves aren't: a tool following the pointer asks at every
    /// move.
    pub(crate) fn ask_picked(
        &self,
        tool: &str,
        pick: tools::SurfacePick,
        dragged: bool,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_picked(store, &tool, pick, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about a drag of its gizmo, which has taken it
    /// to `transform`. The end of one (`done`) counts as a change, as a
    /// release does.
    pub(crate) fn ask_gizmo_moved(
        &self,
        tool: &str,
        transform: GizmoTransform,
        done: bool,
        dragged: bool,
        doc: &Document,
    ) -> Pending<crate::tool::ToolAnswer> {
        if done {
            self.changed();
        }
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            crate::engine::now(tools.call_gizmo_moved(store, &tool, transform, done, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// Hands tool `tool` (named `name`) a stroke's hits; the frame hook
    /// makes what it asks for, as one undo step.
    pub(crate) fn ask_hits(&self, name: &str, tool: &str, hits: Vec<u32>, doc: &Document) {
        self.changed();
        let (tool, base) = (tool.to_owned(), Base::of(doc));
        let call = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            let actions = crate::edit::allowing(store, |store| {
                crate::app_control::allowing(store, |store| {
                    crate::engine::now(tools.call_hits(store, &tool, &hits, doc))
                })
            })?;
            Ok(actions.map(|actions| Reply {
                actions,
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
    /// of the kinds the WIT file names. A change, as they may change what
    /// its panels show.
    pub(crate) fn tell_events(&self, events: &[gw_plugin_api::AppEvent]) {
        if !self.hears_events {
            return;
        }
        let events: Vec<events::AppEvent> = events.iter().filter_map(app_event).collect();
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
                crate::engine::now(guest.call_on_events(store, &events))
            },
        );
    }

    pub(crate) fn deactivate(&self, tool: &str) {
        self.changed();
        let tool = tool.to_owned();
        self.tell(move |Running { store, tools, .. }, _| {
            crate::engine::now(
                tools
                    .as_ref()
                    .expect(NO_TOOLS)
                    .call_deactivate(store, &tool),
            )
        });
    }

    /// Asks for tool `tool`'s options.
    pub(crate) fn ask_options(&self, tool: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let tool = tool.to_owned();
        self.ask(
            self.view_ticks,
            false,
            move |Running { store, tools, .. }, _| {
                crate::engine::now(tools.as_ref().expect(NO_TOOLS).call_options(store, &tool))
            },
        )
    }

    pub(crate) fn set_option(&self, tool: &str, event: &Event) {
        self.changed();
        let (tool, event) = (tool.to_owned(), event.clone());
        self.tell(move |Running { store, tools, .. }, _| {
            let tools = tools.as_ref().expect(NO_TOOLS);
            crate::engine::now(tools.call_set_option(store, &tool, &event))
        });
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
