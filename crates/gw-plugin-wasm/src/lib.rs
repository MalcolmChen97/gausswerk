//! Sandboxed plugins: WebAssembly components that export the `plugin` world
//! of `wit/gausswerk.wit`, run with wasmtime (desktop only).
//!
//! A component can only call the functions the host links in: the `host`
//! interface (reading the document it's lent, logging) and the parts of WASI
//! that Rust's std needs (clocks, random numbers, stderr), with no files,
//! network or environment variables granted. It asks for edits by returning
//! [`Action`]s, which the host turns into the same commands a compiled-in
//! plugin would make. Each call has a time limit and each plugin a memory
//! limit; a plugin that traps (crashes, overruns either) is switched off,
//! and the app carries on.
//!
//! Each loaded component becomes an ordinary [`gw_plugin_api::Plugin`]
//! ([`WasmPlugin`]) whose menu items forward to it, so the rest of the app
//! doesn't know it's sandboxed.

mod host;

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::gw_core::selection::SelectionChange;
use gw_plugin_api::gw_core::{Document, SelectionMode, ShaderColors, ShaderFilter};
use gw_plugin_api::{EditorContext, Menu, MenuItem, Plugin, Registry};
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimitsBuilder};
use wasmtime_wasi::WasiCtxBuilder;

use bindings::gausswerk::plugin::types;
pub use bindings::gausswerk::plugin::types::{Action, Shader};
use host::{LentDocument, State};

mod bindings {
    // Generates Rust types for the WIT records and variants, a `Host` trait
    // per imported interface (implemented in `host.rs`), and a `Plugin`
    // struct whose methods call the component's exports.
    wasmtime::component::bindgen!({
        path: "wit",
        world: "plugin",
        // Every host function may trap (fail the call), e.g. when a
        // document handle is used outside its call.
        imports: { default: trappable },
        with: { "gausswerk:plugin/host.document": crate::host::LentDocument },
    });
}

/// How often the engine's clock ticks: the time limits' granularity.
const TICK: Duration = Duration::from_millis(10);

/// What each plugin gets.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long one call may run before it's stopped.
    pub time: Duration,
    /// How much memory the plugin may grow to, in bytes.
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(5),
            memory: 1 << 30,
        }
    }
}

/// Compiles and runs plugins. One per app: plugins loaded with it share its
/// compiler and clock.
pub struct PluginHost {
    engine: Engine,
    linker: Linker<State>,
    limits: Limits,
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
        // `HasSelf<State>`: the host functions are implemented on the store
        // data itself (`|state| state`), rather than on part of it.
        bindings::Plugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| state)?;
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        Ok(Self {
            engine,
            linker,
            limits,
        })
    }

    /// Compiles and starts the component at `path`, and asks it what it
    /// adds.
    pub fn load(&self, path: &Path) -> wasmtime::Result<WasmPlugin> {
        let component = Component::from_file(&self.engine, path)?;
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        let state = State {
            name: file_name.into_owned(),
            // Nothing granted but stderr, so a guest's panic message shows.
            wasi: WasiCtxBuilder::new().inherit_stderr().build(),
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(self.limits.memory)
                .build(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        let ticks = self.limits.time.as_millis().div_ceil(TICK.as_millis()) as u64;
        store.set_epoch_deadline(ticks);
        let plugin = bindings::Plugin::instantiate(&mut store, &component, &self.linker)?;
        store.set_epoch_deadline(ticks);
        let name = plugin.call_name(&mut store)?;
        store.set_epoch_deadline(ticks);
        let menu_items = plugin.call_menu_items(&mut store)?;
        Ok(WasmPlugin {
            name,
            path: path.to_owned(),
            menu_items,
            instance: Rc::new(Instance {
                running: RefCell::new(Running { store, plugin }),
                ticks,
                broken: OnceCell::new(),
            }),
        })
    }

    /// Every `.wasm` file in `dir`, loaded, in file name order (a missing
    /// folder has none).
    pub fn load_dir(&self, dir: &Path) -> Vec<(PathBuf, wasmtime::Result<WasmPlugin>)> {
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
                let plugin = self.load(&path);
                (path, plugin)
            })
            .collect()
    }
}

/// A loaded component, shared by its menu items.
struct Instance {
    running: RefCell<Running>,
    /// Each call's time limit, in clock ticks.
    ticks: u64,
    /// Why the plugin was switched off, once it trapped. Never cleared, so
    /// a [`OnceCell`], which can lend out its contents for as long as it
    /// lives (unlike a `RefCell`): `disabled_hint` returns a `&str` of it.
    broken: OnceCell<String>,
}

struct Running {
    store: Store<State>,
    plugin: bindings::Plugin,
}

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
    fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Vec<Action>, CallError> {
        if let Some(why) = self.broken.get() {
            return Err(CallError::Trapped(why.clone()));
        }
        // `&mut *`: one mutable borrow of the `RefCell`'s contents, split
        // into its two fields.
        let Running { store, plugin } = &mut *self.running.borrow_mut();
        store.set_epoch_deadline(self.ticks);
        // A borrowed handle: the component model drops it when the call
        // returns, so the plugin can't keep the document.
        let handle = Resource::<LentDocument>::new_borrow(0);
        let result = host::DOCUMENT.set(doc, || plugin.call_run_menu_item(&mut *store, id, handle));
        match result {
            Ok(answer) => answer.map_err(CallError::Plugin),
            Err(trap) => {
                // `{:#}` includes the cause, e.g. "wasm trap: interrupt".
                let why = format!("{trap:#}");
                log::error!("{}: {why}", store.data().name);
                Err(CallError::Trapped(self.broken.get_or_init(|| why).clone()))
            }
        }
    }
}

/// A component loaded by [`PluginHost::load`].
pub struct WasmPlugin {
    name: String,
    path: PathBuf,
    menu_items: Vec<types::MenuItem>,
    instance: Rc<Instance>,
}

impl WasmPlugin {
    /// The file it was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs menu item `id` on `doc`, for the actions it asks for.
    pub fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Vec<Action>, CallError> {
        self.instance.run_menu_item(id, doc)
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
        for item in &self.menu_items {
            registry.register_menu_item(WasmMenuItem {
                item: item.clone(),
                instance: Rc::clone(&self.instance),
            });
        }
    }
}

/// One of a component's menu items.
struct WasmMenuItem {
    item: types::MenuItem,
    instance: Rc<Instance>,
}

impl MenuItem for WasmMenuItem {
    fn name(&self) -> &str {
        &self.item.label
    }

    fn menu(&self) -> Menu {
        match self.item.menu {
            types::Menu::File => Menu::File,
            types::Menu::Edit => Menu::Edit,
            types::Menu::View => Menu::View,
            types::Menu::Splats => Menu::Splats,
        }
    }

    fn hint(&self) -> Option<&str> {
        self.item.hint.as_deref()
    }

    fn disabled_hint(&self) -> Option<&str> {
        self.instance.broken.get().map(String::as_str)
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit && self.instance.broken.get().is_none()
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        match self.instance.run_menu_item(&self.item.id, ctx.document) {
            Ok(actions) => actions.into_iter().for_each(|a| apply(a, ctx)),
            Err(e) => ctx.set_status(format!("{}: {e}", self.item.label)),
        }
    }
}

/// Does what `action` asks, as a compiled-in plugin would.
fn apply(action: Action, ctx: &mut EditorContext<'_>) {
    match action {
        Action::Select((indices, mode, label)) => {
            if let Some(change) = selection_change(ctx.document, &indices, mode.into(), label) {
                ctx.execute(change);
            }
        }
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
        Action::Status(message) => ctx.set_status(message),
    }
}

/// The edit that combines the splats at `indices` with the selection as
/// `mode` says; indices past the end are ignored. `None` if nothing changes.
pub fn selection_change(
    doc: &Document,
    indices: &[u32],
    mode: SelectionMode,
    label: String,
) -> Option<SelectionChange> {
    let n = doc.state.len();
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
