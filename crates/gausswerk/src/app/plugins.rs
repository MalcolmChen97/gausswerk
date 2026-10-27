//! The plugins the app loads (the built-in tools, then each plugin crate
//! whose Cargo feature is on, then sandboxed ones from the plugins folder)
//! and the Plugins window (Help → Plugins) that lists them.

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
    #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
    load_sandboxed(&mut registry);
    registry
}

/// Loads the WebAssembly components in `GAUSSWERK_PLUGIN_DIR`, or else in
/// the `plugins` folder next to the executable. One that fails to load is
/// skipped (and logged). Their compiled code is kept in `plugin-cache` in
/// the app's cache folder (see `cache_dir`), so each is compiled only once.
#[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
fn load_sandboxed(registry: &mut Registry) {
    let dir = match std::env::var_os("GAUSSWERK_PLUGIN_DIR") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => match std::env::current_exe() {
            Ok(exe) => exe.with_file_name("plugins"),
            Err(_) => return,
        },
    };
    if !dir.is_dir() {
        return;
    }
    let mut host = match gw_plugin_wasm::PluginHost::new(Default::default()) {
        Ok(host) => host,
        Err(e) => return log::error!("can't run sandboxed plugins: {e:#}"),
    };
    if let Some(cache) = cache_dir() {
        host = host.with_cache(cache.join("plugin-cache"));
    }
    for (path, plugin) in host.load_dir(&dir) {
        match plugin {
            Ok(plugin) => {
                let from = if plugin.cached() { "cache" } else { "compiled" };
                log::info!("loaded {} ({from})", path.display());
                registry.register(plugin);
            }
            Err(e) => log::warn!("couldn't load {}: {e:#}", path.display()),
        }
    }
}

/// The app's folder for files it can make again, on this machine only:
/// `%LOCALAPPDATA%\Gausswerk` on Windows (the roaming data folder, where
/// eframe keeps the UI state, would be copied between machines with the
/// user's profile), `~/Library/Caches/Gausswerk` on macOS and
/// `$XDG_CACHE_HOME/gausswerk` (or `~/.cache/gausswerk`) elsewhere.
#[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
fn cache_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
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
