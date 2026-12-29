//! The app, as a library: [`Gausswerk`] runs it, with plugins of your own
//! beside the built-in ones, so a plugin can live in a repository of its own
//! with a small program that runs the app with it (docs/plugins/compiled-in.md, "In a
//! repository of your own"; `examples/with_plugin.rs` is one).
//! `src/main.rs` runs it as it is.
//!
//! Here are its start on the desktop and on the web's canvas, and the wgpu
//! device both ask for.

mod app;
#[cfg(all(target_arch = "wasm32", feature = "automation"))]
mod automation;
#[cfg(target_arch = "wasm32")]
mod frames_in_flight;
// The web app's window icon is the favicon (`assets/icon.ico`); both
// show the logo on the welcome screen.
mod icon;
#[cfg(target_arch = "wasm32")]
mod leaving;
mod lighting;
mod loader;
#[cfg(target_arch = "wasm32")]
mod pointer_lock;
mod theme;
mod threads;
#[cfg(windows)]
mod trackpad;
mod viewport;
mod walk;
#[cfg(target_arch = "wasm32")]
mod web_files;
#[cfg(windows)]
mod wheel_ctrl;
#[cfg(target_arch = "wasm32")]
mod wheel_momentum;

use std::sync::Arc;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use gw_plugin_api::{Plugin, Registry};

use self::app::GausswerkApp;

/// The app before it starts: the plugins it will have. By default, those
/// built in: the plugin crates whose Cargo features are on.
///
/// `Gausswerk::default().plugin(my_plugin::plugin()).run()` is all a
/// program's `main` needs, on the desktop and the web.
pub struct Gausswerk {
    registry: Registry,
}

impl Default for Gausswerk {
    fn default() -> Self {
        Self {
            registry: app::plugins::registry(),
        }
    }
}

impl Gausswerk {
    /// Adds a plugin, as the built-in ones are added. The order plugins are
    /// added in places nothing: their tools, panels and menu items say where
    /// they go.
    #[must_use]
    pub fn plugin(mut self, plugin: impl Plugin + 'static) -> Self {
        self.registry.register(app::plugin_commands::Shown(plugin));
        self
    }

    /// Runs the app: on the desktop until its window is closed; on the web
    /// it starts in the page's `#gausswerk_canvas` and this returns at once.
    /// It opens the file named on the command line, sets up logging and, in
    /// release builds, shows a panic in a dialog.
    ///
    /// # Errors
    ///
    /// If the app can't start on the desktop (no usable GPU, no window),
    /// which it has then shown in a dialog too. On the web the page says so.
    pub fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        start(self.registry)
    }
}

/// Asks for the adapter's full buffer size limits: the defaults (128 MiB per
/// storage binding) cap scenes at ~5M splats. Also for blending into 32-bit
/// float targets where the adapter can (capture views' depth maps,
/// `gw_render::views`, are more precise with it), and for primitive
/// indices in fragment shaders.
fn request_device_capabilities(setup: &mut WgpuSetupCreateNew) {
    // Wrap the existing descriptor function and adjust its result.
    let default_descriptor = Arc::clone(&setup.device_descriptor);
    setup.device_descriptor = Arc::new(move |adapter| {
        let mut desc = default_descriptor(adapter);
        // Where the adapter has it, highlights mark faces by bitset
        // (`gw_render::HighlightFaces::Bits`).
        let wanted =
            eframe::wgpu::Features::FLOAT32_BLENDABLE | eframe::wgpu::Features::PRIMITIVE_INDEX;
        desc.required_features |= adapter.features() & wanted;
        let available = adapter.limits();
        desc.required_limits.max_buffer_size = available.max_buffer_size;
        desc.required_limits.max_storage_buffer_binding_size =
            available.max_storage_buffer_binding_size;
        desc
    });
}

/// eframe's wgpu setup with [`request_device_capabilities`].
fn wgpu_options() -> WgpuConfiguration {
    let mut config = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        request_device_capabilities(setup);
    }
    config
}

/// See [`Gausswerk::run`].
#[cfg(not(target_arch = "wasm32"))]
fn start(registry: Registry) -> Result<(), Box<dyn std::error::Error>> {
    // Unless RUST_LOG says otherwise: errors, and the sandboxed plugins'
    // warnings, which carry what a plugin writes to stderr (a panic's
    // message) and why one of its parts was left out.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("error,gw_plugin_wasm=warn"),
    )
    .init();
    // Release builds have no console to print a panic to (see
    // `src/main.rs`), and Windows logs nothing for one (it's an orderly exit,
    // not a crash), so show it and keep it in a file, with its backtrace,
    // instead of vanishing without a word.
    if cfg!(not(debug_assertions)) {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            default_hook(info);
            let kept = keep_crash(&info.to_string());
            let kept = kept.map_or(String::new(), |path| {
                format!("\n\nWritten to {}.", path.display())
            });
            show_error(&format!("Gausswerk crashed.\n\n{info}{kept}"));
        }));
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(concat!("Gausswerk ", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1280.0, 800.0])
            .with_drag_and_drop(true)
            .with_icon(eframe::egui::IconData {
                rgba: icon::window_rgba(),
                width: icon::WINDOW_ICON_SIZE,
                height: icon::WINDOW_ICON_SIZE,
            }),
        wgpu_options: wgpu_options(),
        #[cfg(windows)]
        event_loop_builder: Some(Box::new(wheel_ctrl::install)),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Gausswerk",
        options,
        Box::new(|cc| Ok(Box::new(GausswerkApp::new(cc, registry)))),
    );
    // E.g. no usable GPU, or the window couldn't be created.
    if let Err(e) = &result {
        log::error!("failed to start Gausswerk: {e}");
        show_error(&format!("Gausswerk could not start.\n\n{e}"));
    }
    Ok(result?)
}

/// The app's folder for this machine's files (a cache, the last crash):
/// `%LOCALAPPDATA%\Gausswerk` on Windows (the roaming data folder, where
/// eframe keeps the UI state, would be copied between machines with the
/// user's profile), `~/Library/Caches/Gausswerk` on macOS and
/// `$XDG_CACHE_HOME/gausswerk` (or `~/.cache/gausswerk`) elsewhere.
#[cfg(not(target_arch = "wasm32"))]
fn local_dir() -> Option<std::path::PathBuf> {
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

/// Writes a panic's `message`, the version and a backtrace to
/// `last-crash.txt` in [`local_dir`], replacing the one before: its
/// modified time says when. Returns where, if it could.
#[cfg(not(target_arch = "wasm32"))]
fn keep_crash(message: &str) -> Option<std::path::PathBuf> {
    let dir = local_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("last-crash.txt");
    let thread = std::thread::current();
    let text = format!(
        "Gausswerk {}, thread {}\n\n{message}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        thread.name().unwrap_or("unnamed"),
        std::backtrace::Backtrace::force_capture(),
    );
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// Shows `message` in a native error dialog and waits until it is closed.
#[cfg(not(target_arch = "wasm32"))]
fn show_error(message: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Gausswerk")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// See [`Gausswerk::run`].
#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the desktop's can fail, and `run` is one for both"
)]
fn start(registry: Registry) -> Result<(), Box<dyn std::error::Error>> {
    use eframe::wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Debug).ok();
    // Before anything uses rayon: the UI thread's parallel loops get workers.
    gw_threads::start();
    pointer_lock::install();
    wheel_momentum::install();
    leaving::install();

    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("gausswerk_canvas"))
            .expect("missing #gausswerk_canvas element")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#gausswerk_canvas is not a canvas");

        let options = eframe::WebOptions {
            wgpu_options: wgpu_options(),
            ..Default::default()
        };
        // On the page's own thread. In a worker, the interface would be drawn by
        // the thread that does the work all the same, so only the browser's page
        // around it would stay responsive, and eframe's web runner, which reads
        // the document in every frame, would need one of the app's in its place.
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(|cc| {
                    #[cfg(feature = "automation")]
                    automation::install(&cc.egui_ctx);
                    frames_in_flight::install(cc);
                    Ok(Box::new(GausswerkApp::new(cc, registry)))
                }),
            )
            .await;

        match result {
            Ok(()) => {
                if let Some(loading) = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.get_element_by_id("gausswerk_loading"))
                {
                    loading.remove();
                }
            }
            Err(e) => {
                log::error!("failed to start Gausswerk: {e:?}");
                show_load_failure(&e);
            }
        }
    });
    Ok(())
}

/// Shows why the app couldn't start on the loading screen, through the
/// page's `gausswerkLoadFailed` (index.html).
#[cfg(target_arch = "wasm32")]
fn show_load_failure(error: &eframe::wasm_bindgen::JsValue) {
    use eframe::wasm_bindgen::JsCast as _;

    let message = error
        .as_string()
        .or_else(|| error.dyn_ref::<js_sys::Error>().map(|e| e.message().into()))
        .unwrap_or_else(|| format!("{error:?}"));
    let Some(window) = web_sys::window() else {
        return;
    };
    let report = js_sys::Reflect::get(&window, &"gausswerkLoadFailed".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(report) = report {
        report.call1(&window, &message.into()).ok();
    }
}
