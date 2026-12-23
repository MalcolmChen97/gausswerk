//! Sandboxed plugins on the web. They're kept in a `plugins` folder of the
//! site's origin private file system (OPFS: storage the browser keeps for
//! the site, which the user can't see as files, and clears with the site's
//! data), the web's plugins folder. Reading it, compiling a plugin and
//! starting one wait for the browser, so each is done in a future
//! (`spawn_local`), which sends what it came to ([`Event`]) back to the app,
//! wakes it, and is acted on in the next frame ([`GausswerkApp::receive_sandboxed`])
//! by the same code as on the desktop.
//!
//! In the single-threaded build a plugin's calls run on the page's thread,
//! where they can't be stopped, so the host marks each while it runs, in
//! the site's localStorage ([`LocalMarks`]): one that never returns hangs
//! the page, which the user closes, and its mark is still there at the next
//! start, which switches that plugin off (its rights taken back, as if the
//! user had). In the threaded build they run on workers, which can't hang
//! the page, and none is marked. `?safe` in the address starts without
//! plugins, for when that isn't enough.

use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_plugin_wasm::{CallMarks, PluginHost, Prepared, WasmPlugin, why};
use wasm_bindgen_futures::spawn_local;

use super::super::GausswerkApp;
use super::super::plugins::BuiltIn;
use super::super::toasts::Notice;
use super::handling::take_plugins;
use super::{
    Decided, Installed, Installing, SandboxedPlugins, State, Target, built_in_failed,
    built_in_path, cant_load, couldnt_start, keys, new_host, not_a_plugin,
};

/// What a future came to, for the app to act on.
pub(super) enum Event {
    /// The plugins built into the app and those kept, prepared at start-up
    /// (each file's name, and the plugin in it or why not), with the host
    /// that prepared them (none if there were none).
    Found {
        host: Option<Rc<PluginHost>>,
        built_in: Vec<(&'static str, Result<Prepared, String>)>,
        kept: Vec<(String, Result<Prepared, String>)>,
    },
    /// Starting the built-in plugin in this file came to this.
    BuiltInStarted {
        file: &'static str,
        started: Result<WasmPlugin, String>,
    },
    /// A file to install, picked or dropped: its name and bytes, and the
    /// plugin in it, prepared, or why it can't be installed.
    Picked {
        name: String,
        bytes: Vec<u8>,
        prepared: Result<Prepared, String>,
    },
    /// The plugin at this index read again from storage, prepared, or why
    /// not (Reload).
    Reread {
        index: usize,
        prepared: Result<Prepared, String>,
    },
    /// Starting the plugin at this index came to this.
    Started {
        index: usize,
        started: Result<WasmPlugin, String>,
        cause: Cause,
    },
    /// Something the user should hear of went wrong.
    Failed(String),
    /// Something the user should know.
    Info(String),
}

/// Why a plugin was started: what the app says when it has.
#[derive(Clone, Copy)]
pub(super) enum Cause {
    /// It was allowed before: nothing, as on the desktop.
    AtStartUp,
    /// The user just allowed it.
    Allowed,
    /// It was just installed (and allowed before as this very file).
    Installed,
    /// The user reloaded it (the file allowed).
    Reloaded,
}

/// The futures' channel, and the context they wake.
pub(super) struct Web {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,
    /// The plugins kept are still being read: plugins picked meanwhile
    /// wait, to be installed knowing those.
    reading: bool,
    /// The events waiting for that.
    later: Vec<Event>,
    /// The plugins whose call never returned when the page was last open:
    /// switched off once they're found.
    interrupted: Vec<String>,
    /// Started without the plugins kept (`?safe`).
    safe: bool,
}

impl Default for Web {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            ctx: egui::Context::default(),
            reading: false,
            later: Vec::new(),
            interrupted: Vec::new(),
            safe: false,
        }
    }
}

/// Sends a future's [`Event`] to the app, and wakes it.
#[derive(Clone)]
struct Reply {
    tx: Sender<Event>,
    ctx: egui::Context,
}

impl Reply {
    fn send(&self, event: Event) {
        // The app is gone if this fails: there's nothing to tell.
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

/// The plugin in the file `name`, `bytes`, prepared for installing.
async fn prepare(host: &PluginHost, name: &str, bytes: &[u8]) -> Result<Prepared, String> {
    if let Some(why) = not_a_plugin(name) {
        return Err(why);
    }
    (host.prepare_bytes_async(Path::new(name), bytes).await).map_err(|e| cant_load(name, &e))
}

impl SandboxedPlugins {
    /// Prepares the plugins `built_in` and those kept in this browser's
    /// storage, in the background: they're started once they're in (see
    /// [`GausswerkApp::receive_sandboxed`]), those kept if allowed.
    pub(in crate::app) fn load_from_storage(ctx: &egui::Context, built_in: Vec<BuiltIn>) -> Self {
        let mut plugins = Self::default();
        plugins.web.ctx = ctx.clone();
        let reply = plugins.reply();
        // The built-in plugins load all the same: they're the app's.
        let safe = safe();
        if safe {
            plugins.web.safe = true;
            reply.send(Event::Info(
                "Started without the plugins you installed, as the address asks (?safe). \
                 They're still kept, and load without it."
                    .into(),
            ));
        } else {
            plugins.web.interrupted = LocalMarks::left();
        }
        plugins.web.reading = true;
        spawn_local(async move {
            let kept = if safe {
                Vec::new()
            } else {
                storage::read_all().await.unwrap_or_else(|why| {
                    log::warn!("couldn't read the plugins kept in this browser: {why}");
                    Vec::new()
                })
            };
            // A host only once there are plugins to run, as on the desktop.
            let host = if kept.is_empty() && built_in.is_empty() {
                None
            } else {
                new_host().map(Rc::new)
            };
            let (mut prepared_built_in, mut found) = (Vec::new(), Vec::new());
            if let Some(host) = &host {
                for BuiltIn { file, bytes } in built_in {
                    let prepared = host.prepare_bytes_async(&built_in_path(file), bytes).await;
                    prepared_built_in.push((file, prepared.map_err(|e| why(&e))));
                }
                for (name, bytes) in kept {
                    let prepared = host.prepare_bytes_async(Path::new(&name), &bytes).await;
                    found.push((name, prepared.map_err(|e| why(&e))));
                }
            }
            reply.send(Event::Found {
                host,
                built_in: prepared_built_in,
                kept: found,
            });
        });
        plugins
    }

    fn reply(&self) -> Reply {
        Reply {
            tx: self.web.tx.clone(),
            ctx: self.web.ctx.clone(),
        }
    }

    /// Where plugins are installed to, and what installing one does, for
    /// the Plugins window.
    pub(super) fn place(&self) -> Option<(String, &'static str)> {
        let place = if self.web.safe {
            "Kept in this browser's storage for the site; not loaded (?safe)."
        } else {
            "Kept in this browser's storage for the site."
        };
        Some((
            place.to_owned(),
            "Keeps a sandboxed plugin (a .wasm file) in this browser's storage for the site. \
             Dropping one on the window does too.",
        ))
    }

    /// Starts the plugin at `i`, which `prepared` holds, in the background.
    fn spawn_start(&self, i: usize, prepared: Prepared, cause: Cause) {
        let reply = self.reply();
        spawn_local(async move {
            let started = prepared.start_async().await.map_err(|e| why(&e));
            reply.send(Event::Started {
                index: i,
                started,
                cause,
            });
        });
    }

    /// Starts the plugin at `i` from its file kept in storage, in the
    /// background: read and prepared again, if it's still the file allowed
    /// ([`super::same_file`]), then as [`Self::spawn_start`].
    fn spawn_restart(&mut self, i: usize, cause: Cause) {
        let reply = self.reply();
        let host = match self.host() {
            Ok(host) => host,
            Err(why) => {
                let started = Err(why);
                reply.send(Event::Started {
                    index: i,
                    started,
                    cause,
                });
                return;
            }
        };
        let (file, sha256) = (self.plugins[i].file.clone(), self.plugins[i].sha256.clone());
        spawn_local(async move {
            let started = async {
                let bytes = storage::read_one(&file).await?;
                let prepared = host.prepare_bytes_async(Path::new(&file), &bytes).await;
                let prepared = super::same_file(&sha256, prepared.map_err(|e| why(&e))?)?;
                prepared.start_async().await.map_err(|e| why(&e))
            };
            let started = started.await;
            reply.send(Event::Started {
                index: i,
                started,
                cause,
            });
        });
    }

    /// Reads the plugin at `i` again from storage and prepares it, in the
    /// background, for [`SandboxedPlugins::reloaded`].
    fn spawn_reread(&mut self, i: usize) -> Result<(), String> {
        let host = self.host()?;
        let reply = self.reply();
        let file = self.plugins.get(i).ok_or("It's gone.")?.file.clone();
        spawn_local(async move {
            let prepared = async {
                let bytes = storage::read_one(&file).await?;
                let prepared = host.prepare_bytes_async(Path::new(&file), &bytes).await;
                prepared.map_err(|e| cant_load(&file, &e))
            };
            let prepared = prepared.await;
            reply.send(Event::Reread { index: i, prepared });
        });
        Ok(())
    }

    /// Starts the built-in plugin `file`, which `prepared` holds, in the
    /// background.
    fn spawn_start_built_in(&self, file: &'static str, prepared: Prepared) {
        let reply = self.reply();
        spawn_local(async move {
            let started = prepared.start_async().await.map_err(|e| why(&e));
            reply.send(Event::BuiltInStarted { file, started });
        });
    }

    /// Prepares the file `name`, whose bytes `read` gives, for installing,
    /// in the background (see [`SandboxedPlugins::install_picked`]).
    fn spawn_prepare(
        &mut self,
        read: impl Future<Output = Result<(String, Vec<u8>), String>> + 'static,
    ) -> Result<(), String> {
        let host = self.host()?;
        let reply = self.reply();
        spawn_local(async move {
            match read.await {
                Ok((name, bytes)) => {
                    let prepared = prepare(&host, &name, &bytes).await;
                    reply.send(Event::Picked {
                        name,
                        bytes,
                        prepared,
                    });
                }
                Err(why) => reply.send(Event::Failed(why)),
            }
        });
        Ok(())
    }

    /// Installs the plugin picked from the file `name` (`bytes`), once
    /// prepared: kept in storage (in the background) and judged as at
    /// start-up. Returns what it came to, if it isn't being started.
    fn install_picked(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        prepared: Result<Prepared, String>,
        approvals: &super::Approvals,
    ) -> Result<Option<Installed>, String> {
        let prepared = prepared?;
        let (file, older) = match self.target(name, &prepared)? {
            Target::Already(name) => return Ok(Some(Installed::Already(name))),
            Target::File { file, older } => (file, older),
        };
        let prepared = prepared.renamed(Path::new(&file));
        // Kept while it's judged: the plugin runs whether or not that
        // works, and the user hears if it didn't.
        let reply = self.reply();
        spawn_local(async move {
            match storage::keep(&file, &bytes).await {
                Ok(()) => log::info!("installed {file} in this browser's storage"),
                Err(why) => reply.send(Event::Failed(format!(
                    "Couldn't keep the plugin {file} in this browser's storage ({why}): it's gone \
                     once the page is closed."
                ))),
            }
        });
        match self.installed(prepared, older, approvals) {
            Installing::Done(installed) => Ok(Some(installed)),
            Installing::Start(i, prepared) => {
                self.spawn_start(i, *prepared, Cause::Installed);
                Ok(None)
            }
        }
    }
}

impl GausswerkApp {
    /// Asks for a plugin's file, and installs it (in the background).
    pub(in crate::app) fn install_plugin_dialog(&mut self) {
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Install plugin")
            .add_filter("Sandboxed plugin", &["wasm"]);
        let read = async move {
            // Cancelled: nothing to say.
            let file = dialog.pick_file().await.ok_or_else(String::new)?;
            Ok::<_, String>((file.file_name(), file.read().await))
        };
        if let Err(why) = self.plugins.sandboxed.spawn_prepare(read) {
            self.notify(Notice::Error, why);
        }
    }

    /// Installs the plugins dropped on the window (`.wasm` files), in the
    /// background, leaving the other files dropped to the loader.
    pub(in crate::app) fn install_dropped_plugins(&mut self, ctx: &egui::Context) {
        let plugins = ctx.input_mut(|i| take_plugins(&mut i.raw.dropped_files));
        for file in plugins {
            let read = async move {
                let name = file.path().display().to_string();
                let bytes =
                    (file.bytes_async().await).map_err(|e| format!("Couldn't read {name}: {e}"))?;
                Ok::<_, String>((name, bytes))
            };
            if let Err(why) = self.plugins.sandboxed.spawn_prepare(read) {
                self.notify(Notice::Error, why);
                return;
            }
        }
    }

    /// Acts on what the user decided about a sandboxed plugin: one allowed
    /// is started, and registered once it has; one removed or no longer
    /// allowed is taken out at once.
    pub(in crate::app) fn decide_plugin(&mut self, decision: super::Decision) {
        if let super::Decision::Remove(i) = decision {
            self.remove_plugin(i);
            return;
        }
        if let super::Decision::Reload(i) = decision {
            if let Err(why) = self.plugins.sandboxed.spawn_reread(i) {
                self.report_reloaded(Err(why));
            }
            return;
        }
        let plugins = &mut self.plugins.sandboxed;
        match plugins.decided(decision, &mut self.plugins.approvals) {
            Some(Decided::Start(i, Some(prepared))) => {
                plugins.spawn_start(i, *prepared, Cause::Allowed);
            }
            Some(Decided::Start(i, None)) => plugins.spawn_restart(i, Cause::Allowed),
            Some(Decided::Unload(key, name)) => self.report_revoked(key, &name),
            None => {}
        }
    }

    /// Removes the plugin at `i`: its file is deleted from this browser's
    /// storage in the background, and it's noted as removed at once (see
    /// [`SandboxedPlugins::removed`]). If deleting fails, the user hears,
    /// and it's back at the next start.
    fn remove_plugin(&mut self, i: usize) {
        let Some(file) = self.plugins.sandboxed.removable(i).map(str::to_owned) else {
            return;
        };
        let Some((name, key)) = self
            .plugins
            .sandboxed
            .removed(i, &mut self.plugins.approvals)
        else {
            return;
        };
        let reply = self.plugins.sandboxed.reply();
        spawn_local(async move {
            match storage::remove(&file).await {
                Ok(()) => log::info!("removed {file} from this browser's storage"),
                Err(why) => reply.send(Event::Failed(format!(
                    "Couldn't remove the plugin {file} from this browser's storage ({why}): it's \
                     back at the next start."
                ))),
            }
        });
        self.report_removed(&name, key);
    }

    /// Acts on what the futures came to since the last frame.
    pub(in crate::app) fn receive_sandboxed(&mut self) {
        let events: Vec<Event> = self.plugins.sandboxed.web.rx.try_iter().collect();
        for event in events {
            self.on_sandboxed(event);
        }
    }

    fn on_sandboxed(&mut self, event: Event) {
        match event {
            Event::Found {
                host,
                built_in,
                kept: found,
            } => {
                let plugins = &mut self.plugins.sandboxed;
                if let Some(host) = host {
                    plugins.host.get_or_insert(host);
                }
                // Before those kept, whose ids they keep.
                plugins.reserve(&self.registry);
                for (file, prepared) in built_in {
                    if let Some(prepared) = plugins.add_built_in(file, prepared) {
                        plugins.spawn_start_built_in(file, prepared);
                    }
                }
                // Switched off as if the user had taken their rights back:
                // Help → Plugins can allow them again.
                let interrupted = std::mem::take(&mut plugins.web.interrupted);
                for prepared in found.iter().filter_map(|(_, p)| p.as_ref().ok()) {
                    if interrupted.iter().any(|id| id == prepared.id()) {
                        let approval = self.plugins.approvals.entry(prepared.id().into());
                        let approval = approval.or_default();
                        approval.allowed.clear();
                        approval.refused = Some(keys(prepared.rights()));
                    }
                }
                for (i, prepared) in plugins.add_found(found, &self.plugins.approvals) {
                    plugins.spawn_start(i, prepared, Cause::AtStartUp);
                }
                let names: Vec<String> = (plugins.plugins.iter())
                    .filter(|p| interrupted.contains(&p.id))
                    .map(|p| p.name.clone())
                    .collect();
                for name in names {
                    log::warn!("switched off {name}: a call into it didn't return");
                    self.notify(
                        Notice::Warning,
                        format!(
                            "Switched off the plugin {name}: a call into it didn't return when \
                             the page was last open (it may run forever). Help → Plugins can \
                             allow it again."
                        ),
                    );
                }
                let plugins = &mut self.plugins.sandboxed;
                plugins.web.reading = false;
                for event in std::mem::take(&mut plugins.web.later) {
                    self.on_sandboxed(event);
                }
            }
            Event::Picked { .. } if self.plugins.sandboxed.web.reading => {
                self.plugins.sandboxed.web.later.push(event);
            }
            Event::Picked {
                name,
                bytes,
                prepared,
            } => {
                let approvals = &self.plugins.approvals;
                match self
                    .plugins
                    .sandboxed
                    .install_picked(&name, bytes, prepared, approvals)
                {
                    Ok(Some(installed)) => self.report_installed(Ok(installed)),
                    // Being started: said once it has.
                    Ok(None) => {}
                    Err(why) => self.report_installed(Err(why)),
                }
            }
            Event::Reread { index, prepared } => {
                let plugins = &mut self.plugins.sandboxed;
                let approvals = &self.plugins.approvals;
                match prepared.and_then(|p| plugins.reloaded(index, p, approvals)) {
                    Ok(Installing::Start(i, prepared)) => {
                        plugins.spawn_start(i, *prepared, Cause::Reloaded);
                    }
                    Ok(Installing::Done(installed)) => self.report_reloaded(Ok(installed)),
                    Err(why) => self.report_reloaded(Err(why)),
                }
            }
            Event::Started {
                index,
                started,
                cause,
            } => {
                let starting = (self.plugins.sandboxed.plugins.get(index))
                    .is_some_and(|p| matches!(p.state, State::Starting));
                if !starting {
                    // Removed while it started: dropped, never registered.
                    let removed = (self.plugins.sandboxed.plugins.get(index))
                        .is_some_and(|p| matches!(p.state, State::Removed));
                    if !removed {
                        log::warn!("a plugin started that wasn't being started");
                    }
                    return;
                }
                let started = self.plugins.sandboxed.started(index, started);
                match (cause, started) {
                    // Why not is in the Plugins window, as on the desktop.
                    (Cause::AtStartUp, Ok(started)) => self.register_sandboxed(started),
                    (Cause::AtStartUp, Err(_)) => {}
                    (Cause::Allowed, started) => self.report_started(started),
                    (Cause::Installed | Cause::Reloaded, started) => {
                        let name = &self.plugins.sandboxed.plugins[index].name;
                        let installed = started
                            .map(|plugin| Installed::Started(Box::new(plugin)))
                            .map_err(|why| couldnt_start(name, &why));
                        if matches!(cause, Cause::Reloaded) {
                            self.report_reloaded(installed);
                        } else {
                            self.report_installed(installed);
                        }
                    }
                }
            }
            Event::BuiltInStarted { file, started } => match started {
                // Built in: never taken out, so its key isn't kept.
                Ok(plugin) => {
                    self.register_late(plugin);
                }
                Err(why) => built_in_failed(file, "start", &why),
            },
            // A dialog cancelled says nothing.
            Event::Failed(why) if why.is_empty() => {}
            Event::Failed(why) => self.notify(Notice::Error, why),
            Event::Info(what) => self.notify(Notice::Info, what),
        }
    }
}

/// Whether the address asks to start without plugins (`?safe`).
fn safe() -> bool {
    let search = web_sys::window().and_then(|w| w.location().search().ok());
    let params = search.and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok());
    params.is_some_and(|p| p.has("safe"))
}

/// Calls marked in the site's localStorage, a key per plugin with a call
/// running: it outlasts the page, and setting it doesn't wait. (Another
/// tab of the app starting while a call runs here would take its mark for
/// one left: calls are short, so that's rare.)
pub(super) struct LocalMarks;

impl LocalMarks {
    const PREFIX: &str = "gausswerk.plugin-call:";

    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    /// The plugins whose marks are left, which are cleared.
    fn left() -> Vec<String> {
        let Some(storage) = Self::storage() else {
            return Vec::new();
        };
        let length = storage.length().unwrap_or(0);
        let keys: Vec<String> = (0..length)
            .filter_map(|i| storage.key(i).ok().flatten())
            .filter(|key| key.starts_with(Self::PREFIX))
            .collect();
        for key in &keys {
            let _ = storage.remove_item(key);
        }
        keys.iter()
            .map(|key| key[Self::PREFIX.len()..].to_owned())
            .collect()
    }
}

impl CallMarks for LocalMarks {
    fn begin(&self, id: &str) {
        if let Some(storage) = Self::storage() {
            let _ = storage.set_item(&format!("{}{id}", Self::PREFIX), "");
        }
    }

    fn end(&self, id: &str) {
        if let Some(storage) = Self::storage() {
            let _ = storage.remove_item(&format!("{}{id}", Self::PREFIX));
        }
    }
}

/// The `plugins` folder of the origin private file system.
mod storage {
    use std::path::Path;

    use eframe::wasm_bindgen::{JsCast as _, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetDirectoryOptions,
        FileSystemGetFileOptions, FileSystemWritableFileStream,
    };

    const FOLDER: &str = "plugins";

    /// What a failed browser call says: a `DOMException`'s name and
    /// message, say.
    fn text(error: JsValue) -> String {
        match error.dyn_ref::<js_sys::Error>() {
            Some(error) => format!("{}: {}", error.name(), error.message()),
            None => error.as_string().unwrap_or_else(|| format!("{error:?}")),
        }
    }

    /// Awaits a browser call's promise.
    async fn wait(promise: js_sys::Promise) -> Result<JsValue, String> {
        JsFuture::from(promise).await.map_err(text)
    }

    /// The folder, made if `create`; `None` if it isn't there.
    async fn folder(create: bool) -> Result<Option<FileSystemDirectoryHandle>, String> {
        let window = web_sys::window().ok_or("there's no window")?;
        let root = wait(window.navigator().storage().get_directory()).await?;
        let root: FileSystemDirectoryHandle = root.unchecked_into();
        let options = FileSystemGetDirectoryOptions::new();
        options.set_create(create);
        match JsFuture::from(root.get_directory_handle_with_options(FOLDER, &options)).await {
            Ok(folder) => Ok(Some(folder.unchecked_into())),
            Err(error) => {
                let missing =
                    (error.dyn_ref::<js_sys::Error>()).is_some_and(|e| e.name() == "NotFoundError");
                if missing && !create {
                    Ok(None)
                } else {
                    Err(text(error))
                }
            }
        }
    }

    /// The plugins kept: each file's name and bytes, in name order. One
    /// that can't be read is skipped (and logged).
    pub(super) async fn read_all() -> Result<Vec<(String, Vec<u8>)>, String> {
        let Some(folder) = folder(false).await? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        let entries = folder.keys();
        loop {
            let next = wait(entries.next().map_err(text)?).await?;
            let next: js_sys::IteratorNext = next.unchecked_into();
            if next.done() {
                break;
            }
            if let Some(name) = next.value().as_string()
                && super::super::is_plugin(Path::new(&name))
            {
                names.push(name);
            }
        }
        names.sort();
        let mut files = Vec::new();
        for name in names {
            match read(&folder, &name).await {
                Ok(bytes) => files.push((name, bytes)),
                Err(why) => log::warn!("couldn't read the plugin {name} kept: {why}"),
            }
        }
        Ok(files)
    }

    /// The bytes of the plugin kept as the file `name`.
    pub(super) async fn read_one(name: &str) -> Result<Vec<u8>, String> {
        let folder = folder(false).await?.ok_or("its folder is gone")?;
        read(&folder, name).await
    }

    async fn read(folder: &FileSystemDirectoryHandle, name: &str) -> Result<Vec<u8>, String> {
        let handle: FileSystemFileHandle =
            wait(folder.get_file_handle(name)).await?.unchecked_into();
        let file: web_sys::File = wait(handle.get_file()).await?.unchecked_into();
        let buffer = wait(file.array_buffer()).await?;
        Ok(js_sys::Uint8Array::new(&buffer).to_vec())
    }

    /// Deletes the file `name`, if it's there.
    pub(super) async fn remove(name: &str) -> Result<(), String> {
        let Some(folder) = folder(false).await? else {
            return Ok(());
        };
        match JsFuture::from(folder.remove_entry(name)).await {
            Ok(_) => Ok(()),
            Err(error) => {
                let missing =
                    (error.dyn_ref::<js_sys::Error>()).is_some_and(|e| e.name() == "NotFoundError");
                if missing { Ok(()) } else { Err(text(error)) }
            }
        }
    }

    /// Keeps `bytes` as the file `name`, replacing one of that name.
    pub(super) async fn keep(name: &str, bytes: &[u8]) -> Result<(), String> {
        let folder = folder(true).await?.ok_or("the folder wasn't made")?;
        let options = FileSystemGetFileOptions::new();
        options.set_create(true);
        let handle = wait(folder.get_file_handle_with_options(name, &options)).await?;
        let handle: FileSystemFileHandle = handle.unchecked_into();
        let stream: FileSystemWritableFileStream =
            wait(handle.create_writable()).await?.unchecked_into();
        // Copied out of the wasm memory first: in the threaded build it's
        // shared, which the browser won't write from.
        let bytes = js_sys::Uint8Array::from(bytes);
        wait(stream.write_with_js_u8_array(&bytes).map_err(text)?).await?;
        wait(stream.close()).await?;
        Ok(())
    }
}
