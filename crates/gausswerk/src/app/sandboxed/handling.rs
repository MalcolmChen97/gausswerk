//! What the app does with sandboxed plugins: installing the files it's
//! given, asking about their rights, and saying what came of it.

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use eframe::egui;
use gw_plugin_api::{Plugin as _, PluginKey};
use gw_plugin_wasm::WasmPlugin;

use super::super::toasts::Notice;
use super::super::{GausswerkApp, panel_infos};
#[cfg(not(target_arch = "wasm32"))]
use super::{Decided, Decision};
use super::{Installed, Started, is_plugin};

#[cfg(not(target_arch = "wasm32"))]
impl GausswerkApp {
    /// Asks for a plugin's file, and installs it.
    pub(in crate::app) fn install_plugin_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Install plugin")
            .add_filter("Sandboxed plugin", &["wasm"])
            .pick_file();
        if let Some(path) = picked {
            self.install_plugin(&path);
        }
    }

    /// Installs the plugin in the file at `path` (see
    /// [`SandboxedPlugins::install`](super::SandboxedPlugins::install)),
    /// registering it now if it was allowed before, or saying why not.
    pub(in crate::app) fn install_plugin(&mut self, path: &Path) {
        let installed = self
            .plugins
            .sandboxed
            .install(path, &mut self.plugins.approvals);
        self.report_installed(installed);
    }

    /// Installs the plugins dropped on the window (`.wasm` files), leaving
    /// the other files dropped to the loader.
    pub(in crate::app) fn install_dropped_plugins(&mut self, ctx: &egui::Context) {
        let plugins = ctx.input_mut(|i| take_plugins(&mut i.raw.dropped_files));
        for file in plugins {
            self.install_plugin(file.path());
        }
    }

    /// Acts on what the user decided about a sandboxed plugin: one allowed
    /// is registered now, one removed or no longer allowed taken out.
    pub(in crate::app) fn decide_plugin(&mut self, decision: Decision) {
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
    pub(in crate::app) fn plugin_rights_ui(&mut self, ctx: &egui::Context) {
        if let Some(decision) = self.plugins.sandboxed.prompt_ui(ctx) {
            self.decide_plugin(decision);
        }
    }

    /// Says what installing a plugin came to, registering it if it started.
    pub(super) fn report_installed(&mut self, installed: Result<Installed, String>) {
        match installed {
            Ok(Installed::Started(started)) => {
                self.say(format!(
                    "Installed and loaded the plugin {}.",
                    started.plugin.name()
                ));
                self.register_and_show(*started);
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
    pub(super) fn report_reloaded(&mut self, reloaded: Result<Installed, String>) {
        match reloaded {
            Ok(Installed::Started(started)) => {
                self.say(format!("Reloaded the plugin {}.", started.plugin.name()));
                self.register_and_show(*started);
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
    pub(super) fn report_removed(&mut self, name: &str, key: Option<PluginKey>) {
        if let Some(key) = key {
            self.forget_plugin(key);
        }
        self.say(format!("Removed the plugin {name}."));
    }

    /// Takes the plugin `name`, registered as `key`, out of the app: the
    /// user took back its rights.
    pub(super) fn report_revoked(&mut self, key: PluginKey, name: &str) {
        self.forget_plugin(key);
        self.say(format!(
            "Stopped the plugin {name}: it's no longer allowed."
        ));
    }

    /// Says how starting a plugin the user allowed went, registering it if
    /// it started.
    pub(super) fn report_started(&mut self, started: Result<Started, String>) {
        match started {
            Ok(started) => {
                self.say(format!("Loaded the plugin {}.", started.plugin.name()));
                self.register_and_show(started);
            }
            Err(why) => self.notify(Notice::Error, format!("The plugin couldn't start: {why}")),
        }
    }

    /// Registers `plugin` once the app runs: its tools, panels, menu items
    /// and formats join the others (lists the app reads every frame, but for
    /// the loader's formats), and its settings from an earlier session are
    /// handed back. None of its panels opens: on the web the plugins of
    /// earlier sessions, and the built-in ones, are registered this way too,
    /// at every start.
    pub(in crate::app) fn register_late(&mut self, plugin: WasmPlugin) -> PluginKey {
        let key = self.registry.register(plugin);
        self.registry
            .load_last_plugin_settings(&self.plugins.settings);
        self.loader
            .set_formats(crate::loader::Formats::of(&self.registry));
        key
    }

    /// Registers the sandboxed plugin `started`, which the user just
    /// installed, allowed or reloaded ([`Self::register_sandboxed`]), and
    /// opens its first page in the context area, to show what it brought.
    /// (Its sections show with the others, its commands open when asked
    /// for.)
    fn register_and_show(&mut self, started: Started) {
        let of_plugin = format!("{}/", started.plugin.id());
        self.register_sandboxed(started);
        let panels = panel_infos(&mut self.registry);
        let page = (panels.iter()).find(|p| p.is_page() && p.id.starts_with(&of_plugin));
        if let Some(page) = page {
            self.show_panel(&page.id);
        }
    }

    /// Registers the sandboxed plugin `started` ([`Self::register_late`]),
    /// noting the key it's registered as, in place of the version it
    /// updates, if that runs.
    pub(super) fn register_sandboxed(&mut self, started: Started) {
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
pub(super) fn take_plugins(
    dropped: &mut Vec<egui::DroppedFileHandle>,
) -> Vec<egui::DroppedFileHandle> {
    let (plugins, others) = std::mem::take(dropped)
        .into_iter()
        .partition::<Vec<_>, _>(|file| is_plugin(file.path()));
    *dropped = others;
    plugins
}
