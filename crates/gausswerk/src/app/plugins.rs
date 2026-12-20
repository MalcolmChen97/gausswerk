//! The plugins the app loads (each plugin crate whose Cargo feature is on,
//! the built-in ones first, then sandboxed ones from the plugins folder,
//! or the browser's storage on the web, see `sandboxed.rs`) and the Plugins window (Help → Plugins) that lists
//! them.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;
use gw_plugin_api::Registry;

use super::GausswerkApp;

/// A registry with the compiled-in plugins of this build loaded. A new
/// plugin crate gets a line here, behind its feature (see
/// `docs/plugins.md`). Sandboxed ones are loaded after it, by
/// `sandboxed::SandboxedPlugins::load`, with the rights the user allowed.
///
/// The built-in plugins are crates like any other (`crates/plugins/`).
/// Their order is the order of the tools and commands within a role on the
/// rails, of the sections and of the menu items in a menu: the clipboard's
/// Cut/Copy/Paste come first in the Edit menu.
pub(crate) fn registry() -> Registry {
    #[allow(
        unused_mut,
        reason = "with no plugin features on, nothing is registered"
    )]
    let mut registry = Registry::default();
    #[cfg(feature = "plugin-select")]
    registry.register(gw_plugin_select::SelectPlugin);
    #[cfg(feature = "plugin-similar")]
    registry.register(gw_plugin_similar::SimilarPlugin);
    #[cfg(feature = "plugin-transform")]
    registry.register(gw_plugin_transform::TransformPlugin);
    #[cfg(feature = "plugin-align")]
    registry.register(gw_plugin_align::AlignPlugin);
    #[cfg(feature = "plugin-crop")]
    registry.register(gw_plugin_crop::CropPlugin);
    #[cfg(feature = "plugin-lattice")]
    registry.register(gw_plugin_lattice::LatticePlugin);
    #[cfg(feature = "plugin-paint")]
    registry.register(gw_plugin_paint::PaintPlugin);
    #[cfg(feature = "plugin-level")]
    registry.register(gw_plugin_level::LevelPlugin);
    #[cfg(feature = "plugin-layers")]
    registry.register(gw_plugin_layers::LayersPlugin);
    #[cfg(feature = "plugin-scene")]
    registry.register(gw_plugin_scene::ScenePlugin);
    #[cfg(feature = "plugin-primitives")]
    registry.register(gw_plugin_primitives::PrimitivesPlugin);
    #[cfg(feature = "plugin-fill")]
    registry.register(gw_plugin_fill::FillPlugin);
    #[cfg(feature = "plugin-decimate")]
    registry.register(gw_plugin_decimate::DecimatePlugin);
    #[cfg(feature = "plugin-mesh-to-splats")]
    registry.register(gw_plugin_mesh_to_splats::MeshToSplatsPlugin);
    #[cfg(feature = "plugin-splats-to-mesh")]
    registry.register(gw_plugin_splats_to_mesh::SplatsToMeshPlugin);
    #[cfg(feature = "plugin-outer-shell")]
    registry.register(gw_plugin_outer_shell::OuterShellPlugin);
    #[cfg(feature = "plugin-lighting")]
    registry.register(gw_plugin_lighting::LightingPlugin);
    #[cfg(feature = "plugin-capture")]
    registry.register(gw_plugin_capture::CapturePlugin);
    #[cfg(feature = "plugin-formats")]
    registry.register(gw_plugin_formats::FormatsPlugin);
    #[cfg(feature = "plugin-clipboard")]
    registry.register(gw_plugin_clipboard::ClipboardPlugin);
    #[cfg(feature = "plugin-edit-menu")]
    registry.register(gw_plugin_edit_menu::EditMenuPlugin);
    // After the Edit menu's, so its commands follow Invert Selection.
    #[cfg(feature = "plugin-linked")]
    registry.register(gw_plugin_linked::LinkedPlugin);
    #[cfg(feature = "plugin-attributes")]
    registry.register(gw_plugin_attributes::AttributesPlugin);
    #[cfg(feature = "plugin-view-menu")]
    registry.register(gw_plugin_view_menu::ViewMenuPlugin);
    #[cfg(feature = "plugin-output")]
    registry.register(gw_plugin_output::OutputPlugin);
    #[cfg(feature = "example-plugin")]
    registry.register(gw_plugin_example::Example);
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

/// The sandboxed plugins built into the app, each behind its feature as
/// [`registry`]'s crates are, each built from `plugins/<name>` by
/// `scripts/sync.sh` (which the test `built_in_plugins_are_built_from_their_sources`
/// checks was run since its files changed).
#[cfg(feature = "wasm-plugins")]
pub(super) fn built_in_sandboxed() -> Vec<BuiltIn> {
    Vec::from([
        #[cfg(feature = "plugin-measure")]
        BuiltIn {
            file: "measure.wasm",
            bytes: include_bytes!("../../plugins/measure.wasm"),
        },
    ])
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
}
