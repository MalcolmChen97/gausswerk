//! Sandboxed plugins: WebAssembly components that export the `plugin` world
//! of `wit/gausswerk.wit` (or more of `full-plugin`), run with wasmtime
//! (desktop only).
//!
//! A component can only call the functions the host links in: the `host`
//! interface (reading the document it's lent, logging) and the parts of WASI
//! that Rust's std needs (clocks, random numbers, stderr), with no files,
//! network or environment variables granted. It asks for edits by returning
//! [`Action`]s and calling the `editing` interface, which the host turns into
//! the same kind of commands a compiled-in plugin would make (see `edit.rs`). Each call has a time limit and each plugin a memory
//! limit; a plugin that traps (crashes, overruns either) is switched off,
//! and the app carries on.
//!
//! Each loaded component becomes an ordinary [`gw_plugin_api::Plugin`]
//! ([`WasmPlugin`]) whose menu items and panels forward to it, so the rest
//! of the app doesn't know it's sandboxed. A panel's UI is data: the plugin
//! lists its widgets, the host draws them (see `panel.rs` and `widget.rs`).
//! So is a tool's: the host sends it what the pointer does (and the keys
//! and surface points it asked for, and the drags of a gizmo it shows), and
//! it answers with selection strokes and marks to draw (see `tool.rs` and
//! `gizmo.rs`). Its file formats and background jobs run on worker
//! threads, each call in a fresh instance (see `format.rs`,
//! `mesh.rs` and `job.rs`); a mesh format may fetch the files a file refers
//! to, from its folder only (see `files.rs`). Compiled code can be kept
//! between runs (see `cache.rs`).
//!
//! What a plugin can do (its [`Right`]s) is read from what it imports,
//! before it starts ([`PluginHost::prepare`]), so the app can ask the user
//! first (see `rights.rs`).

mod answer;
mod cache;
mod edit;
mod files;
mod format;
mod gizmo;
mod host;
mod job;
mod mesh;
mod panel;
mod rights;
mod tool;
mod widget;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::gw_core::selection::SelectionChange;
use gw_plugin_api::gw_core::{Document, SelectionMode, ShaderColors, ShaderFilter, Snapshot};
use gw_plugin_api::{EditorContext, Menu, MenuItem, Plugin, Registry, egui};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{HasSelf, InstancePre, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimitsBuilder};
use wasmtime_wasi::WasiCtxBuilder;

use answer::{Answer, Asking, Pending, Reply, WasmFrameHook};
use bindings::exports::gausswerk::plugin::menus::{self, MenuItem as PluginMenuItem};
pub use bindings::exports::gausswerk::plugin::panels::{
    Choice, Event, Image, Number, Plot, Series, Shape, Slider, TextArea, Value, Widget, WidgetKind,
};
use bindings::exports::gausswerk::plugin::{about, formats, jobs, panels, tools};
use bindings::gausswerk::plugin::tool_control::GizmoTransform;
use bindings::gausswerk::plugin::types;
pub use bindings::gausswerk::plugin::types::{Action, Line, Marker, Shader};
pub use files::MAX_FILES;
use host::{LentDocument, State};
pub use mesh::MAX_TEXTURE_SIDE;
pub use panel::{MAX_SHAPES, check_shapes};
pub use rights::{Right, rights_of};
pub use tool::{MAX_POINTS, check_response};
pub use widget::{MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_PLOT_POINTS, MAX_WIDGETS, check};

/// The version of `wit/gausswerk.wit` this host implements. Guests built
/// for it or an earlier 0.2 version load; others (0.1, a later 0.2, 0.3)
/// are refused with a message saying so.
pub const WIT_VERSION: &str = "0.2.0";

mod bindings {
    // Generates Rust types for the WIT records and variants, a `Host` trait
    // per imported interface (implemented in `host.rs`, `edit.rs`, ...), and
    // for each exported interface a `GuestIndices` that finds it in a
    // component and a `Guest` whose methods call it. The world's own struct
    // (`FullPlugin`) is only used to link the imports: it would refuse a
    // component without every export, and the host looks for each export
    // on its own instead.
    wasmtime::component::bindgen!({
        path: "wit",
        world: "full-plugin",
        // Every host function may trap (fail the call), e.g. when a
        // document handle is used outside its call.
        imports: { default: trappable },
        // The host's types behind the resources it lends.
        with: {
            "gausswerk:plugin/host.document": crate::host::LentDocument,
            "gausswerk:plugin/splat-io.cloud-builder": crate::format::Building,
            "gausswerk:plugin/splat-io.cloud": crate::format::Writing,
            "gausswerk:plugin/splat-io.output": crate::format::Output,
            "gausswerk:plugin/job-control.progress": crate::job::LentProgress,
            "gausswerk:plugin/mesh-io.mesh-builder": crate::mesh::Building,
            "gausswerk:plugin/mesh-io.mesh-scene": crate::mesh::Writing,
            "gausswerk:plugin/files.resolver": crate::files::Lent,
        },
    });
}

/// How often the engine's clock ticks: the time limits' granularity.
const TICK: Duration = Duration::from_millis(10);

/// What each plugin gets.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long one call may run before it's stopped.
    pub time: Duration,
    /// How long a panel's `view` may run: it runs while a frame is drawn.
    pub view_time: Duration,
    /// How long reading or writing a file may take.
    pub file_time: Duration,
    /// How much memory the plugin may grow to, in bytes.
    pub memory: usize,
    /// How much the host holds for the plugin, in bytes: a cloud its format
    /// reads, a file it writes.
    pub host_memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(5),
            view_time: Duration::from_millis(50),
            file_time: Duration::from_secs(60),
            memory: 1 << 30,
            host_memory: 4 << 30,
        }
    }
}

/// Compiles and runs plugins. One per app: plugins loaded with it share its
/// compiler and clock.
pub struct PluginHost {
    engine: Engine,
    linker: Linker<State>,
    limits: Limits,
    /// Where compiled plugins are kept between runs, if anywhere.
    cache: Option<PathBuf>,
}

impl PluginHost {
    pub fn new(limits: Limits) -> wasmtime::Result<Self> {
        let mut config = Config::new();
        // Calls check the engine's epoch (a counter) at loop heads and
        // function entries, and trap once it passes the store's deadline.
        // This is cheaper than counting instructions ("fuel").
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;
        // The clock: ticks until the engine (shared by every store) is gone.
        let weak = engine.weak();
        std::thread::Builder::new()
            .name("plugin clock".into())
            .spawn(move || {
                while let Some(engine) = weak.upgrade() {
                    engine.increment_epoch();
                    drop(engine);
                    std::thread::sleep(TICK);
                }
            })?;
        let mut linker = Linker::new(&engine);
        // Every interface the world imports, linked for every plugin: one
        // that doesn't call them just doesn't import them. `HasSelf<State>`:
        // the host functions are implemented on the store data itself
        // (`|state| state`), rather than on part of it.
        bindings::FullPlugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| state)?;
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        Ok(Self {
            engine,
            linker,
            limits,
            cache: None,
        })
    }

    /// Keeps compiled plugins in `dir` (made when first needed), so a plugin
    /// is compiled only once, not at every start. See `cache.rs`.
    pub fn with_cache(self, dir: impl Into<PathBuf>) -> Self {
        Self {
            cache: Some(dir.into()),
            ..self
        }
    }

    /// Compiles (or takes from the cache) and starts the component at
    /// `path`, and asks it what it adds: [`Self::prepare`], then
    /// [`Prepared::start`], whatever its rights.
    pub fn load(&self, path: &Path) -> wasmtime::Result<WasmPlugin> {
        self.prepare(path)?.start()
    }

    /// Compiles (or takes from the cache) and links the component at `path`,
    /// and reads its rights from its imports, without starting it: none of
    /// its code has run yet.
    pub fn prepare(&self, path: &Path) -> wasmtime::Result<Prepared> {
        let (component, cached) = cache::compile(&self.engine, self.cache.as_deref(), path)?;
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        // The names of what it imports, which a compiled component from the
        // cache has as well as one compiled now.
        let ty = component.component_type();
        // Said before linking, which would fail with the first import it
        // can't find.
        let imports = ty.imports(&self.engine).map(|(name, _)| name);
        let exports = ty.exports(&self.engine).map(|(name, _)| name);
        let mut versions = imports.chain(exports).filter_map(contract_version);
        if let Some(version) = versions.find(|v| !compatible(v)) {
            wasmtime::bail!(
                "built for version {version} of the plugin contract, but this app runs \
                 plugins built for 0.2 (up to {WIT_VERSION})"
            );
        }
        let rights = rights::rights_of(ty.imports(&self.engine).map(|(name, import)| {
            // An interface is imported as an instance; its functions are
            // the ones the plugin calls (its types are listed too).
            let functions = match import.ty {
                ComponentItem::ComponentInstance(instance) => instance
                    .exports(&self.engine)
                    .filter(|(_, e)| matches!(e.ty, ComponentItem::ComponentFunc(_)))
                    .map(|(function, _)| function.to_owned())
                    .collect(),
                _ => Vec::new(),
            };
            (name, functions)
        }));
        // Linked first, then started: the linked component also says which
        // exports it has, so the optional ones can be looked for.
        let pre = self.linker.instantiate_pre(&component)?;
        let template = Template {
            name: file_name.into_owned(),
            formats: formats::GuestIndices::new(&pre).ok(),
            jobs: jobs::GuestIndices::new(&pre).ok(),
            pre,
            limits: self.limits,
        };
        Ok(Prepared {
            template,
            path: path.to_owned(),
            cached,
            rights,
        })
    }

    /// Every `.wasm` file in `dir`, prepared ([`Self::prepare`]), in file
    /// name order (a missing folder has none).
    pub fn prepare_dir(&self, dir: &Path) -> Vec<(PathBuf, wasmtime::Result<Prepared>)> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "wasm"))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .map(|path| {
                let plugin = self.prepare(&path);
                (path, plugin)
            })
            .collect()
    }
}

/// A plugin compiled and linked but not started ([`PluginHost::prepare`]):
/// its rights can be shown to the user before any of its code runs.
pub struct Prepared {
    template: Template,
    path: PathBuf,
    cached: bool,
    rights: BTreeSet<Right>,
}

impl Prepared {
    /// What the plugin can do, from what it imports.
    pub fn rights(&self) -> &BTreeSet<Right> {
        &self.rights
    }

    /// The file it was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's name, without its folder.
    pub fn file_name(&self) -> &str {
        &self.template.name
    }

    /// Starts the plugin and asks it what it adds, for registering.
    pub fn start(self) -> wasmtime::Result<WasmPlugin> {
        let Self {
            template,
            path,
            cached,
            rights,
        } = self;
        let limits = template.limits;
        let template = Arc::new(template);
        let pre = &template.pre;
        let mut store = template.store();
        let ticks = (ticks(limits.time), ticks(limits.view_time));
        store.set_epoch_deadline(ticks.0);
        let instance = pre.instantiate(&mut store)?;
        let about = about::GuestIndices::new(pre)
            .map_err(|_| wasmtime::format_err!("the plugin doesn't export `about`"))?
            .load(&mut store, &instance)?;
        // Each other export is looked up on its own: a component built for
        // the `plugin` world has only menus. (A macro, since each
        // interface's `GuestIndices` is a different type.)
        macro_rules! optional {
            ($interface:ident) => {
                match $interface::GuestIndices::new(pre) {
                    Ok(indices) => Some(indices.load(&mut store, &instance)?),
                    Err(_) => None,
                }
            };
        }
        let menus = optional!(menus);
        let panels = optional!(panels);
        let tools = optional!(tools);
        let formats = optional!(formats);
        // What the plugin adds, through one of its exports; nothing
        // without it.
        macro_rules! ask {
            ($guest:expr, $call:ident) => {
                match &$guest {
                    Some(guest) => {
                        store.set_epoch_deadline(ticks.0);
                        guest.$call(&mut store)?
                    }
                    None => Vec::new(),
                }
            };
        }
        store.set_epoch_deadline(ticks.0);
        let name = about.call_name(&mut store)?;
        let menu_items = ask!(menus, call_menu_items);
        let panel_infos = ask!(panels, call_panels);
        let tool_infos = ask!(tools, call_tools);
        let format_infos = ask!(formats, call_formats);
        let mesh_format_infos = ask!(formats, call_mesh_formats);
        let owners = panel_infos
            .iter()
            .map(|p| Owner::Panel(p.id.clone()))
            .chain(tool_infos.iter().map(|t| Owner::Tool(t.id.clone())))
            .collect();
        Ok(WasmPlugin {
            name,
            path,
            cached,
            rights,
            menu_items,
            panels: panel_infos,
            formats: format_infos,
            mesh_formats: mesh_format_infos,
            tools: tool_infos,
            instance: Rc::new(Instance {
                template: Arc::clone(&template),
                running: RefCell::new(Running {
                    store,
                    menus,
                    panels,
                    tools,
                }),
                ticks: ticks.0,
                view_ticks: ticks.1,
                changes: Cell::new(0),
                answers: answer::Answers::new(),
                left: RefCell::new(Vec::new()),
                owners,
                settings: RefCell::default(),
                saved: RefCell::default(),
                broken: OnceCell::new(),
            }),
        })
    }
}

/// Clock ticks in `time`.
fn ticks(time: Duration) -> u64 {
    time.as_millis().div_ceil(TICK.as_millis()) as u64
}

/// The contract version in an import's or export's name, as
/// `gausswerk:plugin/host@0.2.0` has it; `None` for other packages' (WASI).
fn contract_version(name: &str) -> Option<&str> {
    let (_, version) = name.strip_prefix(rights::PACKAGE)?.split_once('@')?;
    Some(version)
}

/// Whether a guest built for contract `version` can run in this host: the
/// same minor version (0.2), and a patch version no later than the host's.
/// (A later 0.2 guest may use what this host doesn't have yet, which
/// linking would refuse, with a less clear message.)
fn compatible(version: &str) -> bool {
    let parts = |v: &str| -> Option<(u32, u32, u32)> {
        let mut numbers = v.split('.').map(|n| n.parse().ok());
        Some((numbers.next()??, numbers.next()??, numbers.next()??))
    };
    match (parts(version), parts(WIT_VERSION)) {
        (Some((a, b, c)), Some((x, y, z))) => (a, b) == (x, y) && c <= z,
        _ => false,
    }
}

/// What starting an instance of a plugin takes. Unlike an [`Instance`], it
/// can be shared with worker threads (`Send + Sync`, in an `Arc`), so
/// formats and jobs keep one and start a fresh instance from it for each
/// file or job.
pub(crate) struct Template {
    /// The plugin's file name, to tag its log lines.
    name: String,
    /// The component, compiled and linked.
    pre: InstancePre<State>,
    limits: Limits,
    /// Where its `formats` exports are, if it has them.
    formats: Option<formats::GuestIndices>,
    jobs: Option<jobs::GuestIndices>,
}

impl Template {
    /// A store for one instance, with the plugin's limits.
    fn store(&self) -> Store<State> {
        let state = State {
            name: self.name.clone(),
            // Nothing granted but stderr, so a guest's panic message shows.
            wasi: WasiCtxBuilder::new().inherit_stderr().build(),
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(self.limits.memory)
                .build(),
            file: Default::default(),
            mesh: Default::default(),
            files: Default::default(),
            job: job::JobState::new(self.jobs.is_some()),
            edit: edit::EditState::new(self.limits.host_memory),
            tool: Default::default(),
        };
        let mut store = Store::new(self.pre.engine(), state);
        store.limiter(|state| &mut state.limits);
        store
    }

    /// Calls `f` with a fresh instance's `formats` exports, with `file` in
    /// its store and the time limit for files, and returns what `file`
    /// holds then. A trap ends only this instance: the plugin's others
    /// carry on.
    fn file_call(
        &self,
        file: format::FileState,
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> wasmtime::Result<Result<(), String>>,
    ) -> Result<format::FileState, String> {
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
    fn mesh_call<R>(
        &self,
        setup: impl FnOnce(&mut State),
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> wasmtime::Result<Result<(), String>>,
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
    fn fresh_call<R>(
        &self,
        f: impl FnOnce(
            &mut Store<State>,
            &wasmtime::component::Instance,
        ) -> wasmtime::Result<Result<R, String>>,
    ) -> Result<R, String> {
        // A closure, so `?` can be used on wasmtime's errors inside it, and
        // they be turned into messages in one place below.
        let run = || -> wasmtime::Result<Result<R, String>> {
            let mut store = self.store();
            store.set_epoch_deadline(ticks(self.limits.file_time));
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

/// A loaded component, shared by its menu items and panels.
struct Instance {
    running: RefCell<Running>,
    /// For the formats and jobs, which run in instances of their own.
    template: Arc<Template>,
    /// Each call's time limit, in clock ticks.
    ticks: u64,
    /// A panel's `view`'s and `overlay`'s.
    view_ticks: u64,
    /// Counts the calls that may change what the plugin shows (menu
    /// items, events, loaded settings), so views, overlays and tool
    /// options kept from before can tell they're out of date.
    changes: Cell<u64>,
    /// The answers to its menu items, panels' events and tools' hits, for
    /// its frame hook to do.
    answers: answer::Answers,
    /// The answers still to come to a tool's calls when it was
    /// deactivated, and its name: the frame hook makes their edits.
    left: RefCell<Vec<(String, Pending<tool::ToolAnswer>)>>,
    /// Its panels and tools, whose settings are kept.
    owners: Vec<Owner>,
    /// Their settings, asked for again after each change.
    settings: RefCell<Asking<u64, SettingsAnswer>>,
    /// Their settings as last answered, for the app to save.
    saved: RefCell<BTreeMap<Owner, String>>,
    /// Why the plugin was switched off, once it trapped. Never cleared, so
    /// a [`OnceCell`], which can lend out its contents for as long as it
    /// lives (unlike a `RefCell`): `disabled_hint` returns a `&str` of it.
    broken: OnceCell<String>,
}

struct Running {
    store: Store<State>,
    /// The exports the component has, of those called on the UI thread.
    menus: Option<menus::Guest>,
    panels: Option<panels::Guest>,
    tools: Option<tools::Guest>,
}

/// A panel or tool, by id, whose settings are kept.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Owner {
    Panel(String),
    Tool(String),
}

/// Each panel's and tool's answer to `save-settings`.
type SettingsAnswer = Vec<(Owner, Result<Option<String>, CallError>)>;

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

impl Instance {
    /// Makes a call into the plugin (`f`) with `doc` lent to it, if any,
    /// stopping it after `ticks`. A trap switches the plugin off.
    fn call<R>(
        &self,
        ticks: u64,
        doc: Option<&Document>,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        if let Some(why) = self.broken.get() {
            return Err(CallError::Trapped(why.clone()));
        }
        // `&mut *`: a plain mutable reference to the `RefCell`'s contents,
        // borrowed until the end of this function.
        let running = &mut *self.running.borrow_mut();
        running.store.set_epoch_deadline(ticks);
        // A borrowed handle: the component model drops it when the call
        // returns, so the plugin can't keep the document.
        let handle = Resource::<LentDocument>::new_borrow(0);
        let result = match doc {
            Some(doc) => host::DOCUMENT.set(doc, || f(running, handle)),
            None => f(running, handle),
        };
        result.map_err(|trap| {
            // `{:#}` includes the cause, e.g. "wasm trap: interrupt".
            let why = format!("{trap:#}");
            log::error!("{}: {why}", running.store.data().name);
            CallError::Trapped(self.broken.get_or_init(|| why).clone())
        })
    }

    fn changed(&self) {
        self.changes.set(self.changes.get() + 1);
    }

    /// Makes a call that may edit (`f`, a menu item or a panel's event)
    /// on `doc`, and takes what it asked for with what it returned.
    fn call_editing(
        &self,
        doc: &Document,
        f: impl FnOnce(
            &mut Running,
            Resource<LentDocument>,
        ) -> wasmtime::Result<Result<Vec<Action>, String>>,
    ) -> Result<Reply, CallError> {
        self.changed();
        self.call(self.ticks, Some(doc), |running, doc| {
            let returned = f(running, doc)?;
            // Taken now, with the answer they belong to, rather than when
            // the answer is done: by then other calls may have been made.
            // (A failed call leaves none: see `edit::allowing`.)
            let asked = Reply::take(Vec::new(), &mut running.store);
            // `..asked`: the rest of the fields (the edits, the job) from
            // `asked`.
            Ok(returned.map(|actions| Reply { actions, ..asked }))
        })?
        .map_err(CallError::Plugin)
    }

    fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Reply, CallError> {
        self.call_editing(doc, |Running { store, menus, .. }, doc| {
            let menus = menus.as_ref().expect("only menus' plugins have menu items");
            allowing(store, |store| menus.call_run_menu_item(store, id, doc))
        })
    }

    /// Runs menu item `id` on `doc`, and sends the answer to the frame
    /// hook; `label` tags a failure.
    fn ask_menu_item(&self, label: &str, id: &str, doc: &Document) {
        let reply = self.run_menu_item(id, doc);
        self.answers.send(Answer {
            from: label.to_owned(),
            reply,
            one_step: false,
        });
    }

    /// Panel `panel`'s widgets.
    fn view(&self, panel: &str, doc: &Document) -> Result<Vec<Widget>, CallError> {
        self.call(self.view_ticks, Some(doc), |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            panels.call_view(store, panel, doc)
        })
    }

    fn update(&self, panel: &str, event: &Event, doc: &Document) -> Result<Reply, CallError> {
        self.call_editing(doc, |Running { store, panels, .. }, doc| {
            let panels = panels.as_ref().expect(NO_PANELS);
            allowing(store, |store| panels.call_update(store, panel, event, doc))
        })
    }

    /// Tells panel `panel` what the user did, and sends the answer to the
    /// frame hook; `title` tags a failure.
    pub(crate) fn ask_update(&self, title: &str, panel: &str, event: &Event, doc: &Document) {
        let reply = self.update(panel, event, doc);
        self.answers.send(Answer {
            from: title.to_owned(),
            reply,
            one_step: false,
        });
    }

    /// Panel `panel`'s shapes in the scene.
    fn overlay(&self, panel: &str, doc: &Document) -> Result<Vec<Shape>, CallError> {
        self.call(self.view_ticks, Some(doc), |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            panels.call_overlay(store, panel, doc)
        })
    }

    /// Does what a call asked for: its edits, then its actions, then the
    /// job it started, if any; and says whether it started one. Its
    /// commands go after `commands`, those made earlier in the frame.
    fn finish(
        &self,
        reply: Reply,
        ctx: &mut EditorContext<'_>,
        commands: &mut edit::Commands<'_>,
    ) -> bool {
        let Reply {
            actions,
            edits,
            job,
        } = reply;
        for edit in edits {
            ctx.execute(commands.edit(edit));
        }
        for action in actions {
            apply(action, ctx, commands);
        }
        let started = job.is_some();
        if let Some(request) = job {
            job::start(ctx, &self.template, request);
        }
        started
    }

    /// What tool `tool` does about `pointer`. A press or release counts as
    /// a change (for panels' views); moves don't.
    fn input(
        &self,
        tool: &str,
        pointer: &tools::Pointer,
        doc: &Document,
    ) -> Result<tools::Response, CallError> {
        if matches!(
            pointer.kind,
            tools::PointerKind::Press | tools::PointerKind::Release
        ) {
            self.changed();
        }
        self.call(self.ticks, Some(doc), |running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            allowing_tool(store, |store| tools.call_input(store, tool, pointer, doc))
        })?
        .map_err(CallError::Plugin)
    }

    /// What tool `tool` does about one of its keys. A change, as a key
    /// may change its options (a brush's size).
    fn key(
        &self,
        tool: &str,
        event: &tools::KeyEvent,
        doc: &Document,
    ) -> Result<tools::Response, CallError> {
        self.changed();
        self.call(self.ticks, Some(doc), |running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            allowing_tool(store, |store| tools.call_key(store, tool, event, doc))
        })?
        .map_err(CallError::Plugin)
    }

    /// What tool `tool` does about a surface point it asked for. Not a
    /// change, as moves aren't: a tool following the pointer asks at every
    /// move.
    fn picked(
        &self,
        tool: &str,
        pick: tools::SurfacePick,
        doc: &Document,
    ) -> Result<tools::Response, CallError> {
        self.call(self.ticks, Some(doc), |running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            allowing_tool(store, |store| tools.call_picked(store, tool, pick, doc))
        })?
        .map_err(CallError::Plugin)
    }

    /// What tool `tool` does about a drag of its gizmo, which has taken it
    /// to `transform`. The end of one (`done`) counts as a change, as a
    /// release does.
    fn gizmo_moved(
        &self,
        tool: &str,
        transform: GizmoTransform,
        done: bool,
        doc: &Document,
    ) -> Result<tools::Response, CallError> {
        if done {
            self.changed();
        }
        self.call(self.ticks, Some(doc), |running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            allowing_tool(store, |store| {
                tools.call_gizmo_moved(store, tool, transform, done, doc)
            })
        })?
        .map_err(CallError::Plugin)
    }

    /// Tells the store whether the active tool's gizmo is being dragged,
    /// before one of the tool's calls.
    fn set_gizmo_dragged(&self, dragged: bool) {
        self.running
            .borrow_mut()
            .store
            .data_mut()
            .tool
            .gizmo_dragged = dragged;
    }

    /// What tool `tool` does with a stroke's hits: the actions it returns
    /// and the edits it asked for.
    fn hits(
        &self,
        tool: &str,
        hits: &[u32],
        doc: &Document,
    ) -> Result<(Vec<Action>, Vec<edit::Edit>), CallError> {
        self.changed();
        self.call(self.ticks, Some(doc), |running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            let actions = edit::allowing(store, |store| tools.call_hits(store, tool, hits, doc))?;
            Ok(actions.map(|actions| (actions, edit::take(store))))
        })?
        .map_err(CallError::Plugin)
    }

    fn deactivate(&self, tool: &str) -> Result<(), CallError> {
        self.changed();
        self.call(self.ticks, None, |running, _| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            tools.call_deactivate(store, tool)
        })
    }

    /// Tool `tool`'s options.
    fn options(&self, tool: &str) -> Result<Vec<Widget>, CallError> {
        self.call(self.view_ticks, None, |running, _| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            tools.call_options(store, tool)
        })
    }

    fn set_option(&self, tool: &str, event: &Event) -> Result<(), CallError> {
        self.changed();
        self.call(self.ticks, None, |running, _| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            tools.call_set_option(store, tool, event)
        })
    }

    /// Drops the edits, job, pick and preview the last call asked for,
    /// unmade.
    fn discard(&self) {
        let store = &mut self.running.borrow_mut().store;
        edit::take(store);
        job::take(store);
        tool::take(store);
    }

    fn save_settings(&self, panel: &str) -> Result<Option<String>, CallError> {
        self.call(self.ticks, None, |running, _| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            panels.call_save_settings(store, panel)
        })
    }

    fn load_settings(&self, panel: &str, saved: &str) -> Result<(), CallError> {
        self.changed();
        self.call(self.ticks, None, |running, _| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            panels.call_load_settings(store, panel, saved)
        })
    }

    fn save_tool_settings(&self, tool: &str) -> Result<Option<String>, CallError> {
        self.call(self.ticks, None, |running, _| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            tools.call_save_tool_settings(store, tool)
        })
    }

    /// Asks for panel `panel`'s widgets.
    fn ask_view(&self, panel: &str, doc: &Document) -> Pending<Result<Vec<Widget>, CallError>> {
        Pending::now(|| self.view(panel, doc))
    }

    /// Asks for panel `panel`'s shapes in the scene.
    fn ask_overlay(&self, panel: &str, doc: &Document) -> Pending<Result<Vec<Shape>, CallError>> {
        Pending::now(|| self.overlay(panel, doc))
    }

    /// Asks for tool `tool`'s options.
    fn ask_options(&self, tool: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        Pending::now(|| self.options(tool))
    }

    /// Makes a tool's call (`call`: `input`, `key`, `picked` or
    /// `gizmo-moved`), and checks its answer. One that fails the checks is
    /// dropped whole, with all it asked for.
    fn ask_tool(
        &self,
        call: impl FnOnce(&Self) -> Result<tools::Response, CallError>,
    ) -> Pending<tool::ToolAnswer> {
        Pending::now(|| {
            let response = call(self)
                .map_err(|e| e.to_string())
                .and_then(|r| check_response(&r).map(|()| r));
            match response {
                Ok(tools::Response {
                    actions,
                    stroke,
                    marks,
                }) => {
                    let store = &mut self.running.borrow_mut().store;
                    let asked = tool::take(store);
                    let reply = Reply::take(actions, store);
                    Ok(tool::ToolReply {
                        marks,
                        stroke,
                        asked,
                        reply,
                    })
                }
                Err(e) => {
                    self.discard();
                    Err(e)
                }
            }
        })
    }

    /// Hands tool `tool` (named `name`) a stroke's hits; the frame hook
    /// makes what it asks for, as one undo step.
    fn ask_hits(&self, name: &str, tool: &str, hits: &[u32], doc: &Document) {
        let reply = self.hits(tool, hits, doc).map(|(actions, edits)| Reply {
            actions,
            edits,
            job: None,
        });
        self.answers.send(Answer {
            from: name.to_owned(),
            reply,
            one_step: true,
        });
    }

    /// Leaves the answers still to come of tool `name`, deactivated, to
    /// the frame hook.
    fn leave_answers(
        &self,
        name: &str,
        answers: impl IntoIterator<Item = Pending<tool::ToolAnswer>>,
    ) {
        let left = answers.into_iter().map(|a| (name.to_owned(), a));
        self.left.borrow_mut().extend(left);
    }

    /// Hands those left answers that have come to the frame hook, for their
    /// edits: the rest of what they say (marks, a stroke, picks, a gizmo)
    /// is for a tool no longer active, and dropped.
    fn adopt_left_answers(&self) {
        self.left.borrow_mut().retain(|(name, pending)| {
            let Some(answer) = pending.try_take() else {
                return true;
            };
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
    fn refresh_settings(&self) {
        let mut settings = self.settings.borrow_mut();
        settings.ask_for(self.changes.get(), || {
            Pending::now(|| {
                let save = |owner: &Owner| match owner {
                    Owner::Panel(id) => self.save_settings(id),
                    Owner::Tool(id) => self.save_tool_settings(id),
                };
                self.owners.iter().map(|o| (o.clone(), save(o))).collect()
            })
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
    /// if out of date). None once the plugin has stopped, whose state may
    /// be half updated: the app keeps what it saved before.
    fn saved_settings(&self, owner: &Owner) -> Option<String> {
        self.refresh_settings();
        if self.broken.get().is_some() {
            return None;
        }
        self.saved.borrow().get(owner).cloned()
    }

    /// Hands tool `tool` its saved settings. A change: its options are
    /// asked for again.
    fn load_tool_settings(&self, tool: &str, saved: &str) -> Result<(), CallError> {
        self.changed();
        self.call(self.ticks, None, |running, _| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            tools.call_load_tool_settings(store, tool, saved)
        })
    }
}

const NO_PANELS: &str = "only panels' plugins have panels";
const NO_TOOLS: &str = "only tools' plugins have tools";

/// A component loaded by [`PluginHost::load`] or [`Prepared::start`].
pub struct WasmPlugin {
    name: String,
    path: PathBuf,
    /// Its compiled code came from the cache.
    cached: bool,
    rights: BTreeSet<Right>,
    menu_items: Vec<PluginMenuItem>,
    panels: Vec<panels::PanelInfo>,
    formats: Vec<formats::FormatInfo>,
    mesh_formats: Vec<formats::MeshFormatInfo>,
    tools: Vec<tools::ToolInfo>,
    instance: Rc<Instance>,
}

impl WasmPlugin {
    /// The file it was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether its compiled code came from the cache rather than being
    /// compiled now.
    pub fn cached(&self) -> bool {
        self.cached
    }

    /// What it can do, from what it imports.
    pub fn rights(&self) -> &BTreeSet<Right> {
        &self.rights
    }

    /// Runs menu item `id` on `doc`, for the actions it returns (the
    /// edits and job it asks for are dropped: its menu items make them).
    pub fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Vec<Action>, CallError> {
        Ok(self.instance.run_menu_item(id, doc)?.actions)
    }

    /// Its panels' ids and titles.
    pub fn panels(&self) -> impl Iterator<Item = (&str, &str)> {
        self.panels
            .iter()
            .map(|p| (p.id.as_str(), p.title.as_str()))
    }

    /// An error if the plugin has no panel `panel`.
    fn has_panel(&self, panel: &str) -> Result<(), CallError> {
        match self.panels.iter().any(|p| p.id == panel) {
            true => Ok(()),
            false => Err(CallError::Plugin(format!("no panel {panel}"))),
        }
    }

    /// Panel `panel`'s widgets for `doc`, as the plugin gave them (not
    /// [`check`]ed).
    pub fn view(&self, panel: &str, doc: &Document) -> Result<Vec<Widget>, CallError> {
        self.has_panel(panel)?;
        self.instance.view(panel, doc)
    }

    /// Panel `panel`'s shapes in the scene, as the plugin gave them.
    pub fn overlay(&self, panel: &str, doc: &Document) -> Result<Vec<Shape>, CallError> {
        self.has_panel(panel)?;
        self.instance.overlay(panel, doc)
    }

    /// Tells panel `panel` what the user did, for the actions it returns
    /// (the edits and job it asks for are dropped: its panel makes them).
    pub fn update(
        &self,
        panel: &str,
        event: &Event,
        doc: &Document,
    ) -> Result<Vec<Action>, CallError> {
        self.has_panel(panel)?;
        Ok(self.instance.update(panel, event, doc)?.actions)
    }

    /// Why it was switched off, if it was.
    pub fn broken(&self) -> Option<&str> {
        self.instance.broken.get().map(String::as_str)
    }
}

impl Plugin for WasmPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_frame_hook(WasmFrameHook::new(Rc::clone(&self.instance)));
        for item in &self.menu_items {
            registry.register_menu_item(WasmMenuItem {
                item: item.clone(),
                instance: Rc::clone(&self.instance),
            });
        }
        for info in &self.panels {
            // The dock tells tabs apart by title, so one already taken
            // (by the app or another plugin) gets the plugin's name.
            let taken = |registry: &mut Registry, title: &str| {
                registry.panels_mut().iter().any(|p| p.title() == title)
            };
            let mut title = info.title.clone();
            let mut n = 1;
            while taken(registry, &title) {
                title = match n {
                    1 => format!("{} ({})", info.title, self.name),
                    n => format!("{} ({} {n})", info.title, self.name),
                };
                n += 1;
            }
            let instance = Rc::clone(&self.instance);
            let panel = panel::WasmPanel::new(info, title, instance);
            registry.register_panel(panel);
        }
        for info in &self.tools {
            let key = info.shortcut.as_deref().and_then(tool::letter_key);
            let shortcut = key.filter(|&key| !taken(registry, key));
            if key.is_some() && shortcut.is_none() {
                log::warn!("{}: the shortcut of {} is taken", self.name, info.name);
            }
            let keys = info
                .keys
                .iter()
                .filter_map(|name| {
                    let key = tool::tool_key(name);
                    if key.is_none() {
                        log::warn!("{}: {} can't have the key {name:?}", self.name, info.name);
                    }
                    key
                })
                .collect();
            let instance = Rc::clone(&self.instance);
            let tool = tool::WasmTool::new(info.clone(), shortcut, keys, instance);
            registry.register_tool(tool);
        }
        for info in &self.formats {
            if let Some(format) =
                format::WasmFormat::new(info.clone(), Arc::clone(&self.instance.template))
            {
                registry.register_format(format);
            }
        }
        for info in &self.mesh_formats {
            if let Some(format) =
                mesh::WasmMeshFormat::new(info.clone(), Arc::clone(&self.instance.template))
            {
                registry.register_mesh_format(format);
            }
        }
    }
}

/// Whether the app or another tool already has `key` (pressed on its own).
fn taken(registry: &mut Registry, key: egui::Key) -> bool {
    // Held to edit the selection's axes.
    let app = [egui::Key::D];
    let alone = egui::KeyboardShortcut::new(egui::Modifiers::NONE, key);
    app.contains(&key)
        || registry
            .tools_mut()
            .iter()
            .any(|t| t.shortcut() == Some(key))
        || registry
            .menu_items_mut()
            .iter()
            .any(|m| m.shortcut() == Some(alone) || m.alt_shortcuts().contains(&alone))
}

/// One of a component's menu items.
struct WasmMenuItem {
    item: PluginMenuItem,
    instance: Rc<Instance>,
}

impl MenuItem for WasmMenuItem {
    fn name(&self) -> &str {
        &self.item.label
    }

    fn menu(&self) -> Menu {
        match self.item.menu {
            menus::Menu::File => Menu::File,
            menus::Menu::Edit => Menu::Edit,
            menus::Menu::View => Menu::View,
            menus::Menu::Splats => Menu::Splats,
        }
    }

    fn hint(&self) -> Option<&str> {
        self.item.hint.as_deref()
    }

    fn disabled_hint(&self) -> Option<&str> {
        self.instance.broken.get().map(String::as_str)
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && self.instance.broken.get().is_none()
    }

    /// Its edits are made by the plugin's frame hook, later in the frame.
    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        self.instance
            .ask_menu_item(&self.item.label, &self.item.id, ctx.document);
    }
}

/// Calls `f` (`run-menu-item` or `update`) with `start-job` and edits
/// allowed.
fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> wasmtime::Result<Result<R, String>>,
) -> wasmtime::Result<Result<R, String>> {
    job::allowing(store, |store| edit::allowing(store, f))
}

/// Calls `f` (a tool's `input`, `key`, `picked` or `gizmo-moved`) with
/// `start-job`, edits, picks, previews and gizmos allowed.
fn allowing_tool<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> wasmtime::Result<Result<R, String>>,
) -> wasmtime::Result<Result<R, String>> {
    allowing(store, |store| tool::allowing(store, f))
}

/// Does what `action` asks, as a compiled-in plugin would; its selection
/// after the `commands` before it.
fn apply(action: Action, ctx: &mut EditorContext<'_>, commands: &mut edit::Commands<'_>) {
    match action {
        Action::Select((indices, mode, label)) => {
            if let Some(command) = commands.select(indices, mode.into(), label) {
                ctx.execute(command);
            }
        }
        Action::Status(message) => ctx.set_status(message),
        gpu => apply_gpu(gpu, ctx),
    }
}

/// Does what a GPU action (`select-by-filter`, `set-splat-colors`) asks.
/// Also for those a job or a tool's hits asked for, done once their edit
/// is made (see `edit::Outcome`). Other actions are left to [`apply`].
fn apply_gpu(action: Action, ctx: &mut EditorContext<'_>) {
    match action {
        Action::SelectByFilter((shader, mode, label)) => {
            let (source, params) = shader_parts(shader);
            ctx.select_by_filter(ShaderFilter { source, params }, mode.into(), label);
        }
        Action::SetSplatColors(shader) => {
            ctx.set_splat_colors(shader.map(|shader| {
                let (source, params) = shader_parts(shader);
                ShaderColors { source, params }
            }));
        }
        Action::Select(_) | Action::Status(_) => {}
    }
}

/// The edit that combines the splats at `indices` with the selection as
/// `mode` says; indices past the end are ignored. `None` if nothing changes.
pub fn selection_change(
    doc: &Snapshot,
    indices: &[u32],
    mode: SelectionMode,
    label: String,
) -> Option<SelectionChange> {
    let n = doc.states().len();
    let mut hit = vec![false; n];
    for &i in indices {
        if let Some(h) = hit.get_mut(i as usize) {
            *h = true;
        }
    }
    SelectionChange::from_fn(label, doc, |i, selected| mode.combine(selected, hit[i]))
}

fn shader_parts(shader: Shader) -> (Arc<str>, Vec<[f32; 4]>) {
    let params = shader
        .params
        .into_iter()
        .take(ShaderFilter::MAX_PARAMS)
        .map(|(x, y, z, w)| [x, y, z, w])
        .collect();
    (shader.source.into(), params)
}

/// The WIT enum and the core one are separate types (the WIT one is
/// generated), so this maps between them.
impl From<types::SelectionMode> for SelectionMode {
    fn from(mode: types::SelectionMode) -> Self {
        match mode {
            types::SelectionMode::Set => Self::Set,
            types::SelectionMode::Add => Self::Add,
            types::SelectionMode::Subtract => Self::Subtract,
            types::SelectionMode::Intersect => Self::Intersect,
        }
    }
}

impl From<SelectionMode> for types::SelectionMode {
    fn from(mode: SelectionMode) -> Self {
        match mode {
            SelectionMode::Set => Self::Set,
            SelectionMode::Add => Self::Add,
            SelectionMode::Subtract => Self::Subtract,
            SelectionMode::Intersect => Self::Intersect,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guests_of_this_minor_version_and_no_later_patch_are_run() {
        assert_eq!(WIT_VERSION, "0.2.0", "update these cases with the version");
        assert!(compatible("0.2.0"));
        // A guest built for a later host may use what this one lacks.
        assert!(!compatible("0.2.1"));
        assert!(!compatible("0.1.14"));
        assert!(!compatible("0.3.0"));
        assert!(!compatible("1.2.0"));
        assert!(!compatible("0.2"));
        assert!(!compatible("0.2.0-rc1"));
        assert_eq!(
            contract_version("gausswerk:plugin/host@0.2.0"),
            Some("0.2.0")
        );
        assert_eq!(contract_version("wasi:cli/stderr@0.2.6"), None);
        assert_eq!(contract_version("gausswerk:plugin/host"), None);
    }
}
