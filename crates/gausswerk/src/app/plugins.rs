//! The plugins the app loads (the built-in tools, then each plugin crate
//! whose Cargo feature is on) and the Plugins window (Help → Plugins) that
//! lists them.

use eframe::egui;
use gw_plugin_api::Registry;

use super::GausswerkApp;

/// A registry with every plugin of this build loaded. A new plugin crate
/// gets a line here, behind its feature (see `docs/plugins.md`).
pub(super) fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register(gw_tools::BuiltIn);
    #[cfg(feature = "example-plugin")]
    registry.register(gw_plugin_example::Example);
    registry
}

impl GausswerkApp {
    pub(super) fn plugins_window(&mut self, ctx: &egui::Context) {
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
            });
    }
}
