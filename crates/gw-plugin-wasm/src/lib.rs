//! Sandboxed plugins: WebAssembly components that export the `plugin` world
//! of `wit/gausswerk.wit` (or more of `full-plugin`), run with wasmtime on
//! the desktop and wcmp on the web (see `engine.rs`).
//!
//! A component can only call the functions the host links in: the `host`
//! interface (reading the document it's lent, logging) and the parts of WASI
//! that Rust's std and other languages' runtimes need (clocks, random
//! numbers, stderr, a filesystem with no folders; see `wasi.rs`), with no
//! files, network or environment variables granted. It asks for edits by returning
//! [`Action`]s and calling the `editing` interface, which the host turns into
//! the same kind of commands a compiled-in plugin would make (see `edit.rs`).
//! Each call has a time limit and each plugin a memory limit; a plugin that
//! traps (crashes, overruns either) is switched off, and the app carries on.
//! Natively its calls run on a thread of its own and the app never waits
//! for them; on the web they run on the page. Their answers are used when
//! they come (see `calls.rs` and `answer.rs`).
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
//! `mesh.rs` and `job.rs`; on the web, in a second instance kept for them,
//! `side.rs`); a mesh format may fetch the files a file refers
//! to, from its folder only (see `files.rs`). Compiled code can be kept
//! between runs (see `cache.rs`).
//!
//! What a plugin can do (its [`Right`]s) is read from what it imports,
//! before it starts ([`PluginHost::prepare`]), so the app can ask the user
//! first (see `rights.rs`), with what it says about itself in its
//! [`Manifest`], if it has one (see `manifest.rs`).
//!
//! Why components: a native library (`libloading`) would run with all of
//! the app's rights and needs a stable ABI, which Rust doesn't have; a
//! scripting language (Rhai, Lua) would tie authors to one language, while
//! a component can be written in any language with WIT tooling. And unlike
//! `gw-plugin-api`'s Rust traits, the WIT file is a contract both sides
//! generate bindings from, versioned on its own (`tests/compat.rs`).
//!
//! What the contract keeps to:
//! - Data crosses by copy, so calls are coarse: splats are read a chunk at
//!   a time, and what's too big to copy stays in the host behind a
//!   `resource`.
//! - What the host must know within a frame (the keys a tool takes) the
//!   plugin declares up front; only what can wait is asked for, and
//!   answered later.
//! - Asking for work (`start-job`, `editing`, `requests`, a tool's picks
//!   and gizmo) is a call into the host, recorded during the call and acted
//!   on once it returns, as a variant can't gain a case within a minor
//!   version.
//! - Nothing that comes back is trusted: views, indices, labels and shaders
//!   are checked as a compiled-in plugin's are, and a bad view shows why in
//!   place of the panel.
//! - Edits find what they touch when they're applied, in order, so a
//!   `select` after a delete leaves the deleted splats out, and an answer
//!   worked out on an older revision still applies.
//! - A tool hears events, not frames: it's called on pointer and key
//!   events, and asked for its marks after the document or the plugin
//!   changes, so an idle tool costs nothing.
//!
//! What it costs:
//! - wasmtime with Cranelift makes the build bigger and slower (hence the
//!   feature); compiled components are cached on disk, several times their
//!   size.
//! - Natively a slow call holds up only its plugin; on the web menus,
//!   panels and tools run on the page, which waits for them (formats and
//!   jobs too, in the single-threaded build).
//! - An edit made while a call or job holds its snapshot copies what it
//!   changes: the whole cloud for one changed splat.
//! - Edits are held twice while they're checked, and `set-splats` keeps
//!   every touched splat's old data for undo; a mesh being read and a
//!   fetched file are held twice at their peak.
//! - A dragged slider calls `update` and `view` every frame, and a view's
//!   images cross with every view. An active tool is called on every
//!   pointer move, keeping only the latest while an answer is to come, so a
//!   slow hover lags rather than queues.
//! - A plugin that isn't allowed is still compiled at start-up, to read
//!   its imports.
//! - In the threaded web build a call to a worker apart copies its data
//!   twice each way, and each plugin with formats or jobs has a worker
//!   holding the app's whole module.

mod answer;
mod app_control;
mod cache;
#[cfg(wcmp)]
mod call;
mod calls;
mod edit;
mod engine;
mod files;
mod format;
mod gizmo;
mod host;
mod job;
#[cfg(web_threads)]
mod lane;
mod manifest;
mod measure;
#[cfg_attr(
    not(wcmp),
    allow(dead_code, reason = "used on wcmp only; its tests run everywhere")
)]
mod memory;
mod mesh;
mod panel;
mod requests;
mod rights;
mod settings;
#[cfg(wcmp)]
mod side;
mod stderr;
mod tool;
mod wasi;
mod widget;
#[cfg(wire)]
mod wire;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[cfg(wcmp)]
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::gw_core::{
    Base, Document, Named, SelectionMode, ShaderColors, ShaderFilter, Snapshot,
};
use gw_plugin_api::{EditorContext, JobHandle, Menu, MenuItem, Plugin, Registry, egui};
#[cfg(not(wcmp))]
use wasmtime::component::InstancePre;
#[cfg(not(wcmp))]
use wasmtime::component::types::ComponentItem;
#[cfg(not(wcmp))]
use wasmtime::{Config, Engine, StoreLimitsBuilder};

use answer::{Answer, Asking, Pending, Reply, WasmFrameHook};
#[cfg(not(wcmp))]
use bindings::exports::gausswerk::plugin::jobs;
use bindings::exports::gausswerk::plugin::menus::{self, MenuItem as PluginMenuItem};
pub use bindings::exports::gausswerk::plugin::panels::{
    Choice, Event, Image, Number, Plot, Series, Shape, Slider, TextArea, Value, Widget, WidgetKind,
};
use bindings::exports::gausswerk::plugin::{
    about, answering, events, formats, panels, roles, tool_marks, tools,
};
use bindings::gausswerk::plugin::tool_control::GizmoTransform;
use bindings::gausswerk::plugin::types;
pub use bindings::gausswerk::plugin::types::{Action, Line, Marker, Shader};
#[cfg(wcmp)]
pub use calls::CallMarks;
use calls::Calls;
#[cfg(wcmp)]
use calls::Marking;
pub use calls::wait_for_calls;
pub use engine::{Error, why};
use engine::{HasSelf, Linker, Resource, ResourceTable, Store};
pub use files::MAX_FILES;
use host::{LentDocument, State};
pub use manifest::Manifest;
pub use mesh::MAX_TEXTURE_SIDE;
pub use panel::{MAX_SHAPES, check_shapes};
pub use rights::{INTERFACES, Right, rights_of};
pub use tool::{MAX_POINTS, check_response};
pub use widget::{MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_PLOT_POINTS, MAX_WIDGETS, check};

/// The version of `wit/gausswerk.wit` this host implements. Guests built
/// for it or an earlier 0.2 version load; others (0.1, a later 0.2, 0.3)
/// are refused with a message saying so.
pub const WIT_VERSION: &str = "0.2.3";

mod bindings {
    // Generates Rust types for the WIT records and variants, a `Host` trait
    // per imported interface (implemented in `host.rs`, `edit.rs`, ...), and
    // for each exported interface a `Guest` whose methods call it (and,
    // with wasmtime, a `GuestIndices` that finds it in a component). The
    // world's own struct (`FullPlugin`) is only used to link the imports: it
    // would refuse a component without every export, and the host looks for
    // each export on its own instead.
    crate::engine::bindgen!({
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
            "gausswerk:plugin/editing.paint": crate::edit::PaintSettings,
            "gausswerk:plugin/editing.step": crate::edit::Step,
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
            // On the web the app's whole memory is 4 GB (a 32-bit
            // `usize`, where 4 << 30 would be 0): half of it.
            #[cfg(not(target_arch = "wasm32"))]
            host_memory: 4 << 30,
            #[cfg(target_arch = "wasm32")]
            host_memory: 2 << 30,
        }
    }
}

/// Compiles and runs plugins. One per app: plugins loaded with it share its
/// compiler and clock.
pub struct PluginHost {
    #[cfg(not(wcmp))]
    engine: Engine,
    #[cfg(wcmp)]
    engine: wcmp::Engine,
    #[cfg(not(wcmp))]
    linker: Linker<State>,
    /// Shared with the plugins prepared, which link to it when started:
    /// wcmp has no `InstancePre`.
    #[cfg(wcmp)]
    linker: Rc<Linker<State>>,
    limits: Limits,
    /// Where compiled plugins are kept between runs, if anywhere. Not on
    /// wcmp, where the browser compiles them.
    #[cfg_attr(
        wcmp,
        allow(
            dead_code,
            reason = "the browser compiles plugins on wcmp, so none are cached"
        )
    )]
    cache: Option<PathBuf>,
    /// Where calls are marked while they run, on wcmp, if anywhere.
    #[cfg(wcmp)]
    marks: Option<Rc<dyn CallMarks>>,
}

impl PluginHost {
    #[cfg(not(wcmp))]
    pub fn new(limits: Limits) -> engine::Result<Self> {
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
        wasi::add_to_linker(&mut linker)?;
        Ok(Self {
            engine,
            linker,
            limits,
            cache: None,
        })
    }

    /// On wcmp: no clock (calls aren't stopped there yet).
    #[cfg(wcmp)]
    pub fn new(limits: Limits) -> engine::Result<Self> {
        let engine = engine::engine()?;
        Ok(Self {
            linker: Rc::new(linker(&engine)?),
            engine,
            limits,
            cache: None,
            marks: None,
        })
    }

    /// Marks each call into a plugin in `marks` while it runs (and the
    /// calls that ask a plugin what it adds as it starts): a call that never
    /// returns can't be stopped on the web, and leaves its mark.
    #[cfg(wcmp)]
    pub fn with_call_marks(self, marks: Rc<dyn CallMarks>) -> Self {
        Self {
            marks: Some(marks),
            ..self
        }
    }

    /// Keeps compiled plugins in `dir` (made when first needed), so a plugin
    /// is compiled only once, not at every start. See `cache.rs`.
    pub fn with_cache(self, dir: impl Into<PathBuf>) -> Self {
        Self {
            cache: Some(dir.into()),
            ..self
        }
    }

    /// Forgets the plugin at `path`, which was removed: its compiled code
    /// is taken out of the cache, if there's one (none on wcmp).
    pub fn forget(&self, path: &Path) {
        #[cfg(not(wcmp))]
        if let Some(dir) = &self.cache {
            cache::forget(dir, path);
        }
        #[cfg(wcmp)]
        let _ = path;
    }

    /// Compiles (or takes from the cache) and starts the component at
    /// `path`, and asks it what it adds: [`Self::prepare`], then
    /// [`Prepared::start`], whatever its rights.
    pub fn load(&self, path: &Path) -> engine::Result<WasmPlugin> {
        self.prepare(path)?.start()
    }

    /// Compiles (or takes from the cache) and links the component at `path`,
    /// and reads its rights from its imports, without starting it: none of
    /// its code has run yet.
    pub fn prepare(&self, path: &Path) -> engine::Result<Prepared> {
        let bytes = std::fs::read(path).map_err(|e| engine::format_err!("{e}"))?;
        self.prepare_bytes(path, &bytes)
    }

    /// [`Self::prepare`] for a component's `bytes`, as if read from `path`
    /// (which needn't exist yet): to check a plugin before it's installed
    /// there.
    pub fn prepare_bytes(&self, path: &Path, bytes: &[u8]) -> engine::Result<Prepared> {
        #[cfg(not(wcmp))]
        let (component, cached) = cache::compile(&self.engine, self.cache.as_deref(), path, bytes)?;
        // On the web the browser compiles in the background: there
        // [`Self::prepare_bytes_async`] waits for it, and this fails.
        #[cfg(wcmp)]
        let (component, cached) = (
            engine::now(wcmp::Component::new(&self.engine, &self.limited(bytes)?))?,
            false,
        );
        self.prepared(path, bytes, component, cached)
    }

    /// [`Self::prepare_bytes`], waiting for the browser to compile the
    /// component.
    #[cfg(wcmp)]
    pub async fn prepare_bytes_async(&self, path: &Path, bytes: &[u8]) -> engine::Result<Prepared> {
        let component = wcmp::Component::new(&self.engine, &self.limited(bytes)?).await?;
        self.prepared(path, bytes, component, false)
    }

    /// The component in `bytes` with its memories limited (see
    /// `memory.rs`): wcmp has no limits of its own.
    #[cfg(wcmp)]
    fn limited(&self, bytes: &[u8]) -> engine::Result<Vec<u8>> {
        memory::limit_memories(bytes, self.limits.memory as u64)
            .map_err(|why| engine::format_err!("{why}"))
    }

    /// The names of what `component` imports, each with the functions it
    /// calls in it (an interface is imported as an instance; its types are
    /// listed too), and of what it exports.
    #[cfg(not(wcmp))]
    fn interfaces(
        &self,
        component: &wasmtime::component::Component,
    ) -> (Vec<(String, Vec<String>)>, Vec<String>) {
        // A compiled component from the cache has them as well as one
        // compiled now.
        let ty = component.component_type();
        let imports = ty.imports(&self.engine).map(|(name, import)| {
            let functions = match import.ty {
                ComponentItem::ComponentInstance(instance) => instance
                    .exports(&self.engine)
                    .filter(|(_, e)| matches!(e.ty, ComponentItem::ComponentFunc(_)))
                    .map(|(function, _)| function.to_owned())
                    .collect(),
                _ => Vec::new(),
            };
            (name.to_owned(), functions)
        });
        let exports = ty.exports(&self.engine).map(|(name, _)| name.to_owned());
        (imports.collect(), exports.collect())
    }

    /// The names of what `component` imports, each with the functions it
    /// calls in it, and of what it exports.
    #[cfg(wcmp)]
    fn interfaces(&self, component: &wcmp::Component) -> (Vec<(String, Vec<String>)>, Vec<String>) {
        let imports = component.imports.iter().map(|import| {
            let functions = match &import.ty {
                wcmp::ExternType::Instance(instance) => instance
                    .items
                    .iter()
                    .filter(|item| matches!(item.ty, wcmp::ExternType::Function(_)))
                    .map(|item| item.name.clone())
                    .collect(),
                _ => Vec::new(),
            };
            (import.name.to_string(), functions)
        });
        let exports = component
            .exports
            .iter()
            .map(|export| export.name.to_string());
        (imports.collect(), exports.collect())
    }

    /// A compiled component, checked and linked.
    fn prepared(
        &self,
        path: &Path,
        bytes: &[u8],
        #[cfg(not(wcmp))] component: wasmtime::component::Component,
        #[cfg(wcmp)] component: wcmp::Component,
        cached: bool,
    ) -> engine::Result<Prepared> {
        let manifest = manifest::read(bytes).map_err(|why| {
            engine::format_err!("its manifest (`{}`) isn't right: {why}", manifest::SECTION)
        })?;
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        let (imports, exports) = self.interfaces(&component);
        // Said before linking, which would fail with the first import it
        // can't find.
        let names = imports.iter().map(|(name, _)| name).chain(&exports);
        let mut versions = names.filter_map(|name| contract_version(name));
        if let Some(version) = versions.find(|v| !compatible(v)) {
            engine::bail!(
                "built for version {version} of the plugin contract, but this app runs \
                 plugins built for 0.2 (up to {WIT_VERSION})"
            );
        }
        let rights = rights::rights_of(imports);
        // Linked first, then started: the linked component also says which
        // exports it has, so the optional ones can be looked for.
        #[cfg(not(wcmp))]
        let template = {
            let pre = self.linker.instantiate_pre(&component)?;
            Template {
                name: file_name.into_owned(),
                formats: formats::GuestIndices::new(&pre).ok(),
                jobs: jobs::GuestIndices::new(&pre).ok(),
                pre,
                limits: self.limits,
            }
        };
        // wcmp links when it instantiates (in `start`).
        #[cfg(wcmp)]
        let template = Template {
            name: file_name.into_owned(),
            limits: self.limits,
            jobs: exports
                .iter()
                .any(|name| name.starts_with("gausswerk:plugin/jobs@")),
            side: side::Key::new(),
            #[cfg(web_threads)]
            lane: None,
        };
        Ok(Prepared {
            template,
            #[cfg(wcmp)]
            linked: Linked {
                engine: self.engine.clone(),
                linker: Rc::clone(&self.linker),
                component,
                marks: self.marks.clone(),
                #[cfg(web_threads)]
                bytes: Arc::new(self.limited(bytes)?),
            },
            path: path.to_owned(),
            cached,
            rights,
            manifest,
            sha256: cache::sha256(bytes),
        })
    }

    /// Every `.wasm` file in `dir`, prepared ([`Self::prepare`]), in file
    /// name order (a missing folder has none).
    pub fn prepare_dir(&self, dir: &Path) -> Vec<(PathBuf, engine::Result<Prepared>)> {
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

/// The host's functions, for wcmp to link a plugin to when it starts.
#[cfg(wcmp)]
fn linker(engine: &wcmp::Engine) -> engine::Result<Linker<State>> {
    let mut linker = Linker::new(engine);
    bindings::FullPlugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| state)?;
    wasi::add_to_linker(&mut linker)?;
    Ok(linker)
}

/// A plugin compiled and linked but not started ([`PluginHost::prepare`]):
/// its rights can be shown to the user before any of its code runs.
pub struct Prepared {
    template: Template,
    #[cfg(wcmp)]
    linked: Linked,
    path: PathBuf,
    cached: bool,
    rights: BTreeSet<Right>,
    manifest: Option<Manifest>,
    sha256: String,
}

/// What starting a plugin takes on wcmp, besides its [`Template`]: the
/// engine, the linker and the compiled component.
#[cfg(wcmp)]
struct Linked {
    engine: wcmp::Engine,
    linker: Rc<Linker<State>>,
    component: wcmp::Component,
    /// Where its calls are marked while they run, if anywhere.
    marks: Option<Rc<dyn CallMarks>>,
    /// The component, its memories limited: its worker compiles it again.
    #[cfg(web_threads)]
    bytes: Arc<Vec<u8>>,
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

    /// What it says about itself, if it says anything.
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// The file's name, without its folder.
    pub fn file_name(&self) -> &str {
        &self.template.name
    }

    /// What the plugin is known by: its manifest's id, or its file name if
    /// it has none.
    pub fn id(&self) -> &str {
        match &self.manifest {
            Some(manifest) => &manifest.id,
            None => &self.template.name,
        }
    }

    /// The same plugin, as if read from `path`: an update installed into
    /// the file of the version it replaces. Natively, its compiled code is
    /// kept in the cache under the name it was prepared with.
    pub fn renamed(mut self, path: &Path) -> Self {
        self.template.name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.path = path.to_owned();
        self
    }

    /// The file's SHA-256, in lowercase hex: what tells this file from
    /// another that says it's the same plugin (its manifest's id is only
    /// its word), or from an update of it.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Starts the plugin and asks it what it adds, for registering.
    #[cfg(not(wcmp))]
    pub fn start(self) -> engine::Result<WasmPlugin> {
        let mut store = self.template.store();
        deadline(&mut store, ticks(self.template.limits.time));
        let instance = self.template.pre.instantiate(&mut store)?;
        self.started(store, instance)
    }

    /// Starts the plugin and asks it what it adds, for registering. On the
    /// web, instantiating may wait for the browser, and this fails then:
    /// [`Self::start_async`] waits for it.
    #[cfg(wcmp)]
    pub fn start(self) -> engine::Result<WasmPlugin> {
        engine::now(self.start_async())
    }

    /// [`Self::start`], waiting for the browser to instantiate the plugin.
    /// Its calls (asking what it adds, and all later ones) don't wait.
    #[cfg(wcmp)]
    pub async fn start_async(
        #[cfg_attr(
            not(web_threads),
            allow(
                unused_mut,
                reason = "only the threaded web build gives the plugin a lane"
            )
        )]
        mut self,
    ) -> engine::Result<WasmPlugin> {
        let mut store = Store::new(&self.linked.engine, self.template.state())?;
        let linked = &self.linked;
        let instance = linked
            .linker
            .instantiate(&mut store, &linked.component)
            .await?;
        let side = self.template.jobs || formats::Guest::new(&instance).is_ok();
        // In the threaded build, on a worker of their own (`lane.rs`).
        #[cfg(web_threads)]
        if side {
            let seed = lane::Seed {
                bytes: Arc::clone(&linked.bytes),
                name: self.template.name.clone(),
                id: self.id().to_owned(),
                limits: self.template.limits,
                jobs: self.template.jobs,
            };
            self.template.lane = Some(lane::Lane::new(seed));
        }
        // Its formats and jobs get an instance of their own (`side.rs`).
        #[cfg(not(web_threads))]
        if side {
            let template = &self.template;
            let (name, limits, jobs) = (template.name.clone(), template.limits, template.jobs);
            let source = side::Source {
                engine: linked.engine.clone(),
                linker: Rc::clone(&linked.linker),
                component: linked.component.clone(),
                state: Box::new(move || new_state(&name, limits, jobs)),
                marking: Marking::new(self.id(), linked.marks.clone()),
            };
            side::start(&self.template.side, source).await;
        }
        self.started(store, instance)
    }

    /// The rest of starting, once instantiated: asks the plugin what it
    /// adds.
    fn started(
        self,
        mut store: Store<State>,
        instance: engine::ComponentInstance,
    ) -> engine::Result<WasmPlugin> {
        // Marked while it's asked what it adds (instantiating may wait for
        // the browser, so it isn't: another plugin may start meanwhile).
        #[cfg(wcmp)]
        let marking = Marking::new(self.id(), self.linked.marks.clone());
        #[cfg(wcmp)]
        let marked = marking.begin();
        let Self {
            template,
            path,
            cached,
            rights,
            manifest,
            ..
        } = self;
        let limits = template.limits;
        let template = Arc::new(template);
        let ticks = (ticks(limits.time), ticks(limits.view_time));
        // Each export is looked up on its own: a component built for the
        // `plugin` world has only menus. (A macro, since each interface's
        // `Guest` is a different type.)
        #[cfg(not(wcmp))]
        macro_rules! export {
            ($interface:ident) => {
                match $interface::GuestIndices::new(&template.pre) {
                    Ok(indices) => Some(indices.load(&mut store, &instance)?),
                    Err(_) => None,
                }
            };
        }
        #[cfg(wcmp)]
        macro_rules! export {
            ($interface:ident) => {
                $interface::Guest::new(&instance).ok()
            };
        }
        let about = export!(about)
            .ok_or_else(|| engine::format_err!("the plugin doesn't export `about`"))?;
        let menus = export!(menus);
        let panels = export!(panels);
        let tools = export!(tools);
        let formats = export!(formats);
        let events = export!(events);
        let hears_events = events.is_some();
        let answering = export!(answering);
        let takes_answers = answering.is_some();
        let tool_marks = export!(tool_marks);
        let redraws_marks = tool_marks.is_some();
        // Asked once, here, so not kept.
        let roles = export!(roles);
        store.data_mut().requests.answering = takes_answers;
        // What the plugin adds, through one of its exports; nothing
        // without it.
        macro_rules! ask {
            ($guest:expr, $call:ident) => {
                match &$guest {
                    Some(guest) => {
                        deadline(&mut store, ticks.0);
                        engine::now(guest.$call(&mut store))?
                    }
                    None => Vec::new(),
                }
            };
        }
        deadline(&mut store, ticks.0);
        let name = engine::now(about.call_name(&mut store))?;
        let menu_items = ask!(menus, call_menu_items);
        let panel_infos = ask!(panels, call_panels);
        let tool_infos = ask!(tools, call_tools);
        let tool_roles = ask!(roles, call_tool_roles)
            .into_iter()
            .map(|(tool, role)| (tool, tool::role(role)))
            .collect();
        let menu_item_roles = ask!(roles, call_menu_item_roles)
            .into_iter()
            .map(|r| (r.id, (tool::role(r.role), tool::icon(r.icon.as_deref()))))
            .collect();
        let (format_infos, mesh_format_infos) = (
            ask!(formats, call_formats),
            ask!(formats, call_mesh_formats),
        );
        let owners = panel_infos
            .iter()
            .map(|p| Owner::Panel(p.id.clone()))
            .chain(tool_infos.iter().map(|t| Owner::Tool(t.id.clone())))
            .collect();
        // From here on, its calls are made on its own thread.
        #[cfg(wcmp)]
        drop(marked);
        let running = Running {
            store,
            menus,
            panels,
            tools,
            events,
            answering,
            tool_marks,
            #[cfg(wcmp)]
            marking,
        };
        let calls = Calls::start(running, template.name.clone())
            .map_err(|e| engine::format_err!("can't start its thread: {e}"))?;
        let outbox = RefCell::default();
        Ok(WasmPlugin {
            name,
            path,
            cached,
            rights,
            manifest,
            menu_items,
            panels: panel_infos,
            formats: format_infos,
            mesh_formats: mesh_format_infos,
            tools: tool_infos,
            tool_roles,
            menu_item_roles,
            instance: Rc::new(Instance {
                calls,
                outbox,
                template: Arc::clone(&template),
                ticks: ticks.0,
                view_ticks: ticks.1,
                changes: Cell::new(0),
                answers: answer::Answers::new(),
                left: RefCell::new(Vec::new()),
                owners,
                settings: RefCell::default(),
                saved: RefCell::default(),
                hears_events,
                takes_answers,
                redraws_marks,
                hook_asks: RefCell::default(),
                watching: RefCell::default(),
                after_jobs: job::AfterJobs::new(),
                panel_titles: RefCell::default(),
                panel_colors: RefCell::default(),
            }),
        })
    }
}

/// `event` as the WIT file's `app-event`, if it's of a kind the file names.
fn app_event(event: &gw_plugin_api::AppEvent) -> Option<events::AppEvent> {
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

/// Clock ticks in `time`.
fn ticks(time: Duration) -> u64 {
    time.as_millis().div_ceil(TICK.as_millis()) as u64
}

/// The time `ticks` of the clock make.
#[cfg(wcmp)]
fn time_of(ticks: u64) -> Duration {
    TICK.saturating_mul(ticks.try_into().unwrap_or(u32::MAX))
}

/// Gives the store's next call `ticks` of the clock to run. wcmp has no
/// clock: there a call isn't stopped, but one that ran too long switches the
/// plugin off once it returns (`Running::call`), and one that never returns
/// leaves its mark (`CallMarks`).
fn deadline(store: &mut Store<State>, ticks: u64) {
    // One tick more: the clock's next tick may come right after the call
    // starts, so `ticks` of them could make up to a tick less than the
    // limit. With one more, a call is never stopped before its limit, and at
    // most a tick after it.
    #[cfg(not(wcmp))]
    store.set_epoch_deadline(ticks.saturating_add(1));
    #[cfg(wcmp)]
    let _ = (store, ticks);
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
    #[cfg(not(wcmp))]
    pre: InstancePre<State>,
    limits: Limits,
    /// Where its `formats` exports are, if it has them.
    #[cfg(not(wcmp))]
    formats: Option<formats::GuestIndices>,
    #[cfg(not(wcmp))]
    jobs: Option<jobs::GuestIndices>,
    /// Whether it exports `jobs`, so it may ask for one.
    #[cfg(wcmp)]
    jobs: bool,
    /// Its formats' and jobs' instance, on wcmp (see `side.rs`).
    #[cfg(wcmp)]
    side: side::Key,
    /// Its formats' and jobs' worker, in the threaded web build, if it has
    /// either (`lane.rs`).
    #[cfg(web_threads)]
    lane: Option<lane::Lane>,
}

/// The data of a store for one instance of plugin `name`, which exports
/// `jobs` if `jobs`.
fn new_state(name: &str, limits: Limits, jobs: bool) -> State {
    State {
        name: name.to_owned(),
        // Its stderr goes to the log, so a guest's panic message shows
        // tagged with its name.
        stderr: stderr::StderrLines::new(name),
        table: ResourceTable::new(),
        #[cfg(not(wcmp))]
        limits: StoreLimitsBuilder::new().memory_size(limits.memory).build(),
        file: Default::default(),
        mesh: Default::default(),
        files: Default::default(),
        job: job::JobState::new(jobs),
        edit: edit::EditState::new(limits.host_memory),
        tool: Default::default(),
        app: Default::default(),
        requests: Default::default(),
    }
}

impl Template {
    /// The data of a store for one instance.
    fn state(&self) -> State {
        #[cfg(not(wcmp))]
        let jobs = self.jobs.is_some();
        #[cfg(wcmp)]
        let jobs = self.jobs;
        new_state(&self.name, self.limits, jobs)
    }

    /// A store for one instance, with the plugin's limits.
    #[cfg(not(wcmp))]
    fn store(&self) -> Store<State> {
        let mut store = Store::new(self.pre.engine(), self.state());
        store.limiter(|state| &mut state.limits);
        store
    }

    /// Makes `call` on the plugin's side instance (`side.rs`), or in the
    /// threaded build on its worker apart (`lane.rs`), with its time limit
    /// and a job's `progress`. A trap ends only the side instance (or the
    /// worker): the plugin's menus, panels and tools carry on.
    #[cfg(wcmp)]
    fn call(&self, call: call::Call, progress: Option<&Progress>) -> Result<call::Return, String> {
        let limit = call.limit(&self.limits);
        #[cfg(web_threads)]
        if let Some(lane) = &self.lane {
            return lane.call(&self.name, &call, limit, progress);
        }
        let room = self.limits.host_memory;
        let reporting = progress.map(|progress| job::Reporting::To(progress.clone()));
        #[cfg(not(target_arch = "wasm32"))]
        let call = call::through_wire(call)?;
        let made = side::call(&self.side, &self.name, limit, move |side| {
            call.run(side, room, reporting)
        })?;
        #[cfg(not(target_arch = "wasm32"))]
        let made = call::back_through_wire(made)?;
        Ok(made)
    }

    /// Calls `f` with a fresh instance's `formats` exports, with `file` in
    /// its store and the time limit for files, and returns what `file`
    /// holds then. A trap ends only this instance: the plugin's others
    /// carry on.
    #[cfg(not(wcmp))]
    fn file_call(
        &self,
        file: format::FileState,
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> engine::Result<Result<(), String>>,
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
    #[cfg(not(wcmp))]
    fn mesh_call<R>(
        &self,
        setup: impl FnOnce(&mut State),
        f: impl FnOnce(&formats::Guest, &mut Store<State>) -> engine::Result<Result<(), String>>,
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
        ) -> engine::Result<Result<R, String>>,
    ) -> Result<R, String> {
        // A closure, so `?` can be used on wasmtime's errors inside it, and
        // they be turned into messages in one place below.
        let run = || -> engine::Result<Result<R, String>> {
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
struct Instance {
    /// Sends its calls to its thread.
    calls: Calls,
    /// The calls asked for since the last were sent: sent at the end of
    /// the frame ([`Instance::send`]), after its edits, each with a
    /// snapshot of the document as they left it. (Sent earlier, a call
    /// still running when the edits are made would make them copy what
    /// they change, as its snapshot still holds it.)
    outbox: RefCell<Vec<Outgoing>>,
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
    /// It exports `events`, so it's told what happens.
    hears_events: bool,
    /// The GPU work its finished jobs handed back, for its frame hook.
    after_jobs: job::AfterJobs,
    /// It exports `answering`, so its requests are made.
    takes_answers: bool,
    /// It exports `tool-marks`, so its active tool's marks are asked for
    /// after each change.
    redraws_marks: bool,
    /// The requests its calls made (menu items', panels', tools' and
    /// `answered`), for the frame hook to ask the app for, with whose they
    /// are (to tag a failure) and the ids the plugin was given. Through the
    /// hook, whose frame comes whether or not a panel is shown or a tool
    /// active (see `requests.rs`).
    hook_asks: RefCell<Vec<(String, u64, gw_plugin_api::Request)>>,
    /// The jobs whose ends the plugin asked to hear, for the frame hook to
    /// ask the app for: the id the plugin was given, the job's name and
    /// its handle.
    watching: RefCell<Vec<(u64, String, JobHandle)>>,
    /// Their settings as last answered, for the app to save.
    saved: RefCell<BTreeMap<Owner, String>>,
    /// Its panels' titles ([`panel::WasmPanel`]): the colors a call made
    /// for one sets (an event's, an answer's to what it asked) are the
    /// panel's (`panel_colors`).
    panel_titles: RefCell<BTreeSet<String>>,
    /// The colors (`set-splat-colors`) its panels' calls set, by the
    /// panel's title, for the panel to set with its own context: the app
    /// keeps a panel's colors only while it's open, and tells them by the
    /// context they're set with. Set by the frame hook, the hook's would
    /// stay.
    panel_colors: RefCell<BTreeMap<String, Option<ShaderColors>>>,
}

/// A started component's store and the exports called on it, on its
/// thread.
pub(crate) struct Running {
    store: Store<State>,
    menus: Option<menus::Guest>,
    panels: Option<panels::Guest>,
    tools: Option<tools::Guest>,
    events: Option<events::Guest>,
    answering: Option<answering::Guest>,
    tool_marks: Option<tool_marks::Guest>,
    /// Where its calls are marked while they run, on wcmp.
    #[cfg(wcmp)]
    marking: Marking,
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

/// A call asked for, to send with the document as the frame left it (if
/// one is open). On the UI's side, so not `Send` itself.
type Outgoing = Box<dyn FnOnce(&Calls, Option<&Snapshot>)>;

/// What a call into a tool does on the plugin's thread: `input`, `key`,
/// `picked` or `gizmo-moved`, with its arguments moved in.
type ToolCall = dyn FnOnce(
        &mut Store<State>,
        &tools::Guest,
        Resource<LentDocument>,
    ) -> engine::Result<Result<tools::Response, String>>
    + Send;

impl Instance {
    /// Why the plugin was switched off, if it was.
    fn broken(&self) -> Option<&str> {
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
    /// by the frame hook at the end of each frame, and by [`WasmPlugin`]'s
    /// own calls.
    fn send(&self, doc: Option<&Document>) {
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
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<R> + Send + 'static,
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
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<R> + Send + 'static,
    ) -> Pending<Result<R, CallError>> {
        let (deliver, pending) = answer::pending();
        self.call(ticks, on_doc, f, deliver);
        pending
    }

    /// Makes a call (`f`) that answers nothing. A trap is logged, and
    /// switches the plugin off.
    fn tell(
        &self,
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<()> + Send + 'static,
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
        ) -> engine::Result<Result<Vec<Action>, String>>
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
    fn run_menu_item(
        &self,
        id: &str,
        doc: &Document,
        deliver: impl FnOnce(Result<Reply, CallError>) + Send + 'static,
    ) {
        let id = id.to_owned();
        let call = move |Running { store, menus, .. }: &mut Running, doc| {
            let menus = menus.as_ref().expect("only menus' plugins have menu items");
            allowing(store, |store| {
                engine::now(menus.call_run_menu_item(store, &id, doc))
            })
        };
        self.call_editing(doc, call, deliver);
    }

    /// Runs menu item `id` on `doc`, and sends the answer to the frame
    /// hook; `label` tags a failure.
    fn ask_menu_item(&self, label: &str, id: &str, doc: &Document) {
        // What it asks the GPU for is asked by the frame hook: a menu item
        // gets no answers.
        self.run_menu_item(id, doc, self.answers.deliver(label, false));
    }

    /// Tells panel `panel` what the user did; `deliver` gets its reply.
    fn update(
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
                engine::now(panels.call_update(store, &panel, &event, doc))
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
        answer: requests::Answered,
        doc: &Document,
    ) {
        let call = move |running: &mut Running, doc| {
            let Running {
                store, answering, ..
            } = running;
            let answering = answering
                .as_ref()
                .expect("only plugins that take answers ask");
            requests::answering(store, id, answer, |store| {
                allowing(store, |store| {
                    engine::now(answering.call_answered(store, id, doc))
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
    fn ask_view(&self, panel: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let panel = panel.to_owned();
        self.ask(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            engine::now(panels.call_view(store, &panel, doc))
        })
    }

    /// Asks for panel `panel`'s shapes in the scene.
    fn ask_overlay(&self, panel: &str) -> Pending<Result<Vec<Shape>, CallError>> {
        let panel = panel.to_owned();
        self.ask(self.view_ticks, true, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            engine::now(panels.call_overlay(store, &panel, doc))
        })
    }

    /// Does what a call asked for: its edits, each an undo step of its own,
    /// then its actions, then what it asked of the app, then the job it
    /// started, if any; and says whether it started one. Its edits are made
    /// after those asked for earlier in the frame.
    fn finish(&self, reply: Reply, ctx: &mut EditorContext<'_>) -> bool {
        let Reply {
            actions,
            edits,
            job,
            requests,
            base,
            ..
        } = reply;
        let len = ctx.document().splats().len() + edit::added(&edits);
        let named = |edit::Labeled { label, edit }| Named {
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
                    ctx.edit_named(named(edit::select(indices, mode.into(), label, len)));
                }
                Action::Status(message) => ctx.say(message),
                gpu => apply_gpu(gpu, ctx),
            }
        }
        for request in requests {
            app_control::apply(request, ctx);
        }
        let started = job.is_some();
        if let Some(request) = job {
            let (ended, name) = (request.ended, request.name.clone());
            let handle = job::start(ctx, &self.template, request, &self.after_jobs);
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
    ) -> Pending<tool::ToolAnswer> {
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
                        let asked = tool::take(store);
                        let reply = Reply::take(actions, base, store);
                        Ok(tool::ToolReply {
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
        f: impl FnOnce(&mut Running, Resource<LentDocument>) -> engine::Result<tool::ToolAnswer>
        + Send
        + 'static,
    ) -> Pending<tool::ToolAnswer> {
        let (deliver, pending) = answer::pending();
        let deliver = move |answer: Result<tool::ToolAnswer, CallError>| {
            deliver(answer.unwrap_or_else(|e| Err(e.to_string())))
        };
        self.call(ticks, true, f, deliver);
        pending
    }

    /// Tool `tool`'s marks (`tool-marks`), as `camera` sees the scene:
    /// an answer with nothing else in it, or none in place of the marks to
    /// keep those drawn. Nothing can be asked of the app: it runs outside
    /// [`allowing`]. Short, as a view is: it's asked as the tool is drawn.
    fn ask_marks(
        &self,
        tool: &str,
        camera: tools::Camera,
        doc: &Document,
    ) -> Pending<tool::ToolAnswer> {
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
            let marks = engine::now(guest.call_marks(&mut *store, &tool, &camera, doc))?;
            let checked = marks.and_then(|marks| {
                marks.as_deref().map_or(Ok(()), tool::check_marks)?;
                Ok(marks)
            });
            Ok(checked.map(|marks| tool::ToolReply {
                marks,
                stroke: None,
                asked: tool::Asked::default(),
                reply: Reply::take(Vec::new(), base, store),
            }))
        };
        self.ask_tool_call(self.view_ticks, f)
    }

    /// What tool `tool` does about `pointer`. A press or release counts as
    /// a change (for panels' views); moves don't.
    fn ask_input(
        &self,
        tool: &str,
        pointer: tools::Pointer,
        dragged: bool,
        doc: &Document,
    ) -> Pending<tool::ToolAnswer> {
        if matches!(
            pointer.kind,
            tools::PointerKind::Press | tools::PointerKind::Release
        ) {
            self.changed();
        }
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            engine::now(tools.call_input(store, &tool, &pointer, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about one of its keys. A change, as a key
    /// may change its options (a brush's size).
    fn ask_key(
        &self,
        tool: &str,
        event: tools::KeyEvent,
        dragged: bool,
        doc: &Document,
    ) -> Pending<tool::ToolAnswer> {
        self.changed();
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            engine::now(tools.call_key(store, &tool, &event, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about a surface point it asked for. Not a
    /// change, as moves aren't: a tool following the pointer asks at every
    /// move.
    fn ask_picked(
        &self,
        tool: &str,
        pick: tools::SurfacePick,
        dragged: bool,
        doc: &Document,
    ) -> Pending<tool::ToolAnswer> {
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            engine::now(tools.call_picked(store, &tool, pick, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// What tool `tool` does about a drag of its gizmo, which has taken it
    /// to `transform`. The end of one (`done`) counts as a change, as a
    /// release does.
    fn ask_gizmo_moved(
        &self,
        tool: &str,
        transform: GizmoTransform,
        done: bool,
        dragged: bool,
        doc: &Document,
    ) -> Pending<tool::ToolAnswer> {
        if done {
            self.changed();
        }
        let tool = tool.to_owned();
        let call = move |store: &mut Store<State>, tools: &tools::Guest, doc| {
            engine::now(tools.call_gizmo_moved(store, &tool, transform, done, doc))
        };
        self.ask_tool(dragged, doc, Box::new(call))
    }

    /// Hands tool `tool` (named `name`) a stroke's hits; the frame hook
    /// makes what it asks for, as one undo step.
    fn ask_hits(&self, name: &str, tool: &str, hits: Vec<u32>, doc: &Document) {
        self.changed();
        let (tool, base) = (tool.to_owned(), Base::of(doc));
        let call = move |running: &mut Running, doc| {
            let Running { store, tools, .. } = running;
            let tools = tools.as_ref().expect(NO_TOOLS);
            let actions = edit::allowing(store, |store| {
                app_control::allowing(store, |store| {
                    engine::now(tools.call_hits(store, &tool, &hits, doc))
                })
            })?;
            Ok(actions.map(|actions| Reply {
                actions,
                edits: edit::take(store),
                job: None,
                requests: app_control::take(store),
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
    fn tell_events(&self, events: &[gw_plugin_api::AppEvent]) {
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
                engine::now(guest.call_on_events(store, &events))
            },
        );
    }

    fn deactivate(&self, tool: &str) {
        self.changed();
        let tool = tool.to_owned();
        self.tell(move |Running { store, tools, .. }, _| {
            engine::now(
                tools
                    .as_ref()
                    .expect(NO_TOOLS)
                    .call_deactivate(store, &tool),
            )
        });
    }

    /// Asks for tool `tool`'s options.
    fn ask_options(&self, tool: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let tool = tool.to_owned();
        self.ask(
            self.view_ticks,
            false,
            move |Running { store, tools, .. }, _| {
                engine::now(tools.as_ref().expect(NO_TOOLS).call_options(store, &tool))
            },
        )
    }

    fn set_option(&self, tool: &str, event: &Event) {
        self.changed();
        let (tool, event) = (tool.to_owned(), event.clone());
        self.tell(move |Running { store, tools, .. }, _| {
            let tools = tools.as_ref().expect(NO_TOOLS);
            engine::now(tools.call_set_option(store, &tool, &event))
        });
    }

    fn load_settings(&self, panel: &str, saved: &str) {
        self.changed();
        let (panel, saved) = (panel.to_owned(), saved.to_owned());
        self.tell(move |Running { store, panels, .. }, _| {
            let panels = panels.as_ref().expect(NO_PANELS);
            engine::now(panels.call_load_settings(store, &panel, &saved))
        });
    }

    /// Hands tool `tool` its saved settings. A change: its options are
    /// asked for again.
    fn load_tool_settings(&self, tool: &str, saved: &str) {
        self.changed();
        let (tool, saved) = (tool.to_owned(), saved.to_owned());
        self.tell(move |Running { store, tools, .. }, _| {
            let tools = tools.as_ref().expect(NO_TOOLS);
            engine::now(tools.call_load_tool_settings(store, &tool, &saved))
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
    fn refresh_settings(&self) {
        let mut settings = self.settings.borrow_mut();
        settings.ask_for(self.changes.get(), || {
            let (deliver, pending) = answer::pending();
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
                                    engine::now(panels.call_save_settings(store, id))
                                }
                                Owner::Tool(id) => {
                                    let tools = tools.as_ref().expect(NO_TOOLS);
                                    engine::now(tools.call_save_tool_settings(store, id))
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
    fn saved_settings(&self, owner: &Owner) -> Option<String> {
        self.refresh_settings();
        if self.broken().is_some() {
            return None;
        }
        self.saved.borrow().get(owner).cloned()
    }
}

/// Drops the edits, job, pick and preview the last call asked for,
/// unmade.
fn discard(store: &mut Store<State>) {
    edit::take(store);
    job::take(store);
    tool::take(store);
    app_control::take(store);
    requests::take(store);
}

/// The answer of one of [`WasmPlugin`]'s own calls, waited for.
fn wait<T>(pending: Pending<Result<T, CallError>>) -> Result<T, CallError> {
    let stopped = || Err(CallError::Trapped("the thread it runs on stopped".into()));
    pending.wait().unwrap_or_else(stopped)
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
    manifest: Option<Manifest>,
    menu_items: Vec<PluginMenuItem>,
    panels: Vec<panels::PanelInfo>,
    formats: Vec<formats::FormatInfo>,
    mesh_formats: Vec<formats::MeshFormatInfo>,
    tools: Vec<tools::ToolInfo>,
    /// The tools' roles the plugin gives (`roles`), by tool id.
    tool_roles: std::collections::HashMap<String, gw_plugin_api::Role>,
    /// The menu items on the tools rail too (`roles`), by menu item id:
    /// their roles and icons.
    menu_item_roles: std::collections::HashMap<String, (gw_plugin_api::Role, &'static str)>,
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

    /// What it says about itself, if it says anything.
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// Runs menu item `id` on `doc`, for the actions it returns (the
    /// edits and job it asks for are dropped: its menu items make them).
    /// Waits for the answer, unlike the app's calls: for tests and tools
    /// that drive a plugin.
    pub fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Vec<Action>, CallError> {
        let (deliver, pending) = answer::pending();
        self.instance.run_menu_item(id, doc, deliver);
        self.instance.send(Some(doc));
        Ok(wait(pending)?.actions)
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
        let pending = self.instance.ask_view(panel);
        self.instance.send(Some(doc));
        wait(pending)
    }

    /// Panel `panel`'s shapes in the scene, as the plugin gave them.
    pub fn overlay(&self, panel: &str, doc: &Document) -> Result<Vec<Shape>, CallError> {
        self.has_panel(panel)?;
        let pending = self.instance.ask_overlay(panel);
        self.instance.send(Some(doc));
        wait(pending)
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
        let (deliver, pending) = answer::pending();
        self.instance.update(panel, event, doc, deliver);
        self.instance.send(Some(doc));
        Ok(wait(pending)?.actions)
    }

    /// Why it was switched off, if it was.
    pub fn broken(&self) -> Option<&str> {
        self.instance.broken()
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
                rail: self.menu_item_roles.get(&item.id).copied(),
                instance: Rc::clone(&self.instance),
            });
        }
        for info in &self.panels {
            // The app tells panels apart by title, so one already taken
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
            let role = self.tool_roles.get(&info.id).copied();
            let tool = tool::WasmTool::new(info.clone(), role, shortcut, keys, instance);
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
    /// Its role and icon on the tools rail, if it's there too.
    rail: Option<(gw_plugin_api::Role, &'static str)>,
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
            // The Splats menu is gone; its items are the Edit menu's.
            menus::Menu::Splats => Menu::Edit,
        }
    }

    fn role(&self) -> Option<gw_plugin_api::Role> {
        self.rail.map(|(role, _)| role)
    }

    fn icon(&self) -> &str {
        self.rail
            .map_or(gw_plugin_api::icons::PUZZLE_PIECE, |(_, icon)| icon)
    }

    fn hint(&self) -> Option<&str> {
        self.item.hint.as_deref()
    }

    fn disabled_hint(&self) -> Option<&str> {
        self.instance.broken()
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && self.instance.broken().is_none()
    }

    /// Its edits are made by the plugin's frame hook, later in the frame.
    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        self.instance
            .ask_menu_item(&self.item.label, &self.item.id, ctx.document());
    }
}

/// The calls [`allowing`] wraps, as the errors of what they allow name
/// them.
macro_rules! asking_calls {
    () => {
        "`run-menu-item`, `update`, `answered`"
    };
}
pub(crate) use asking_calls;

/// The calls [`allowing_tool`] wraps, as the errors name them.
macro_rules! tool_calls {
    () => {
        "a tool's `input`, `key`, `picked` or `gizmo-moved`"
    };
}
pub(crate) use tool_calls;

/// Calls `f` (`run-menu-item`, a panel's `update` or `answered`) with
/// `start-job`, edits and requests of the GPU allowed.
fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    job::allowing(store, |store| {
        edit::allowing(store, |store| {
            app_control::allowing(store, |store| requests::allowing(store, f))
        })
    })
}

/// Calls `f` (a tool's `input`, `key`, `picked` or `gizmo-moved`) with
/// `start-job`, edits, requests of the GPU, picks, previews and gizmos
/// allowed.
fn allowing_tool<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    allowing(store, |store| tool::allowing(store, f))
}

/// Does what a GPU action (`select-by-filter`, `set-splat-colors`) asks.
/// Also for those a job or a tool's hits asked for, done once their edit
/// is made (see `edit::Outcome`). Other actions are left to the caller.
fn apply_gpu(action: Action, ctx: &mut EditorContext<'_>) {
    match action {
        Action::SelectByFilter((shader, mode, label)) => {
            let (source, params) = shader_parts(shader);
            ctx.select_by_filter(ShaderFilter { source, params }, mode.into(), label);
        }
        Action::SetSplatColors(shader) => ctx.set_splat_colors(shader.map(shader_colors)),
        Action::Select(_) | Action::Status(_) => {}
    }
}

fn shader_colors(shader: Shader) -> ShaderColors {
    let (source, params) = shader_parts(shader);
    ShaderColors { source, params }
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
        assert_eq!(WIT_VERSION, "0.2.3", "update these cases with the version");
        assert!(compatible("0.2.0"));
        assert!(compatible("0.2.1"));
        assert!(compatible("0.2.2"));
        assert!(compatible("0.2.3"));
        // A guest built for a later host may use what this one lacks.
        assert!(!compatible("0.2.4"));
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
