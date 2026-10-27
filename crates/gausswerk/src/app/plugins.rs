//! The plugins the app loads (the built-in tools, then each plugin crate
//! whose Cargo feature is on, then sandboxed ones from the plugins folder,
//! see `sandboxed.rs`) and the Plugins window (Help → Plugins) that lists
//! them.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;
use gw_plugin_api::Registry;

use super::GausswerkApp;

/// A registry with the compiled-in plugins of this build loaded. A new
/// plugin crate gets a line here, behind its feature (see
/// `docs/plugins.md`). Sandboxed ones are loaded after it, by
/// `sandboxed::SandboxedPlugins::load`, with the rights the user allowed.
pub(super) fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register(gw_tools::BuiltIn);
    #[cfg(feature = "example-plugin")]
    registry.register(gw_plugin_example::Example);
    registry
}

/// What the user said about a sandboxed plugin, kept between sessions by
/// its file name (see `sandboxed.rs`). Kept in builds without sandboxed
/// plugins too, so running one doesn't forget them.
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
}

/// Each sandboxed plugin's [`Approval`], by file name.
pub(super) type Approvals = BTreeMap<String, Approval>;

impl GausswerkApp {
    pub(super) fn plugins_window(&mut self, ctx: &egui::Context) {
        #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
        let mut decision = None;
        egui::Window::new("Plugins")
            .open(&mut self.show_plugins)
            .default_width(360.0)
            .collapsible(false)
            .show(ctx, |ui| {
                for plugin in self.registry.plugins() {
                    ui.heading(plugin.name);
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
                #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
                {
                    decision = self.sandboxed.list_ui(ui);
                }
            });
        #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
        if let Some(decision) = decision {
            self.decide_plugin(decision);
        }
    }
}
