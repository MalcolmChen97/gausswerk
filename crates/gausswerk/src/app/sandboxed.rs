//! Sandboxed plugins (WebAssembly components, `gw-plugin-wasm`) and the
//! rights the user allows them. A plugin's rights come from what it imports
//! ([`Right`]), read before any of its code runs. One whose rights were all
//! allowed before loads without a question; any other (a new plugin, or an
//! update that asks for more) isn't started until the user allows it, in a
//! dialog at start-up or in the Plugins window, and is registered then. A
//! refusal is remembered until the plugin asks for other rights. What a
//! plugin says about itself in its manifest (its name, what it does, why
//! it wants each right) is shown with its rights; it explains them, but
//! grants nothing.
//!
//! The answers are kept with the UI state ([`Approvals`]) by the plugin's
//! id (its manifest's), with the SHA-256
//! of the file allowed. An id is only the plugin's word, so a plugin loads
//! without a question only as the very file the user allowed: an update,
//! or another file saying it's that plugin, is asked about again, with what
//! changed. Of two files with one id, the first (by file name) is the
//! plugin, and the other isn't loaded.
//!
//! A plugin is installed by copying it into the plugins folder (Help →
//! Plugins, or dropping a `.wasm` file on the window), after checking it
//! loads: it's then judged as at start-up. An update (the same id) goes
//! into the older one's file, and takes its place once it starts: the older
//! one runs until then (while the update waits for the user, say). Reload
//! (Help → Plugins) reads a plugin's file again and judges it as an update:
//! the same file is restarted at once, a changed one asked about first.
//! Removing one deletes its file, forgets what it was allowed and takes it
//! out of the app at once, as taking back its rights does (it's started
//! again from its file if allowed again).
//!
//! On the web (`web.rs`) the plugins folder is one in the site's storage in
//! the browser (its origin private file system), and reading it, compiling
//! a plugin and starting one wait for the browser: they're done in futures,
//! whose results the app takes each frame. What they lead to (judging a
//! plugin, the dialogs, where an install goes) is the same code as on the
//! desktop, where they're done at once.

mod ui;
#[cfg(target_arch = "wasm32")]
mod web;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use eframe::egui;
use gw_plugin_api::{Plugin, PluginKey, Registry};
use gw_plugin_wasm::{Manifest, PluginHost, Prepared, Right, WasmPlugin, why};

#[cfg(not(target_arch = "wasm32"))]
use super::plugins::BuiltIn;
use super::plugins::{Approval, Approvals};
use super::toasts::Notice;
use super::{GausswerkApp, panel_infos};

/// The keys of `rights`, as approvals keep them.
fn keys(rights: &BTreeSet<Right>) -> BTreeSet<String> {
    rights.iter().map(|r| r.key().to_owned()).collect()
}

/// What to do with a plugin at start-up.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    /// Every right it wants was allowed: start it.
    Load,
    /// Ask the user first.
    Ask,
    /// The user refused these very rights: leave it, without asking.
    Refused,
}

impl Approval {
    /// What to do with the file whose hash is `sha256`, which wants these
    /// rights. A refusal holds whatever the file, as long as it asks for
    /// the same rights: it's the safe side.
    fn verdict(&self, wanted: &BTreeSet<String>, sha256: &str) -> Verdict {
        if self.refused.as_ref() == Some(wanted) {
            Verdict::Refused
        } else if wanted.is_subset(&self.allowed) && self.sha256.as_deref() == Some(sha256) {
            Verdict::Load
        } else {
            Verdict::Ask
        }
    }

    /// What changed since the user allowed the plugin, if it's another
    /// file than they allowed (of `version`, if its manifest says).
    fn change(&self, sha256: &str, version: &str) -> Option<String> {
        let allowed = self.sha256.as_deref()?;
        if allowed == sha256 || self.allowed.is_empty() {
            return None;
        }
        Some(match self.version.as_deref() {
            Some(was) if was != version => {
                format!("Updated from {was} to {version} since you allowed it.")
            }
            // The same version in another file: a rebuild, or a file that
            // only says it's this plugin.
            _ => "Its file changed since you allowed it.".to_owned(),
        })
    }
}

/// A sandboxed plugin found at start-up.
struct Sandboxed {
    /// Its id, which its approval is kept by: its manifest's.
    id: String,
    file: String,
    /// The file's SHA-256.
    sha256: String,
    /// Its name when it last ran, or as its manifest says, or its file
    /// name.
    name: String,
    rights: BTreeSet<Right>,
    /// What it says about itself.
    manifest: Manifest,
    /// The rights allowed before (an update asking for more): the others
    /// are marked as new.
    allowed_before: BTreeSet<String>,
    /// What changed since it was allowed, if it's another file.
    change: Option<String>,
    state: State,
    /// The version it updates, still running as this key: taken out once
    /// this one starts, or when it's refused or removed (its file is this
    /// one's now, so it wouldn't be there at the next start).
    replaces: Option<PluginKey>,
}

enum State {
    /// Not started: the user hasn't decided.
    Waiting(Prepared),
    /// Not started: the user said no.
    Refused(Prepared),
    /// Allowed, and being started: at once on the desktop, and on the web
    /// once the browser has instantiated it.
    Starting,
    /// Running, registered as this key.
    Loaded(PluginKey),
    /// Not loaded: the user took back its rights while it ran. Allowed
    /// again, it's started from its file.
    Revoked,
    /// Allowed, but it failed to start: why.
    Failed(String),
    /// Not loaded: the plugin in this file has its id.
    Clash(String),
    /// Removed by the user: its file is gone, what it was allowed
    /// forgotten, and it isn't listed. (Kept in its place: decisions and
    /// the web's starts in flight name plugins by index.)
    Removed,
}

/// What the user decided about the plugin at an index of
/// [`SandboxedPlugins`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Decision {
    Allow(usize),
    /// For a plugin not loaded.
    Refuse(usize),
    /// For a loaded plugin: it's taken out of the app, and isn't loaded
    /// from the next start either.
    Revoke(usize),
    /// Its file is deleted, and what it was allowed forgotten.
    Remove(usize),
    /// Its file is read again and judged as an update
    /// ([`SandboxedPlugins::reloaded`]).
    Reload(usize),
}

/// A plugin started, for the app to register: the one at `index` of
/// [`SandboxedPlugins`], which notes the key it's registered as
/// ([`SandboxedPlugins::registered`]).
pub(super) struct Started {
    index: usize,
    pub(super) plugin: WasmPlugin,
}

/// What a decision leads to, for the app to do
/// ([`SandboxedPlugins::decided`]).
enum Decided {
    /// Start the plugin at this index: from what's prepared, or from its
    /// file if `None` (one whose rights were taken back while it ran).
    Start(usize, Option<Box<Prepared>>),
    /// Take the plugin registered as this key, named so, out of the app.
    Unload(PluginKey, String),
}

/// The sandboxed plugins found at start-up or installed since, loaded or
/// not.
#[derive(Default)]
pub(super) struct SandboxedPlugins {
    plugins: Vec<Sandboxed>,
    /// The ids of the plugins built into the app, compiled in
    /// ([`Self::reserve`]) or sandboxed ([`super::plugins::BuiltIn`]): a
    /// plugin found or installed with one of them isn't loaded, as it would
    /// have the other's settings and data.
    built_in: BTreeSet<String>,
    /// The start-up dialog is shown: until no plugin waits for a decision,
    /// or the user puts it off.
    asking: bool,
    /// The folder plugins are found in and installed to, if the app knows
    /// one.
    #[cfg(not(target_arch = "wasm32"))]
    dir: Option<PathBuf>,
    /// What prepares them: made at start-up if there are plugins, else
    /// when the first is installed. Shared with the futures preparing
    /// plugins on the web.
    host: Option<Rc<PluginHost>>,
    /// The web's futures and what they came to.
    #[cfg(target_arch = "wasm32")]
    web: web::Web,
}

/// What installing a plugin came to.
pub(super) enum Installed {
    /// Allowed before as this very file: started, for the app to register.
    /// (Boxed, as it's much bigger than the others.)
    Started(Box<Started>),
    /// Waiting for the user to allow it: the dialog asks. Its name.
    Waiting(String),
    /// The user didn't allow these rights before: Help → Plugins still can.
    Refused(String),
    /// The same file was there already.
    Already(String),
}

/// Where a plugin being installed goes ([`SandboxedPlugins::target`]).
enum Target {
    /// That very file is installed already: the plugin's name.
    Already(String),
    /// Into the plugins folder as `file`: an update of the plugin at
    /// `older` (into its file), if there's one.
    File { file: String, older: Option<usize> },
}

/// What a plugin installed comes to once its file is kept
/// ([`SandboxedPlugins::installed`]).
enum Installing {
    Done(Installed),
    /// Allowed before as this very file: to start, at this index. (Boxed,
    /// as it's much bigger than the other.)
    Start(usize, Box<Prepared>),
}

/// The plugins folder: `GAUSSWERK_PLUGIN_DIR`, or else `plugins` next to
/// the executable. On macOS, `~/Library/Application Support/Gausswerk/plugins`:
/// the executable is inside the app's bundle, whose signature covers what's
/// in it, so a plugin installed next to it would break the signature.
#[cfg(not(target_arch = "wasm32"))]
fn plugin_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("GAUSSWERK_PLUGIN_DIR") {
        return Some(PathBuf::from(dir));
    }
    if cfg!(target_os = "macos") {
        let home = std::env::home_dir()?;
        return Some(home.join("Library/Application Support/Gausswerk/plugins"));
    }
    Some(std::env::current_exe().ok()?.with_file_name("plugins"))
}

/// A host for plugins. On the desktop it keeps their compiled code in
/// `plugin-cache` in the app's folder on this machine (`crate::local_dir`),
/// so each is compiled once; browsers compile them fast enough.
fn new_host() -> Option<PluginHost> {
    let host = match PluginHost::new(Default::default()) {
        Ok(host) => host,
        Err(e) => {
            log::error!("can't run sandboxed plugins: {}", why(&e));
            return None;
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let host = match crate::local_dir() {
        Some(cache) => host.with_cache(cache.join("plugin-cache")),
        None => host,
    };
    // Calls can't be stopped there: one that never returns leaves its mark.
    #[cfg(target_arch = "wasm32")]
    let host = host.with_call_marks(Rc::new(web::LocalMarks));
    Some(host)
}

/// Whether `path` is a plugin's file, by its name.
pub(super) fn is_plugin(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wasm"))
}

/// Why the file named `name` can't be installed, if it isn't a plugin's.
fn not_a_plugin(name: &str) -> Option<String> {
    (!is_plugin(Path::new(name))).then(|| format!("{name} isn't a plugin: they're .wasm files."))
}

/// Why a file named `name` isn't a plugin the app can load: `error`.
fn cant_load(name: &str, error: &gw_plugin_wasm::Error) -> String {
    format!("{name} isn't a plugin the app can load: {}", why(error))
}

/// The id a plugin's approval is kept by: its manifest's.
fn id_of(prepared: &Prepared) -> String {
    prepared.id().to_owned()
}

/// What a plugin found or installed with a built-in plugin's id is told
/// apart by, where it would be told the other file's name.
const BUILT_IN: &str = "a plugin built into the app";

/// The path the built-in plugin `file` is prepared as. There's no such
/// file: the name keeps its compiled code, cached by file stem, apart from
/// a plugins-folder file of the same name.
fn built_in_path(file: &str) -> PathBuf {
    PathBuf::from(format!("built-in-{file}"))
}

/// Logs that the built-in plugin `file` couldn't `what` (load, start):
/// a fault of the build, not of anything the user did.
fn built_in_failed(file: &str, what: &str, why: &str) {
    log::error!("the built-in plugin {file} couldn't {what}: {why}");
}

#[cfg(not(target_arch = "wasm32"))]
impl SandboxedPlugins {
    /// Starts the plugins `built_in` and loads the WebAssembly components
    /// in the plugins folder (see `plugin_dir`): see [`Self::load`].
    pub(super) fn load_from_folder(
        built_in: &[BuiltIn],
        registry: &mut Registry,
        approvals: &mut Approvals,
    ) -> Self {
        let dir = plugin_dir();
        // A host only once there are plugins to run: it's made when the
        // first is installed otherwise.
        let any = !built_in.is_empty() || dir.as_ref().is_some_and(|d| d.is_dir());
        match any.then(new_host).flatten() {
            Some(host) => Self::load(host, built_in, dir, registry, approvals),
            None => {
                let mut plugins = Self {
                    dir,
                    ..Self::default()
                };
                plugins.reserve(registry);
                plugins
            }
        }
    }

    /// Starts and registers the plugins `built_in`, whatever their rights,
    /// then prepares each component in `dir`: starts and registers those
    /// whose rights were all allowed (as `approvals` say), and keeps the
    /// others for the user to decide on. One that fails to load is skipped
    /// (and logged). Plugins installed later go to `dir` too.
    pub(super) fn load(
        host: PluginHost,
        built_in: &[BuiltIn],
        dir: Option<PathBuf>,
        registry: &mut Registry,
        approvals: &mut Approvals,
    ) -> Self {
        let host = Rc::new(host);
        let mut plugins = Self {
            dir: dir.clone(),
            host: Some(Rc::clone(&host)),
            ..Self::default()
        };
        plugins.reserve(registry);
        for built_in in built_in {
            let path = built_in_path(built_in.file);
            let prepared = host.prepare_bytes(&path, built_in.bytes);
            let Some(prepared) = plugins.add_built_in(built_in.file, prepared.map_err(|e| why(&e)))
            else {
                continue;
            };
            match prepared.start() {
                Ok(started) => {
                    registry.register(started);
                }
                Err(e) => built_in_failed(built_in.file, "start", &why(&e)),
            }
        }
        let Some(dir) = dir else {
            return plugins;
        };
        let found = (host.prepare_dir(&dir).into_iter())
            .map(|(path, prepared)| (path.display().to_string(), prepared.map_err(|e| why(&e))))
            .collect();
        for (i, prepared) in plugins.add_found(found, approvals) {
            if let Ok(started) = plugins.start(i, prepared) {
                let key = registry.register(started.plugin);
                plugins.registered(i, key);
            }
        }
        plugins
    }

    /// Starts the plugin at `i`, which `prepared` holds: see
    /// [`Self::started`].
    fn start(&mut self, i: usize, prepared: Prepared) -> Result<Started, String> {
        let started = prepared.start().map_err(|e| why(&e));
        self.started(i, started)
    }

    /// Starts the plugin at `i` that a decision allowed
    /// ([`Decided::Start`]): from `prepared`, or else from its file.
    fn start_decided(
        &mut self,
        i: usize,
        prepared: Option<Box<Prepared>>,
    ) -> Result<Started, String> {
        let prepared = match prepared {
            Some(prepared) => *prepared,
            None => self.reread(i).inspect_err(|why| {
                self.plugins[i].state = State::Failed(why.clone());
            })?,
        };
        self.start(i, prepared)
    }

    /// The plugin at `i` prepared again from its file, if that's still the
    /// file allowed ([`same_file`]).
    fn reread(&mut self, i: usize) -> Result<Prepared, String> {
        let host = self.host()?;
        let dir = self.dir.as_ref().ok_or("The app has no plugins folder.")?;
        let plugin = &self.plugins[i];
        let prepared = host.prepare(&dir.join(&plugin.file)).map_err(|e| why(&e))?;
        same_file(&plugin.sha256, prepared)
    }

    /// Where plugins are installed to, and what installing one does, for
    /// the Plugins window.
    fn place(&self) -> Option<(String, &'static str)> {
        let dir = self.dir.as_ref()?;
        Some((
            format!("Plugins folder: {}", dir.display()),
            "Copies a sandboxed plugin (a .wasm file) into the plugins folder. Dropping one on \
             the window does too.",
        ))
    }

    /// Installs the plugin in the file at `source` into the plugins folder:
    /// checked first (compiled, its manifest read), then copied there and
    /// judged as at start-up (see [`Self::target`] for where it goes).
    pub(super) fn install(
        &mut self,
        source: &Path,
        approvals: &mut Approvals,
    ) -> Result<Installed, String> {
        let name = source.file_name().unwrap_or_default().to_string_lossy();
        if let Some(why) = not_a_plugin(&name) {
            return Err(why);
        }
        let dir = self.dir.clone().ok_or("The app has no plugins folder.")?;
        let host = self.host()?;
        let bytes = std::fs::read(source).map_err(|e| format!("Couldn't read {name}: {e}"))?;
        let check = |file: &str| {
            (host.prepare_bytes(&dir.join(file), &bytes)).map_err(|e| cant_load(&name, &e))
        };
        let prepared = check(&name)?;
        let (file, older) = match self.target(&name, &prepared)? {
            Target::Already(name) => return Ok(Installed::Already(name)),
            Target::File { file, older } => (file, older),
        };
        // Prepared again as the file it goes to, which keeps its compiled
        // code under that file's name.
        let prepared = if file == name {
            prepared
        } else {
            check(&file)?
        };
        let path = prepared.path().to_owned();
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, &bytes))
            .map_err(|e| format!("Couldn't copy {name} to {}: {e}", dir.display()))?;
        log::info!("installed {}", path.display());
        let installing = self.installed(prepared, older, approvals);
        self.finish(installing)
    }

    /// Reads the file of the plugin at `i` again ([`Self::reloaded`]):
    /// started at once if it's the file allowed, else judged as an update.
    pub(super) fn reload(
        &mut self,
        i: usize,
        approvals: &mut Approvals,
    ) -> Result<Installed, String> {
        let host = self.host()?;
        let dir = self.dir.as_ref().ok_or("The app has no plugins folder.")?;
        let file = &self.plugins.get(i).ok_or("It's gone.")?.file;
        let prepared = host
            .prepare(&dir.join(file))
            .map_err(|e| cant_load(file, &e))?;
        let installing = self.reloaded(i, prepared, approvals)?;
        self.finish(installing)
    }

    /// Starts what `installing` says to start, if anything: what
    /// installing (or reloading) a plugin came to.
    fn finish(&mut self, installing: Installing) -> Result<Installed, String> {
        match installing {
            Installing::Done(installed) => Ok(installed),
            Installing::Start(i, prepared) => match self.start(i, *prepared) {
                Ok(plugin) => Ok(Installed::Started(Box::new(plugin))),
                Err(why) => Err(couldnt_start(&self.plugins[i].name, &why)),
            },
        }
    }

    /// Removes the plugin at `i`: its file is deleted from the plugins
    /// folder (and its compiled code from the cache), then
    /// [`Self::removed`]. Returns its name and the key it's registered as
    /// if it runs, or why it couldn't be removed; `None` if it was
    /// already.
    pub(super) fn remove(
        &mut self,
        i: usize,
        approvals: &mut Approvals,
    ) -> Option<Result<(String, Option<PluginKey>), String>> {
        let file = self.removable(i)?;
        let path = self.dir.as_ref()?.join(file);
        match std::fs::remove_file(&path) {
            Ok(()) => log::info!("removed {}", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Some(Err(format!("Couldn't remove {}: {e}", path.display()))),
        }
        if let Some(host) = &self.host {
            host.forget(&path);
        }
        self.removed(i, approvals).map(Ok)
    }
}

/// `prepared`, if it's the very file allowed, whose SHA-256 is `sha256`:
/// another would run with the rights given to this one.
fn same_file(sha256: &str, prepared: Prepared) -> Result<Prepared, String> {
    if prepared.sha256() == sha256 {
        Ok(prepared)
    } else {
        Err("Its file changed since it was allowed.".into())
    }
}

/// Why the plugin `name` can't be updated or reloaded yet.
fn still_starting(name: &str) -> String {
    format!("The plugin {name} is still starting: try again once it has.")
}

/// Why the plugin `name` couldn't start, installed.
fn couldnt_start(name: &str, why: &str) -> String {
    format!("The plugin {name} couldn't start: {why}")
}

impl SandboxedPlugins {
    /// The host, made now if there's none yet.
    fn host(&mut self) -> Result<Rc<PluginHost>, String> {
        if self.host.is_none() {
            self.host = new_host().map(Rc::new);
        }
        (self.host.clone()).ok_or_else(|| "Sandboxed plugins can't run here: see the log.".into())
    }

    /// Keeps the ids of the plugins in `registry`, those compiled into the
    /// app, from the plugins found and installed.
    fn reserve(&mut self, registry: &Registry) {
        self.built_in
            .extend(registry.plugins().map(|p| p.id.to_owned()));
    }

    /// Notes the built-in plugin `file`, prepared (or why not): its id is
    /// kept from the plugins found and installed. Returns it, to start.
    fn add_built_in(&mut self, file: &str, prepared: Result<Prepared, String>) -> Option<Prepared> {
        match prepared {
            Ok(prepared) => {
                self.built_in.insert(id_of(&prepared));
                Some(prepared)
            }
            Err(why) => {
                built_in_failed(file, "load", &why);
                None
            }
        }
    }

    /// Adds the plugins `found` at start-up (each file's name, and the
    /// plugin in it prepared, or why not), in file name order, judged as
    /// `approvals` say: those whose rights were all allowed for this very
    /// file are returned, with their indices, to start. One that failed to
    /// load is skipped (and logged).
    fn add_found(
        &mut self,
        found: Vec<(String, Result<Prepared, String>)>,
        approvals: &Approvals,
    ) -> Vec<(usize, Prepared)> {
        let mut start = Vec::new();
        // Each id's file, the first with it; a built-in plugin's before any.
        let mut files: BTreeMap<String, String> = (self.built_in.iter())
            .map(|id| (id.clone(), BUILT_IN.to_owned()))
            .collect();
        for (path, prepared) in found {
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(why) => {
                    log::warn!("couldn't load {path}: {why}");
                    continue;
                }
            };
            let file = prepared.file_name();
            let first = files
                .entry(id_of(&prepared))
                .or_insert_with(|| file.to_owned());
            if first != file {
                log::warn!("not loading {file}: {first} has its id");
                // Its name from its manifest or file, not the approval's:
                // that's the other plugin's.
                let mut plugin = Sandboxed::new(&prepared, &Approval::default());
                plugin.state = State::Clash(first.clone());
                self.plugins.push(plugin);
                continue;
            }
            let (plugin, prepared) = Self::judge(prepared, approvals);
            if let Some(prepared) = prepared {
                start.push((self.plugins.len(), prepared));
            }
            self.plugins.push(plugin);
        }
        self.asking |= self.any_waiting();
        start
    }

    /// The plugin in `prepared`, judged as `approvals` say: to start (and
    /// returned, for starting) if every right it wants was allowed for this
    /// very file, else waiting or refused.
    fn judge(prepared: Prepared, approvals: &Approvals) -> (Sandboxed, Option<Prepared>) {
        let approval = approvals
            .get(&id_of(&prepared))
            .cloned()
            .unwrap_or_default();
        let mut plugin = Sandboxed::new(&prepared, &approval);
        let mut start = None;
        plugin.state = match approval.verdict(&keys(prepared.rights()), &plugin.sha256) {
            Verdict::Load => {
                start = Some(prepared);
                State::Starting
            }
            Verdict::Ask => State::Waiting(prepared),
            Verdict::Refused => State::Refused(prepared),
        };
        (plugin, start)
    }

    /// Notes how starting the plugin at `i` went: why not, if it didn't.
    /// Returns it, for registering ([`Self::registered`] notes it loaded).
    fn started(
        &mut self,
        i: usize,
        started: Result<WasmPlugin, String>,
    ) -> Result<Started, String> {
        let plugin = &mut self.plugins[i];
        match started {
            Ok(started) => {
                log::info!(
                    "loaded {} ({})",
                    started.path().display(),
                    if started.cached() {
                        "cache"
                    } else {
                        "compiled"
                    }
                );
                Ok(Started {
                    index: i,
                    plugin: started,
                })
            }
            Err(why) => {
                log::warn!("couldn't start {}: {why}", plugin.file);
                plugin.state = State::Failed(why.clone());
                Err(why)
            }
        }
    }

    /// Notes that the plugin at `i` started and is registered as `key`.
    fn registered(&mut self, i: usize, key: PluginKey) {
        if let Some(plugin) = self.plugins.get_mut(i) {
            plugin.state = State::Loaded(key);
        }
    }

    /// Where the plugin in `prepared`, from a file named `name`, is
    /// installed to. An update of a plugin there (the same id) goes into
    /// its file. A file of the same name holding another plugin is left
    /// alone.
    fn target(&self, name: &str, prepared: &Prepared) -> Result<Target, String> {
        let id = id_of(prepared);
        if self.built_in.contains(&id) {
            return Err(format!(
                "{name} can't be installed: it has the id of {BUILT_IN} ({id})."
            ));
        }
        // Those removed are gone, files and all.
        let here = |p: &&Sandboxed| !matches!(p.state, State::Removed);
        let older = (self.plugins.iter())
            .position(|p| here(&p) && p.id == id && !matches!(p.state, State::Clash(_)));
        if let Some(i) = older {
            let older = &self.plugins[i];
            if older.sha256 == prepared.sha256() {
                return Ok(Target::Already(older.name.clone()));
            }
            if matches!(older.state, State::Starting) {
                return Err(still_starting(&older.name));
            }
            return Ok(Target::File {
                file: older.file.clone(),
                older: Some(i),
            });
        }
        if self.plugins.iter().filter(here).any(|p| p.file == name) {
            return Err(format!(
                "Another plugin is installed as {name}: rename the file to install this one."
            ));
        }
        Ok(Target::File {
            file: name.to_owned(),
            older: None,
        })
    }

    /// The rest of installing the plugin in `prepared`, once its file is
    /// kept: judged as at start-up, in the place of the plugin at `older`
    /// it updates, if any, which keeps running until this one starts
    /// ([`Self::replaced`]). (Not one being started: [`Self::target`]
    /// and [`Self::reloaded`] turn that down.)
    fn installed(
        &mut self,
        prepared: Prepared,
        older: Option<usize>,
        approvals: &Approvals,
    ) -> Installing {
        let (mut plugin, prepared) = Self::judge(prepared, approvals);
        let i = match older {
            Some(i) => {
                plugin.replaces = self.plugins[i].running();
                self.plugins[i] = plugin;
                i
            }
            None => {
                self.plugins.push(plugin);
                self.plugins.len() - 1
            }
        };
        if let Some(prepared) = prepared {
            return Installing::Start(i, Box::new(prepared));
        }
        let name = self.plugins[i].name.clone();
        Installing::Done(match self.plugins[i].state {
            State::Refused(_) => Installed::Refused(name),
            _ => {
                self.asking = true;
                Installed::Waiting(name)
            }
        })
    }

    /// The plugin at `i` read again from its file, `prepared`, judged as
    /// an update of itself ([`Self::installed`]): the file allowed starts
    /// at once (in place of the one running, if it is), a changed one is
    /// asked about first.
    fn reloaded(
        &mut self,
        i: usize,
        prepared: Prepared,
        approvals: &Approvals,
    ) -> Result<Installing, String> {
        let plugin = self.plugins.get(i).ok_or("It's gone.")?;
        match plugin.state {
            State::Starting => return Err(still_starting(&plugin.name)),
            State::Removed => return Err(format!("{} was removed.", plugin.name)),
            State::Clash(_) => return Err(format!("{} isn't loaded.", plugin.name)),
            _ => {}
        }
        if prepared.id() != plugin.id {
            return Err(format!(
                "{} holds another plugin now ({}): install that one to load it.",
                plugin.file,
                prepared.id()
            ));
        }
        Ok(self.installed(prepared, Some(i), approvals))
    }

    /// The key of the version the plugin at `i` replaces, which the app
    /// takes out as this one is registered.
    fn replaced(&mut self, i: usize) -> Option<PluginKey> {
        self.plugins.get_mut(i)?.replaces.take()
    }

    /// The plugins waiting for a decision, with their indices.
    fn waiting(&self) -> impl Iterator<Item = (usize, &Sandboxed)> {
        let waiting = |p: &&Sandboxed| matches!(p.state, State::Waiting(_));
        self.plugins
            .iter()
            .enumerate()
            .filter(move |(_, p)| waiting(p))
    }

    fn any_waiting(&self) -> bool {
        self.waiting().next().is_some()
    }

    /// The file of the plugin at `i`, if it can be removed (it wasn't
    /// already).
    fn removable(&self, i: usize) -> Option<&str> {
        let plugin = self.plugins.get(i)?;
        (!matches!(plugin.state, State::Removed)).then_some(plugin.file.as_str())
    }

    /// Notes that the plugin at `i` was removed, once its file is (or is
    /// being) deleted: what it was allowed is forgotten, so a plugin
    /// installed again is asked about as a new one. Returns its name and
    /// the key it's registered as if it runs, for the app to take it out;
    /// `None` if it was removed already. (One being started on the web
    /// wasn't yet: what that comes to is dropped.)
    fn removed(
        &mut self,
        i: usize,
        approvals: &mut Approvals,
    ) -> Option<(String, Option<PluginKey>)> {
        self.removable(i)?;
        let plugin = &mut self.plugins[i];
        let key = plugin.running();
        // A plugin left out for another's id has no approval of its own.
        if !matches!(plugin.state, State::Clash(_)) {
            approvals.remove(&plugin.id);
        }
        plugin.state = State::Removed;
        let name = plugin.name.clone();
        self.asking &= self.any_waiting();
        Some((name, key))
    }

    /// Acts on `decision`, keeping it in `approvals`: returns what the app
    /// does about it, if anything.
    fn decided(&mut self, decision: Decision, approvals: &mut Approvals) -> Option<Decided> {
        // Removing deletes a file and reloading reads one, which the
        // platform's code does: they don't come here (and would change
        // nothing).
        let (Decision::Allow(i)
        | Decision::Refuse(i)
        | Decision::Revoke(i)
        | Decision::Remove(i)
        | Decision::Reload(i)) = decision;
        let plugin = self.plugins.get_mut(i)?;
        let id = plugin.id.clone();
        let wanted = keys(&plugin.rights);
        // Allowing it allows this very file.
        let allow = |approval: &mut Approval, plugin: &mut Sandboxed| {
            approval.allowed = wanted.clone();
            approval.refused = None;
            approval.sha256 = Some(plugin.sha256.clone());
            approval.version = Some(plugin.manifest.version.clone());
            plugin.change = None;
        };
        let mut outcome = None;
        // Takes the state out (leaving `Starting`) so a `Prepared` can be
        // moved out of it; each arm puts back what it should be.
        plugin.state = match (
            decision,
            std::mem::replace(&mut plugin.state, State::Starting),
        ) {
            (Decision::Allow(_), State::Waiting(prepared) | State::Refused(prepared)) => {
                allow(approvals.entry(id).or_default(), plugin);
                outcome = Some(Decided::Start(i, Some(Box::new(prepared))));
                State::Starting
            }
            (Decision::Allow(_), State::Revoked) => {
                allow(approvals.entry(id).or_default(), plugin);
                outcome = Some(Decided::Start(i, None));
                State::Starting
            }
            (Decision::Refuse(_), State::Waiting(prepared)) => {
                // What was allowed before stays (with its file): an update
                // refused, then undone, loads again as before.
                approvals.entry(id).or_default().refused = Some(wanted);
                // The version it updates goes: its file is this one's.
                outcome =
                    (plugin.replaces.take()).map(|key| Decided::Unload(key, plugin.name.clone()));
                State::Refused(prepared)
            }
            (Decision::Revoke(_), State::Loaded(key)) => {
                let approval = approvals.entry(id).or_default();
                approval.allowed.clear();
                approval.refused = Some(wanted);
                outcome = Some(Decided::Unload(key, plugin.name.clone()));
                State::Revoked
            }
            // A decision that doesn't fit the state (a click on a list
            // drawn before the state changed) changes nothing.
            (_, state) => state,
        };
        self.asking &= self.any_waiting();
        outcome
    }
}

impl Sandboxed {
    /// The plugin in `prepared`, as `approval` (kept by its id) has it, not
    /// yet judged (said to be starting).
    fn new(prepared: &Prepared, approval: &Approval) -> Self {
        let file = prepared.file_name().to_owned();
        let manifest = prepared.manifest().clone();
        let sha256 = prepared.sha256().to_owned();
        Sandboxed {
            name: manifest.name.clone(),
            change: approval.change(&sha256, &manifest.version),
            id: id_of(prepared),
            file,
            sha256,
            rights: prepared.rights().clone(),
            manifest,
            allowed_before: approval.allowed.clone(),
            state: State::Starting,
            replaces: None,
        }
    }

    /// The key it runs as: its own if it's loaded, else the version's it
    /// updates, if that still runs.
    fn running(&self) -> Option<PluginKey> {
        match self.state {
            State::Loaded(key) => Some(key),
            _ => self.replaces,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl GausswerkApp {
    /// Asks for a plugin's file, and installs it.
    pub(super) fn install_plugin_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Install plugin")
            .add_filter("Sandboxed plugin", &["wasm"])
            .pick_file();
        if let Some(path) = picked {
            self.install_plugin(&path);
        }
    }

    /// Installs the plugin in the file at `path` (see
    /// [`SandboxedPlugins::install`]), registering it now if it was allowed
    /// before, or saying why not.
    pub(super) fn install_plugin(&mut self, path: &Path) {
        let installed = self
            .plugins
            .sandboxed
            .install(path, &mut self.plugins.approvals);
        self.report_installed(installed);
    }

    /// Installs the plugins dropped on the window (`.wasm` files), leaving
    /// the other files dropped to the loader.
    pub(super) fn install_dropped_plugins(&mut self, ctx: &egui::Context) {
        let plugins = ctx.input_mut(|i| take_plugins(&mut i.raw.dropped_files));
        for file in plugins {
            self.install_plugin(file.path());
        }
    }

    /// Acts on what the user decided about a sandboxed plugin: one allowed
    /// is registered now, one removed or no longer allowed taken out.
    pub(super) fn decide_plugin(&mut self, decision: Decision) {
        let (plugins, approvals) = (&mut self.plugins.sandboxed, &mut self.plugins.approvals);
        if let Decision::Remove(i) = decision {
            match plugins.remove(i, approvals) {
                Some(Ok((name, key))) => self.report_removed(&name, key),
                Some(Err(why)) => self.notify(Notice::Error, why),
                None => {}
            }
            return;
        }
        if let Decision::Reload(i) = decision {
            let reloaded = plugins.reload(i, approvals);
            self.report_reloaded(reloaded);
            return;
        }
        match plugins.decided(decision, approvals) {
            Some(Decided::Start(i, prepared)) => {
                let started = plugins.start_decided(i, prepared);
                self.report_started(started);
            }
            Some(Decided::Unload(key, name)) => self.report_revoked(key, &name),
            None => {}
        }
    }
}

impl GausswerkApp {
    /// The dialog asking about new plugins' rights, and what follows.
    pub(super) fn plugin_rights_ui(&mut self, ctx: &egui::Context) {
        if let Some(decision) = self.plugins.sandboxed.prompt_ui(ctx) {
            self.decide_plugin(decision);
        }
    }

    /// Says what installing a plugin came to, registering it if it started.
    fn report_installed(&mut self, installed: Result<Installed, String>) {
        match installed {
            Ok(Installed::Started(started)) => {
                self.say(format!(
                    "Installed and loaded the plugin {}.",
                    started.plugin.name()
                ));
                self.register_sandboxed(*started);
            }
            Ok(Installed::Waiting(name)) => {
                self.say(format!(
                    "Installed the plugin {name}: it loads once you allow it."
                ));
            }
            Ok(Installed::Refused(name)) => self.notify(
                Notice::Info,
                format!(
                    "Installed the plugin {name}, which you didn't allow before: Help → \
                     Plugins can allow it."
                ),
            ),
            Ok(Installed::Already(name)) => {
                self.say(format!("The plugin {name} is installed already."));
            }
            Err(why) => self.notify(Notice::Error, why),
        }
    }

    /// Says what reloading a plugin came to, registering it if it started.
    fn report_reloaded(&mut self, reloaded: Result<Installed, String>) {
        match reloaded {
            Ok(Installed::Started(started)) => {
                self.say(format!("Reloaded the plugin {}.", started.plugin.name()));
                self.register_sandboxed(*started);
            }
            Ok(Installed::Waiting(name)) => self.say(format!(
                "The plugin {name}'s file changed: it's reloaded once you allow it."
            )),
            Ok(Installed::Refused(name)) => self.notify(
                Notice::Info,
                format!(
                    "Reread the plugin {name}, which you didn't allow: Help → Plugins can \
                     allow it."
                ),
            ),
            Ok(Installed::Already(name)) => self.say(format!("Reloaded the plugin {name}.")),
            Err(why) => self.notify(Notice::Error, format!("Couldn't reload the plugin: {why}")),
        }
    }

    /// Says that the plugin `name` was removed, taking it out of the app
    /// if it runs, registered as `key`.
    fn report_removed(&mut self, name: &str, key: Option<PluginKey>) {
        if let Some(key) = key {
            self.forget_plugin(key);
        }
        self.say(format!("Removed the plugin {name}."));
    }

    /// Takes the plugin `name`, registered as `key`, out of the app: the
    /// user took back its rights.
    fn report_revoked(&mut self, key: PluginKey, name: &str) {
        self.forget_plugin(key);
        self.say(format!(
            "Stopped the plugin {name}: it's no longer allowed."
        ));
    }

    /// Says how starting a plugin the user allowed went, registering it if
    /// it started.
    fn report_started(&mut self, started: Result<Started, String>) {
        match started {
            Ok(started) => {
                self.say(format!("Loaded the plugin {}.", started.plugin.name()));
                self.register_sandboxed(started);
            }
            Err(why) => self.notify(Notice::Error, format!("The plugin couldn't start: {why}")),
        }
    }

    /// Registers `plugin` after start-up: its tools, menu items and
    /// formats join the others (lists the app reads every frame, but for
    /// the loader's formats), its first page opens in the context area (its
    /// sections show with the others, its commands open when asked for),
    /// and its settings from an earlier session are handed back.
    fn register_late(&mut self, plugin: WasmPlugin) -> PluginKey {
        let before = panel_infos(&mut self.registry).len();
        let key = self.registry.register(plugin);
        self.registry
            .load_last_plugin_settings(&self.plugins.settings);
        self.loader
            .set_formats(crate::loader::Formats::of(&self.registry));
        let panels = panel_infos(&mut self.registry);
        if let Some(page) = panels[before..].iter().find(|p| p.is_page()) {
            self.show_panel(&page.id.clone());
        }
        key
    }

    /// Registers the sandboxed plugin `started` ([`Self::register_late`]),
    /// noting the key it's registered as, in place of the version it
    /// updates, if that runs.
    fn register_sandboxed(&mut self, started: Started) {
        let older = self.plugins.sandboxed.replaced(started.index);
        let active = older.and_then(|older| self.forget_plugin(older));
        let key = self.register_late(started.plugin);
        self.plugins.sandboxed.registered(started.index, key);
        // Its tool stays active in the new version, as long as it has it.
        if let Some(i) = active.and_then(|id| self.registry.tool_with_id(&id)) {
            self.set_tool(Some(i));
        }
    }
}

/// Takes the plugins (`.wasm` files) out of `dropped`.
fn take_plugins(dropped: &mut Vec<egui::DroppedFileHandle>) -> Vec<egui::DroppedFileHandle> {
    let (plugins, others) = std::mem::take(dropped)
        .into_iter()
        .partition::<Vec<_>, _>(|file| is_plugin(file.path()));
    *dropped = others;
    plugins
}

/// Without a GPU: the app's own steps (registering late) are left out, and
/// the dialog and list are drawn by themselves.
#[cfg(test)]
mod tests;
