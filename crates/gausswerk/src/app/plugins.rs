//! The plugins the app loads (each plugin crate whose Cargo feature is on,
//! the built-in ones first, then sandboxed ones from the plugins folder,
//! or the browser's storage on the web, see `sandboxed.rs`) and the Plugins window (Help → Plugins) that lists
//! them.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;
use gw_plugin_api::Registry;

use super::GausswerkApp;

// `register_crates` and `SANDBOXED`: the plugins whose features are on, as
// build.rs writes them (a feature `gw-plugin-<name>` each).
include!(concat!(env!("OUT_DIR"), "/plugins.rs"));

/// A registry with the compiled-in plugins of this build loaded: each
/// plugin crate whose feature is on (see `docs/plugins.md`). Sandboxed ones
/// are loaded after it, by `sandboxed::SandboxedPlugins::load`, with the
/// rights the user allowed.
///
/// The built-in plugins are crates like any other (`crates/plugins/`).
/// The order they're registered in places nothing: each tool, panel and
/// menu item says where it goes (its `about().order`).
pub(crate) fn registry() -> Registry {
    let mut registry = Registry::default();
    register_crates(&mut registry);
    registry
}

/// A sandboxed plugin built into the app: a WebAssembly component in the
/// executable, started as the app starts, whatever its rights, without
/// asking the user (see `sandboxed.rs`).
#[cfg(feature = "wasm-plugins")]
#[derive(Clone, Copy)]
pub(super) struct BuiltIn {
    /// Its file's name, as a plugins-folder file would have it.
    pub(super) file: &'static str,
    pub(super) bytes: &'static [u8],
}

/// The sandboxed plugins built into the app whose features are on, each
/// built from `plugins/<name>` by `scripts/sync.sh` (which the test
/// `built_in_plugins_are_built_from_their_sources` checks was run since its
/// files changed).
#[cfg(feature = "wasm-plugins")]
pub(super) fn built_in_sandboxed() -> Vec<BuiltIn> {
    SANDBOXED.to_vec()
}

/// What the user said about a sandboxed plugin, kept between sessions by
/// its id (see `sandboxed.rs`). Kept in builds without sandboxed plugins
/// too, so running one doesn't forget them.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Approval {
    /// The plugin's name when it last ran; empty if it never has.
    #[serde(default)]
    pub(super) name: String,
    /// The rights the user allowed (`gw_plugin_wasm::Right::key`s).
    #[serde(default)]
    pub(super) allowed: BTreeSet<String>,
    /// The rights it asked for when the user said no. It isn't asked about
    /// again until it asks for others.
    #[serde(default)]
    pub(super) refused: Option<BTreeSet<String>>,
    /// The SHA-256 (hex) of the file the user allowed: another file, an
    /// update or one that only says it's this plugin, is asked about again.
    /// `None`: no file was allowed, so any file is asked about.
    #[serde(default)]
    pub(super) sha256: Option<String>,
    /// The version its manifest gave when the user allowed it, to say what
    /// an update was from.
    #[serde(default)]
    pub(super) version: Option<String>,
}

/// Each sandboxed plugin's [`Approval`], by its id: its manifest's, or its
/// file name if it has none.
pub(super) type Approvals = BTreeMap<String, Approval>;

/// What the app keeps about plugins beyond the registry.
pub(super) struct PluginState {
    /// The plugins' settings as loaded, kept for plugins this build lacks.
    pub(super) settings: BTreeMap<String, String>,
    /// What the user said about sandboxed plugins' rights (kept in builds
    /// without them too).
    pub(super) approvals: Approvals,
    /// The sandboxed plugins found at start-up, loaded or waiting.
    #[cfg(feature = "wasm-plugins")]
    pub(super) sandboxed: super::sandboxed::SandboxedPlugins,
}

impl GausswerkApp {
    pub(super) fn plugins_window(&mut self, ctx: &egui::Context) {
        #[cfg(feature = "wasm-plugins")]
        let (mut decision, mut install) = (None, false);
        egui::Window::new("Plugins")
            .open(&mut self.windows.plugins)
            .default_width(360.0)
            .collapsible(false)
            .show(ctx, |ui| {
                #[cfg(feature = "wasm-plugins")]
                {
                    install = self.plugins.sandboxed.install_ui(ui);
                }
                // Every built-in feature is a plugin, so there are many.
                egui::ScrollArea::vertical()
                    .max_height(480.0)
                    .show(ui, |ui| {
                        for plugin in self.registry.plugins() {
                            ui.strong(plugin.name);
                            let lists = [
                                ("Tools", &plugin.tools),
                                ("Panels", &plugin.panels),
                                ("Menu items", &plugin.menu_items),
                                ("File formats", &plugin.formats),
                            ];
                            for (what, names) in lists {
                                if !names.is_empty() {
                                    ui.label(format!("{what}: {}", names.join(", ")));
                                }
                            }
                            ui.add_space(6.0);
                        }
                        #[cfg(feature = "wasm-plugins")]
                        {
                            decision = self.plugins.sandboxed.list_ui(ui);
                        }
                    });
            });
        #[cfg(feature = "wasm-plugins")]
        if let Some(decision) = decision {
            self.decide_plugin(decision);
        }
        #[cfg(feature = "wasm-plugins")]
        if install {
            self.install_plugin_dialog();
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::process::Command;

    /// Each sandboxed plugin built into the app (a `plugins/<name>` whose
    /// Cargo.toml says `built-in = true`) was built from its files as they
    /// are: the list `scripts/sync.sh` wrote beside the component holds
    /// their git blob hashes (the component's own bytes differ from one
    /// rustc to the next). Skipped without git.
    #[test]
    fn built_in_plugins_are_built_from_their_sources() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let git = |args: &[&str]| {
            let out = Command::new("git").current_dir(&root).args(args).output();
            let out = out.ok().filter(|out| out.status.success())?;
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        if git(&["--version"]).is_none() {
            eprintln!("no git: the built-in plugins' sources aren't checked");
            return;
        }
        let mut checked = 0;
        for entry in std::fs::read_dir(root.join("plugins")).expect("plugins/") {
            let dir = entry.expect("a folder in plugins/").path();
            let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
            if !manifest
                .lines()
                .any(|line| line.trim() == "built-in = true")
            {
                continue;
            }
            let name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .expect("a name");
            let own = format!("plugins/{name}");
            let listing = [
                "ls-files",
                "-co",
                "--exclude-standard",
                "--",
                &own,
                "plugins/sdk",
                "crates/gw-maths",
            ];
            let files = git(&[&listing[..], &["crates/gw-plugin-wasm/wit"]].concat())
                .expect("git ls-files");
            // In bytes' order, as `LC_ALL=C sort` sorts them.
            let mut files: Vec<&str> = files.lines().collect();
            files.sort_unstable();
            let hashes =
                git(&[&["hash-object", "--"][..], &files].concat()).expect("git hash-object");
            let now: Vec<String> = (hashes.lines().zip(&files))
                .map(|(hash, file)| format!("{hash} {file}"))
                .collect();
            let listed = format!("crates/gausswerk/plugins/{name}.sources");
            let listed = std::fs::read_to_string(root.join(listed)).unwrap_or_default();
            assert_eq!(
                listed.lines().collect::<Vec<_>>(),
                now,
                "{name}'s files changed since it was built: run scripts/sync.sh"
            );
            checked += 1;
        }
        assert!(checked > 0, "no built-in plugin in plugins/");
    }

    /// Each built-in plugin is a feature of the app, `gw-plugin-<name>`, on
    /// in the default `builtin-plugins`, which build.rs registers: a plugin
    /// crate (`crates/plugins/<name>`) as an optional dependency, a sandboxed
    /// plugin built into the app (a `plugins/<name>` whose Cargo.toml says
    /// `built-in = true`) as a feature turning on the sandbox.
    #[test]
    fn every_built_in_plugin_is_a_feature() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest = std::fs::read_to_string(root.join("crates/gausswerk/Cargo.toml"))
            .expect("the app's Cargo.toml");
        let listed: BTreeSet<&str> = manifest
            .split_once("builtin-plugins = [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(list, _)| list.split('"').skip(1).step_by(2).collect())
            .unwrap_or_default();
        let has_line = |line: &str| manifest.lines().any(|l| l.trim() == line);
        let mut missing = Vec::new();
        let mut want = |name: &str, line: String| {
            let feature = format!("gw-plugin-{name}");
            if !has_line(&line) {
                missing.push(line);
            }
            if !listed.contains(feature.as_str()) {
                missing.push(format!("in builtin-plugins: \"{feature}\","));
            }
        };
        let folders = |dir: &str| {
            let entries = std::fs::read_dir(root.join(dir)).expect(dir);
            let dirs = entries.map(|entry| entry.expect("a folder's entry").path());
            dirs.filter_map(|dir| {
                let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
                let name = dir.file_name()?.to_str()?.to_owned();
                Some((name, manifest))
            })
            .collect::<Vec<_>>()
        };
        for (name, crate_manifest) in folders("crates/plugins") {
            assert!(
                has_line_of(&crate_manifest, &format!("name = \"gw-plugin-{name}\"")),
                "crates/plugins/{name} is named gw-plugin-{name}: its feature, which build.rs registers by that prefix"
            );
            want(
                &name,
                format!("gw-plugin-{name} = {{ path = \"../plugins/{name}\", optional = true }}"),
            );
        }
        for (name, guest_manifest) in folders("plugins") {
            if has_line_of(&guest_manifest, "built-in = true") {
                want(&name, format!("gw-plugin-{name} = [\"wasm-plugins\"]"));
            }
        }
        assert!(
            missing.is_empty(),
            "crates/gausswerk/Cargo.toml lacks built-in plugins; add:\n{}",
            missing.join("\n")
        );
    }

    /// Whether one of `text`'s lines is `line`, spaces around it aside.
    fn has_line_of(text: &str, line: &str) -> bool {
        text.lines().any(|l| l.trim() == line)
    }
}
