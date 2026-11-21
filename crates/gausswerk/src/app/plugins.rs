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
/// Their order is the order of the tool strip within a group, of the
/// Properties panel's sections and of the menu items in a menu: the
/// clipboard's Cut/Copy/Paste come first in the Edit menu, and
/// Select by Attributes… joins the edit menu's selection group.
pub(crate) fn registry() -> Registry {
    #[allow(unused_mut)] // With no plugin features on.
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
    #[cfg(feature = "plugin-measure")]
    registry.register(gw_plugin_measure::MeasurePlugin);
    #[cfg(feature = "plugin-level")]
    registry.register(gw_plugin_level::LevelPlugin);
    #[cfg(feature = "plugin-layers")]
    registry.register(gw_plugin_layers::LayersPlugin);
    #[cfg(feature = "plugin-outliner")]
    registry.register(gw_plugin_outliner::OutlinerPlugin);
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
    #[cfg(feature = "plugin-attributes")]
    registry.register(gw_plugin_attributes::AttributesPlugin);
    #[cfg(feature = "plugin-view-menu")]
    registry.register(gw_plugin_view_menu::ViewMenuPlugin);
    #[cfg(feature = "example-plugin")]
    registry.register(gw_plugin_example::Example);
    registry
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
    /// `None` for approvals kept before files were told apart.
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
                    install = self.sandboxed.install_ui(ui);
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
                            decision = self.sandboxed.list_ui(ui);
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// The Rust files under `dir`, recursively.
    fn rust_files(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(rust_files(&path));
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
        files
    }

    /// The app doesn't find plugins' tools, panels or menu items by name: a
    /// third party's couldn't be offered that way, and a renamed one would
    /// go missing without a word. So no string in its code (outside tests)
    /// is one's name; plugins say what they want shown where, as
    /// [`gw_plugin_api::MenuItem::selection_bar`] does.
    #[test]
    fn the_app_names_no_plugin_items() {
        let registry = super::registry();
        let mut names = std::collections::BTreeSet::new();
        for plugin in registry.plugins() {
            names.extend(plugin.tools.into_iter().chain(plugin.panels));
            names.extend(plugin.menu_items);
        }
        // The app's own words that are items' names too.
        let own = [
            // The camera's projection, in the Scene panel's own buttons.
            "Orthographic",
            // The old Lighting tab's title (`dock::Tab::Lighting`), which
            // layouts saved with it still have.
            "Lighting",
        ];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let tests = src.join("app").join("tests");
        for file in rust_files(&src) {
            if file.starts_with(&tests) {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            // A file's test module comes last.
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or("");
            for name in names.iter().filter(|n| !own.contains(n)) {
                assert!(
                    !code.contains(&format!("\"{name}\"")),
                    "{} names the plugin item \"{name}\"",
                    file.display()
                );
            }
        }
    }

    /// The built-in plugins keep to the seams a third party's plugin has:
    /// each depends on the plugin API (and, for files, gw-io, and for
    /// algorithms others run too, crates in `crates/ops/`) but on no other
    /// crate of the app and no other plugin, and the app reaches them only
    /// through the registry, naming them nowhere but in [`registry`]. Shared
    /// code goes in `gw-plugin-kit` (its `widgets`, say) instead, which itself
    /// builds on the plugin API alone, so it can't grow into a second API
    /// reaching into the app. The ops crates are headless: on gw-core (and
    /// other ops crates) alone, gw-io only for their examples.
    #[test]
    fn builtin_plugins_keep_to_the_plugin_api() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        // Our crates `manifest` may depend on (a trailing `*` takes any
        // name it starts): `Err` naming another.
        let check = |manifest: &Path, allowed: &[&str]| {
            let allows = |name: &str| {
                allowed.iter().any(|a| match a.strip_suffix('*') {
                    Some(prefix) => name.starts_with(prefix),
                    None => name == *a,
                })
            };
            let text = std::fs::read_to_string(manifest)?;
            let mut in_deps = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with('[') {
                    in_deps = line.ends_with("dependencies]");
                } else if in_deps && let Some((name, _)) = line.split_once(['=', '.']) {
                    let name = name.trim();
                    let ours = name.starts_with("gw-") || name == "gausswerk";
                    assert!(
                        !ours || allows(name),
                        "{} depends on {name}: it may use only {allowed:?}",
                        manifest.display()
                    );
                }
            }
            Ok::<_, std::io::Error>(())
        };
        let count = |folder: &str, allowed: &[&str]| {
            let mut found = 0;
            for entry in std::fs::read_dir(crates.join(folder)).unwrap() {
                let manifest = entry.unwrap().path().join("Cargo.toml");
                if check(&manifest, allowed).is_ok() {
                    found += 1;
                }
            }
            assert!(
                found > 0,
                "no crates found in {}",
                crates.join(folder).display()
            );
        };
        count(
            "plugins",
            &["gw-plugin-api", "gw-plugin-kit", "gw-io", "gw-op-*"],
        );
        count("ops", &["gw-core", "gw-io", "gw-op-*"]);
        let kit = crates.join("gw-plugin-kit").join("Cargo.toml");
        check(&kit, &["gw-plugin-api", "gw-core"]).unwrap();

        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let here = src.join("app").join("plugins.rs");
        // `gw_plugin_wasm` is the sandbox host, not a plugin.
        let not_plugins = ["gw_plugin_api", "gw_plugin_kit", "gw_plugin_wasm"];
        for file in rust_files(&src).into_iter().filter(|f| *f != here) {
            let text = std::fs::read_to_string(&file).unwrap();
            for (at, _) in text.match_indices("gw_plugin_") {
                let name: String = text[at..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                assert!(
                    not_plugins.contains(&name.as_str()),
                    "{} names the plugin crate {name}: reach plugins through the registry",
                    file.display()
                );
            }
        }
    }
}
