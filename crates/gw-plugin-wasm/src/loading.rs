//! Loading plugins: compiling components, reading their rights and
//! manifests, checking the contract version they were built for, and
//! starting them ([`PluginHost`], [`Prepared`]).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[cfg(not(wcmp))]
use wasmtime::component::types::ComponentItem;
#[cfg(not(wcmp))]
use wasmtime::{Config, Engine};

#[cfg(not(wcmp))]
use crate::TICK;
#[cfg(not(wcmp))]
use crate::bindings::exports::gausswerk::plugin::jobs;
use crate::bindings::exports::gausswerk::plugin::menus;
use crate::bindings::exports::gausswerk::plugin::{
    about, answering, events, formats, panels, roles, tool_marks, tools,
};
#[cfg(wcmp)]
use crate::calls::CallMarks;
use crate::calls::Calls;
#[cfg(wcmp)]
use crate::calls::Marking;
use crate::engine::{HasSelf, Linker, Store};
use crate::host::State;
#[cfg(all(wcmp, not(web_threads)))]
use crate::instance::new_state;
use crate::manifest::Manifest;
use crate::rights::Right;
use crate::{Instance, Owner, Running, Template, WIT_VERSION, WasmPlugin, deadline, ticks};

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
    pub fn new(limits: Limits) -> crate::engine::Result<Self> {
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
        crate::bindings::FullPlugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| {
            state
        })?;
        crate::wasi::add_to_linker(&mut linker)?;
        Ok(Self {
            engine,
            linker,
            limits,
            cache: None,
        })
    }

    /// On wcmp: no clock (calls aren't stopped there yet).
    #[cfg(wcmp)]
    pub fn new(limits: Limits) -> crate::engine::Result<Self> {
        let engine = crate::engine::engine()?;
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
            crate::cache::forget(dir, path);
        }
        #[cfg(wcmp)]
        let _ = path;
    }

    /// Compiles (or takes from the cache) and starts the component at
    /// `path`, and asks it what it adds: [`Self::prepare`], then
    /// [`Prepared::start`], whatever its rights.
    pub fn load(&self, path: &Path) -> crate::engine::Result<WasmPlugin> {
        self.prepare(path)?.start()
    }

    /// Compiles (or takes from the cache) and links the component at `path`,
    /// and reads its rights from its imports, without starting it: none of
    /// its code has run yet.
    pub fn prepare(&self, path: &Path) -> crate::engine::Result<Prepared> {
        let bytes = std::fs::read(path).map_err(|e| crate::engine::format_err!("{e}"))?;
        self.prepare_bytes(path, &bytes)
    }

    /// [`Self::prepare`] for a component's `bytes`, as if read from `path`
    /// (which needn't exist yet): to check a plugin before it's installed
    /// there.
    pub fn prepare_bytes(&self, path: &Path, bytes: &[u8]) -> crate::engine::Result<Prepared> {
        #[cfg(not(wcmp))]
        let (component, cached) =
            crate::cache::compile(&self.engine, self.cache.as_deref(), path, bytes)?;
        // On the web the browser compiles in the background: there
        // [`Self::prepare_bytes_async`] waits for it, and this fails.
        #[cfg(wcmp)]
        let (component, cached) = (
            crate::engine::now(wcmp::Component::new(&self.engine, &self.limited(bytes)?))?,
            false,
        );
        self.prepared(path, bytes, component, cached)
    }

    /// [`Self::prepare_bytes`], waiting for the browser to compile the
    /// component.
    #[cfg(wcmp)]
    pub async fn prepare_bytes_async(
        &self,
        path: &Path,
        bytes: &[u8],
    ) -> crate::engine::Result<Prepared> {
        let component = wcmp::Component::new(&self.engine, &self.limited(bytes)?).await?;
        self.prepared(path, bytes, component, false)
    }

    /// The component in `bytes` with its memories limited (see
    /// `memory.rs`): wcmp has no limits of its own.
    #[cfg(wcmp)]
    fn limited(&self, bytes: &[u8]) -> crate::engine::Result<Vec<u8>> {
        crate::memory::limit_memories(bytes, self.limits.memory as u64)
            .map_err(|why| crate::engine::format_err!("{why}"))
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
    ) -> crate::engine::Result<Prepared> {
        let manifest = crate::manifest::read(bytes).map_err(|why| {
            crate::engine::format_err!(
                "its manifest (`{}`) isn't right: {why}",
                crate::manifest::SECTION
            )
        })?;
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        let (imports, exports) = self.interfaces(&component);
        // Said before linking, which would fail with the first import it
        // can't find.
        let names = imports.iter().map(|(name, _)| name).chain(&exports);
        let mut versions = names.filter_map(|name| contract_version(name));
        if let Some(version) = versions.find(|v| !compatible(v)) {
            crate::engine::bail!(
                "built for version {version} of the plugin contract, but this app runs \
                 plugins built for 0.2 (up to {WIT_VERSION})"
            );
        }
        let rights = crate::rights::rights_of(imports);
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
            side: crate::side::Key::new(),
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
            sha256: crate::cache::sha256(bytes),
        })
    }

    /// Every `.wasm` file in `dir`, prepared ([`Self::prepare`]), in file
    /// name order (a missing folder has none).
    pub fn prepare_dir(&self, dir: &Path) -> Vec<(PathBuf, crate::engine::Result<Prepared>)> {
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
pub(crate) fn linker(engine: &wcmp::Engine) -> crate::engine::Result<Linker<State>> {
    let mut linker = Linker::new(engine);
    crate::bindings::FullPlugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| state)?;
    crate::wasi::add_to_linker(&mut linker)?;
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
pub(crate) struct Linked {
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
    pub fn start(self) -> crate::engine::Result<WasmPlugin> {
        let mut store = self.template.store();
        deadline(&mut store, ticks(self.template.limits.time));
        let instance = self.template.pre.instantiate(&mut store)?;
        self.started(store, instance)
    }

    /// Starts the plugin and asks it what it adds, for registering. On the
    /// web, instantiating may wait for the browser, and this fails then:
    /// [`Self::start_async`] waits for it.
    #[cfg(wcmp)]
    pub fn start(self) -> crate::engine::Result<WasmPlugin> {
        crate::engine::now(self.start_async())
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
    ) -> crate::engine::Result<WasmPlugin> {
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
            let seed = crate::lane::Seed {
                bytes: Arc::clone(&linked.bytes),
                name: self.template.name.clone(),
                id: self.id().to_owned(),
                limits: self.template.limits,
                jobs: self.template.jobs,
            };
            self.template.lane = Some(crate::lane::Lane::new(seed));
        }
        // Its formats and jobs get an instance of their own (`side.rs`).
        #[cfg(not(web_threads))]
        if side {
            let template = &self.template;
            let (name, limits, jobs) = (template.name.clone(), template.limits, template.jobs);
            let source = crate::side::Source {
                engine: linked.engine.clone(),
                linker: Rc::clone(&linked.linker),
                component: linked.component.clone(),
                state: Box::new(move || new_state(&name, limits, jobs)),
                marking: Marking::new(self.id(), linked.marks.clone()),
            };
            crate::side::start(&self.template.side, source).await;
        }
        self.started(store, instance)
    }

    /// The rest of starting, once instantiated: asks the plugin what it
    /// adds.
    fn started(
        self,
        mut store: Store<State>,
        instance: crate::engine::ComponentInstance,
    ) -> crate::engine::Result<WasmPlugin> {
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
            .ok_or_else(|| crate::engine::format_err!("the plugin doesn't export `about`"))?;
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
                        crate::engine::now(guest.$call(&mut store))?
                    }
                    None => Vec::new(),
                }
            };
        }
        deadline(&mut store, ticks.0);
        let name = crate::engine::now(about.call_name(&mut store))?;
        let menu_items = ask!(menus, call_menu_items);
        let panel_infos = ask!(panels, call_panels);
        let tool_infos = ask!(tools, call_tools);
        let tool_roles = ask!(roles, call_tool_roles)
            .into_iter()
            .map(|(tool, role)| (tool, crate::tool::role(role)))
            .collect();
        let menu_item_roles = ask!(roles, call_menu_item_roles)
            .into_iter()
            .map(|r| {
                (
                    r.id,
                    (
                        crate::tool::role(r.role),
                        crate::tool::icon(r.icon.as_deref()),
                    ),
                )
            })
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
            .map_err(|e| crate::engine::format_err!("can't start its thread: {e}"))?;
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
                answers: crate::answer::Answers::new(),
                left: RefCell::new(Vec::new()),
                owners,
                settings: RefCell::default(),
                saved: RefCell::default(),
                hears_events,
                takes_answers,
                redraws_marks,
                hook_asks: RefCell::default(),
                watching: RefCell::default(),
                after_jobs: crate::job::AfterJobs::new(),
                panel_titles: RefCell::default(),
                panel_colors: RefCell::default(),
            }),
        })
    }
}

/// The contract version in an import's or export's name, as
/// `gausswerk:plugin/host@0.2.0` has it; `None` for other packages' (WASI).
pub(crate) fn contract_version(name: &str) -> Option<&str> {
    let (_, version) = name.strip_prefix(crate::rights::PACKAGE)?.split_once('@')?;
    Some(version)
}

/// Whether a guest built for contract `version` can run in this host: the
/// same minor version (0.2), and a patch version no later than the host's.
/// (A later 0.2 guest may use what this host doesn't have yet, which
/// linking would refuse, with a less clear message.)
pub(crate) fn compatible(version: &str) -> bool {
    let parts = |v: &str| -> Option<(u32, u32, u32)> {
        let mut numbers = v.split('.').map(|n| n.parse().ok());
        Some((numbers.next()??, numbers.next()??, numbers.next()??))
    };
    match (parts(version), parts(WIT_VERSION)) {
        (Some((a, b, c)), Some((x, y, z))) => (a, b) == (x, y) && c <= z,
        _ => false,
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
