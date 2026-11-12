//! Sandboxed plugins (WebAssembly components, `gw-plugin-wasm`) and the
//! rights the user allows them. A plugin's rights come from what it imports
//! ([`Right`]), read before any of its code runs. One whose rights were all
//! allowed before loads without a question; any other (a new plugin, or an
//! update that asks for more) isn't started until the user allows it, in a
//! dialog at start-up or in the Plugins window, and is registered then. A
//! refusal is remembered until the plugin asks for other rights. The
//! answers are kept with the UI state ([`Approvals`]), by file name. What
//! a plugin says about itself in its manifest (its name, what it does, why
//! it wants each right) is shown with its rights; it explains them, but
//! grants nothing.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use eframe::egui;
use gw_plugin_api::{Plugin, Registry};
use gw_plugin_wasm::{Manifest, PluginHost, Prepared, Right, WasmPlugin};

use super::plugins::{Approval, Approvals};
use super::toasts::Notice;
use super::{GausswerkApp, dock, panel_infos};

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
    fn verdict(&self, wanted: &BTreeSet<String>) -> Verdict {
        if self.refused.as_ref() == Some(wanted) {
            Verdict::Refused
        } else if wanted.is_subset(&self.allowed) {
            Verdict::Load
        } else {
            Verdict::Ask
        }
    }
}

/// A sandboxed plugin found at start-up.
struct Sandboxed {
    /// Its file name, which its approval is kept by.
    file: String,
    /// Its name when it last ran, or as its manifest says, or its file
    /// name.
    name: String,
    rights: BTreeSet<Right>,
    /// What it says about itself, if anything.
    manifest: Option<Manifest>,
    /// The rights allowed before (an update asking for more): the others
    /// are marked as new.
    allowed_before: BTreeSet<String>,
    state: State,
}

enum State {
    /// Not started: the user hasn't decided.
    Waiting(Prepared),
    /// Not started: the user said no.
    Refused(Prepared),
    Loaded,
    /// Loaded, but not allowed from the next start.
    Revoked,
    /// Allowed, but it failed to start: why.
    Failed(String),
}

/// What the user decided about the plugin at an index of
/// [`SandboxedPlugins`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Decision {
    Allow(usize),
    /// For a plugin not loaded.
    Refuse(usize),
    /// For a loaded plugin: it isn't loaded from the next start.
    Revoke(usize),
}

/// The sandboxed plugins found at start-up, loaded or not.
#[derive(Default)]
pub(super) struct SandboxedPlugins {
    plugins: Vec<Sandboxed>,
    /// The start-up dialog is shown: until no plugin waits for a decision,
    /// or the user puts it off.
    asking: bool,
}

impl SandboxedPlugins {
    /// Loads the WebAssembly components in `GAUSSWERK_PLUGIN_DIR`, or else
    /// in the `plugins` folder next to the executable: see [`Self::load`].
    /// Their compiled code is kept in `plugin-cache` in the app's cache
    /// folder (see `cache_dir`), so each is compiled only once.
    pub(super) fn load_from_folder(registry: &mut Registry, approvals: &mut Approvals) -> Self {
        let dir = match std::env::var_os("GAUSSWERK_PLUGIN_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => match std::env::current_exe() {
                Ok(exe) => exe.with_file_name("plugins"),
                Err(_) => return Self::default(),
            },
        };
        if !dir.is_dir() {
            return Self::default();
        }
        let mut host = match PluginHost::new(Default::default()) {
            Ok(host) => host,
            Err(e) => {
                log::error!("can't run sandboxed plugins: {e:#}");
                return Self::default();
            }
        };
        if let Some(cache) = cache_dir() {
            host = host.with_cache(cache.join("plugin-cache"));
        }
        Self::load(&host, &dir, registry, approvals)
    }

    /// Prepares each component in `dir`, starts and registers those whose
    /// rights were all allowed (as `approvals` say), and keeps the others
    /// for the user to decide on. One that fails to load is skipped (and
    /// logged).
    pub(super) fn load(
        host: &PluginHost,
        dir: &Path,
        registry: &mut Registry,
        approvals: &mut Approvals,
    ) -> Self {
        let mut plugins = Vec::new();
        for (path, prepared) in host.prepare_dir(dir) {
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(e) => {
                    log::warn!("couldn't load {}: {e:#}", path.display());
                    continue;
                }
            };
            let file = prepared.file_name().to_owned();
            let approval = approvals.get(&file).cloned().unwrap_or_default();
            let manifest = prepared.manifest().cloned();
            let named = manifest.as_ref().and_then(|m| m.name.clone());
            let mut plugin = Sandboxed {
                name: match (approval.name.is_empty(), named) {
                    (false, _) => approval.name.clone(),
                    (true, Some(name)) => name,
                    (true, None) => file.clone(),
                },
                file,
                rights: prepared.rights().clone(),
                manifest,
                allowed_before: approval.allowed.clone(),
                state: State::Loaded,
            };
            match approval.verdict(&keys(prepared.rights())) {
                Verdict::Load => {
                    if let Ok(started) = plugin.start(prepared, approvals) {
                        registry.register(started);
                    }
                }
                Verdict::Ask => plugin.state = State::Waiting(prepared),
                Verdict::Refused => plugin.state = State::Refused(prepared),
            }
            plugins.push(plugin);
        }
        let mut plugins = Self {
            plugins,
            asking: false,
        };
        plugins.asking = plugins.any_waiting();
        plugins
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

    /// Acts on `decision`, keeping it in `approvals`. A plugin allowed is
    /// started and returned, for the app to register, or why it couldn't
    /// start.
    pub(super) fn decide(
        &mut self,
        decision: Decision,
        approvals: &mut Approvals,
    ) -> Option<Result<WasmPlugin, String>> {
        let (Decision::Allow(i) | Decision::Refuse(i) | Decision::Revoke(i)) = decision;
        let plugin = self.plugins.get_mut(i)?;
        let file = plugin.file.clone();
        let wanted = keys(&plugin.rights);
        let mut started = None;
        // Takes the state out (leaving `Loaded`) so a `Prepared` can be
        // moved out of it; each arm puts back what it should be.
        plugin.state = match (
            decision,
            std::mem::replace(&mut plugin.state, State::Loaded),
        ) {
            (Decision::Allow(_), State::Waiting(prepared) | State::Refused(prepared)) => {
                let approval = approvals.entry(file).or_default();
                approval.allowed = wanted;
                approval.refused = None;
                started = Some(plugin.start(prepared, approvals));
                std::mem::replace(&mut plugin.state, State::Loaded)
            }
            (Decision::Allow(_), State::Revoked) => {
                let approval = approvals.entry(file).or_default();
                approval.allowed = wanted;
                approval.refused = None;
                State::Loaded
            }
            (Decision::Refuse(_), State::Waiting(prepared)) => {
                // What was allowed before stays: an update refused, then
                // undone, loads again as before.
                approvals.entry(file).or_default().refused = Some(wanted);
                State::Refused(prepared)
            }
            (Decision::Revoke(_), State::Loaded) => {
                let approval = approvals.entry(file).or_default();
                approval.allowed.clear();
                approval.refused = Some(wanted);
                State::Revoked
            }
            // A decision that doesn't fit the state (a click on a list
            // drawn before the state changed) changes nothing.
            (_, state) => state,
        };
        self.asking &= self.any_waiting();
        started
    }

    /// The dialog at start-up asking about the plugins waiting for a
    /// decision, while there are any; for the app to act on.
    pub(super) fn prompt_ui(&mut self, ctx: &egui::Context) -> Option<Decision> {
        if !self.asking {
            return None;
        }
        let mut decision = None;
        let mut later = false;
        let modal = egui::Modal::new(egui::Id::new("plugin_rights")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading("Plugins asking for rights");
            ui.label(
                "These plugins load once you allow what they ask to do. They run \
                 sandboxed: they can do nothing else.",
            );
            for (i, plugin) in self.waiting() {
                ui.separator();
                plugin.title_ui(ui);
                plugin.rights_ui(ui);
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        decision = Some(Decision::Allow(i));
                    }
                    if ui.button("Don't allow").clicked() {
                        decision = Some(Decision::Refuse(i));
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Decide later").clicked() {
                    later = true;
                }
                ui.weak("Help → Plugins lists them.");
            });
        });
        // "Decide later", Escape or a click beside the dialog: it's asked
        // again at the next start.
        if later || (modal.should_close() && decision.is_none()) {
            self.asking = false;
        }
        decision
    }

    /// The sandboxed plugins in the Plugins window, with their rights and
    /// what the user can change.
    pub(super) fn list_ui(&self, ui: &mut egui::Ui) -> Option<Decision> {
        if self.plugins.is_empty() {
            return None;
        }
        let mut decision = None;
        ui.separator();
        ui.heading("Sandboxed plugins");
        for (i, plugin) in self.plugins.iter().enumerate() {
            ui.add_space(4.0);
            plugin.title_ui(ui);
            let status = match &plugin.state {
                State::Waiting(_) => "Not loaded: waiting for your decision.".to_owned(),
                State::Refused(_) => "Not loaded: not allowed.".to_owned(),
                State::Loaded => "Allowed to:".to_owned(),
                State::Revoked => "Not allowed from the next start.".to_owned(),
                State::Failed(why) => format!("Allowed, but it couldn't start: {why}"),
            };
            ui.label(status);
            plugin.rights_ui(ui);
            ui.horizontal(|ui| {
                let allow = matches!(
                    plugin.state,
                    State::Waiting(_) | State::Refused(_) | State::Revoked
                );
                if allow && ui.button("Allow").clicked() {
                    decision = Some(Decision::Allow(i));
                }
                if matches!(plugin.state, State::Waiting(_)) && ui.button("Don't allow").clicked() {
                    decision = Some(Decision::Refuse(i));
                }
                if matches!(plugin.state, State::Loaded)
                    && ui
                        .button("Don't allow")
                        .on_hover_text("It stays loaded until the app restarts")
                        .clicked()
                {
                    decision = Some(Decision::Revoke(i));
                }
            });
        }
        decision
    }
}

impl Sandboxed {
    /// Starts the plugin, as `approvals` allow, noting its name there.
    fn start(
        &mut self,
        prepared: Prepared,
        approvals: &mut Approvals,
    ) -> Result<WasmPlugin, String> {
        match prepared.start() {
            Ok(plugin) => {
                self.name = plugin.name().to_owned();
                approvals.entry(self.file.clone()).or_default().name = self.name.clone();
                self.state = State::Loaded;
                log::info!(
                    "loaded {} ({})",
                    plugin.path().display(),
                    if plugin.cached() { "cache" } else { "compiled" }
                );
                Ok(plugin)
            }
            Err(e) => {
                let why = format!("{e:#}");
                log::warn!("couldn't start {}: {why}", self.file);
                self.state = State::Failed(why.clone());
                Err(why)
            }
        }
    }

    /// Its name and file, and what its manifest says about it: its id and
    /// version, what it does and where to read more.
    fn title_ui(&self, ui: &mut egui::Ui) {
        if self.name == self.file {
            ui.strong(&self.name);
        } else {
            ui.strong(format!("{} ({})", self.name, self.file));
        }
        let Some(manifest) = &self.manifest else {
            return;
        };
        ui.weak(format!("{} {}", manifest.id, manifest.version));
        if let Some(description) = &manifest.description {
            ui.label(description);
        }
        if let Some(homepage) = &manifest.homepage {
            // The address itself, not a label over it: it's the plugin's
            // word, so the user sees where it goes.
            ui.hyperlink(homepage);
        }
    }

    /// Its rights, one per line, those not allowed before marked as new,
    /// each with why it wants it if its manifest says.
    fn rights_ui(&self, ui: &mut egui::Ui) {
        for right in &self.rights {
            let new = !self.allowed_before.is_empty() && !self.allowed_before.contains(right.key());
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("• {}", right.description()));
                if new {
                    ui.strong("(new)");
                }
            });
            let reason = self.manifest.as_ref().and_then(|m| m.reasons.get(right));
            if let Some(reason) = reason {
                ui.indent(right.key(), |ui| {
                    ui.weak(format!("Why: {reason}"));
                });
            }
        }
    }
}

impl GausswerkApp {
    /// The dialog asking about new plugins' rights, and what follows.
    pub(super) fn plugin_rights_ui(&mut self, ctx: &egui::Context) {
        if let Some(decision) = self.sandboxed.prompt_ui(ctx) {
            self.decide_plugin(decision);
        }
    }

    /// Acts on what the user decided about a sandboxed plugin: one allowed
    /// is registered now.
    pub(super) fn decide_plugin(&mut self, decision: Decision) {
        match self.sandboxed.decide(decision, &mut self.plugin_approvals) {
            Some(Ok(plugin)) => {
                self.status = format!("Loaded the plugin {}.", plugin.name());
                self.register_late(plugin);
            }
            Some(Err(why)) => {
                self.notify(Notice::Error, format!("The plugin couldn't start: {why}"));
            }
            None => {}
        }
    }

    /// Registers `plugin` after start-up: its tools, menu items and
    /// formats join the others (lists the app reads every frame, but for
    /// the loader's formats), its panels are shown in the dock (not its
    /// dialogs: they open when asked for), and its
    /// settings from an earlier session are handed back.
    fn register_late(&mut self, plugin: WasmPlugin) {
        let before = panel_infos(&mut self.registry).len();
        self.registry.register(plugin);
        self.registry
            .load_last_plugin_settings(&self.plugin_settings);
        self.loader
            .set_formats(crate::loader::Formats::of(&self.registry));
        let panels = panel_infos(&mut self.registry);
        for panel in panels[before..].iter().filter(|p| !p.dialog) {
            let tab = dock::Tab::Panel(panel.title.clone());
            dock::show_tab(&mut self.dock, tab, &panels);
        }
    }
}

/// The app's folder for files it can make again, on this machine only:
/// `%LOCALAPPDATA%\Gausswerk` on Windows (the roaming data folder, where
/// eframe keeps the UI state, would be copied between machines with the
/// user's profile), `~/Library/Caches/Gausswerk` on macOS and
/// `$XDG_CACHE_HOME/gausswerk` (or `~/.cache/gausswerk`) elsewhere.
fn cache_dir() -> Option<PathBuf> {
    // A relative path in one of these variables is a mistake; ignore it.
    let var = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        var("LOCALAPPDATA").map(|p| p.join("Gausswerk"))
    } else if cfg!(target_os = "macos") {
        std::env::home_dir().map(|p| p.join("Library/Caches/Gausswerk"))
    } else {
        var("XDG_CACHE_HOME")
            .or_else(|| std::env::home_dir().map(|p| p.join(".cache")))
            .map(|p| p.join("gausswerk"))
    }
}

/// Without a GPU: the app's own steps (registering late) are left out, and
/// the dialog and list are drawn by themselves.
#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    fn set(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn a_plugin_loads_only_with_every_right_allowed_and_isnt_asked_again_once_refused() {
        let wanted = set(&["scene", "edit"]);
        let approval = |allowed: &[&str], refused: Option<&[&str]>| Approval {
            name: String::new(),
            allowed: set(allowed),
            refused: refused.map(set),
        };
        assert_eq!(Approval::default().verdict(&wanted), Verdict::Ask);
        assert_eq!(approval(&["scene"], None).verdict(&wanted), Verdict::Ask);
        let all = ["scene", "edit", "files"];
        assert_eq!(approval(&all, None).verdict(&wanted), Verdict::Load);
        let refused = Some(&["scene", "edit"][..]);
        assert_eq!(approval(&[], refused).verdict(&wanted), Verdict::Refused);
        // Asking for other rights than those refused asks again...
        let other = Some(&["scene", "edit", "jobs"][..]);
        assert_eq!(approval(&[], other).verdict(&wanted), Verdict::Ask);
        // ...or loads, if it asks for no more than was allowed before.
        assert_eq!(approval(&all, other).verdict(&wanted), Verdict::Load);
    }

    /// A folder of its own for a test, holding the example plugin.
    fn folder_with_example(name: &str) -> Option<PathBuf> {
        let example = super::super::tests::wasm_example()?;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sandboxed-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(example, dir.join("example.wasm")).unwrap();
        Some(dir)
    }

    type State = (SandboxedPlugins, Option<Decision>);

    /// The start-up dialog, drawn for `plugins`.
    fn dialog(plugins: SandboxedPlugins) -> Harness<'static, State> {
        Harness::new_ui_state(
            |ui, (plugins, decision): &mut State| {
                if let Some(d) = plugins.prompt_ui(ui.ctx()) {
                    *decision = Some(d);
                }
            },
            (plugins, None),
        )
    }

    /// The Plugins window's list, drawn for `plugins`.
    fn list(plugins: SandboxedPlugins) -> Harness<'static, State> {
        Harness::new_ui_state(
            |ui, (plugins, decision): &mut State| {
                if let Some(d) = plugins.list_ui(ui) {
                    *decision = Some(d);
                }
            },
            (plugins, None),
        )
    }

    /// Clicks `label`, and acts on the decision it makes.
    fn click(
        harness: &mut Harness<'_, State>,
        label: &str,
        approvals: &mut Approvals,
    ) -> Option<Result<WasmPlugin, String>> {
        harness.get_by_label(label).click();
        harness.run_steps(2);
        let (plugins, decision) = harness.state_mut();
        let decision = decision.take().expect("a decision");
        plugins.decide(decision, approvals)
    }

    const NAME: &str = "WebAssembly Example";

    #[test]
    fn a_new_plugin_waits_for_the_user_and_is_remembered_once_allowed() {
        let Some(dir) = folder_with_example("allowed") else {
            return;
        };
        let host = PluginHost::new(Default::default()).unwrap();
        let mut approvals = Approvals::new();
        let mut registry = Registry::default();
        let plugins = SandboxedPlugins::load(&host, &dir, &mut registry, &mut approvals);
        assert_eq!(registry.plugins().count(), 0, "not started yet");
        assert!(plugins.asking);

        let mut harness = dialog(plugins);
        harness.run_steps(2);
        // Named by its manifest before it has run, with what it says.
        harness.get_by_label(&format!("{NAME} (example.wasm)"));
        harness.get_by_label("gausswerk.example 0.1.0");
        harness.get_by_label("https://github.com/Mistale/gausswerk");
        harness.get_by_label(&format!("• {}", Right::Files.description()));
        harness.get_by_label(
            "Why: Its mesh list format reads the meshes the list names, from its folder.",
        );
        // Everything is new for a new plugin: nothing is marked.
        assert!(harness.query_by_label("(new)").is_none());
        let started = click(&mut harness, "Allow", &mut approvals);
        let plugin = started.expect("started").expect("it starts");
        registry.register(plugin);
        assert_eq!(registry.plugins().count(), 1);
        assert!(!harness.state().0.asking, "nothing left to ask about");
        harness.run_steps(2);
        assert!(
            harness.query_by_label("Allow").is_none(),
            "the dialog closed"
        );
        let approval = &approvals["example.wasm"];
        assert_eq!(approval.allowed, keys(&BTreeSet::from(Right::ALL)));
        assert_eq!(approval.refused, None);
        assert_eq!(approval.name, NAME);

        // The next start: loaded without a question.
        let mut registry = Registry::default();
        let plugins = SandboxedPlugins::load(&host, &dir, &mut registry, &mut approvals);
        assert_eq!(registry.plugins().count(), 1);
        assert!(!plugins.asking);

        // Taken back in the Plugins window: loaded until the next start,
        // which leaves it without asking.
        let mut harness = list(plugins);
        harness.run_steps(2);
        harness.get_by_label(&format!("{NAME} (example.wasm)"));
        assert!(click(&mut harness, "Don't allow", &mut approvals).is_none());
        harness.run_steps(2);
        harness.get_by_label("Not allowed from the next start.");
        assert!(approvals["example.wasm"].allowed.is_empty());
        let mut registry = Registry::default();
        let plugins = SandboxedPlugins::load(&host, &dir, &mut registry, &mut approvals);
        assert_eq!(registry.plugins().count(), 0);
        assert!(!plugins.asking);
    }

    #[test]
    fn an_update_asking_for_more_is_asked_about_and_a_refusal_kept() {
        let Some(dir) = folder_with_example("refused") else {
            return;
        };
        let host = PluginHost::new(Default::default()).unwrap();
        // An earlier version only read the scene.
        let mut approvals = Approvals::from([(
            "example.wasm".to_owned(),
            Approval {
                name: NAME.into(),
                allowed: set(&["scene"]),
                refused: None,
            },
        )]);
        let mut registry = Registry::default();
        let plugins = SandboxedPlugins::load(&host, &dir, &mut registry, &mut approvals);
        assert_eq!(registry.plugins().count(), 0);
        let mut harness = dialog(plugins);
        harness.run_steps(2);
        // Edit, Jobs and Files are new.
        assert_eq!(harness.query_all_by_label("(new)").count(), 3);
        assert!(click(&mut harness, "Don't allow", &mut approvals).is_none());
        let approval = &approvals["example.wasm"];
        assert_eq!(approval.allowed, set(&["scene"]), "kept");
        assert_eq!(approval.refused, Some(keys(&BTreeSet::from(Right::ALL))));

        // The next start doesn't ask; the Plugins window can still allow it.
        let mut registry = Registry::default();
        let plugins = SandboxedPlugins::load(&host, &dir, &mut registry, &mut approvals);
        assert_eq!(registry.plugins().count(), 0);
        assert!(!plugins.asking);
        let mut harness = list(plugins);
        harness.run_steps(2);
        harness.get_by_label("Not loaded: not allowed.");
        let started = click(&mut harness, "Allow", &mut approvals);
        assert!(matches!(started, Some(Ok(_))));
        harness.run_steps(2);
        harness.get_by_label("Allowed to:");
        assert_eq!(approvals["example.wasm"].refused, None);
    }
}
