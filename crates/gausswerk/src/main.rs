// Release builds are GUI programs on Windows: no console window opens next to
// the app. Debug builds keep the console for log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(all(target_arch = "wasm32", feature = "automation"))]
mod automation;
// The web app's icon is the favicon (`assets/icon.ico`).
#[cfg(not(target_arch = "wasm32"))]
mod icon;
mod lighting;
mod loader;
#[cfg(target_arch = "wasm32")]
mod pointer_lock;
mod theme;
#[cfg(threads)]
mod threads;
mod viewport;
mod walk;

use std::sync::Arc;

use app::GausswerkApp;
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};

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

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    // Unless RUST_LOG says otherwise: errors, and the sandboxed plugins'
    // warnings, which carry what a plugin writes to stderr (a panic's
    // message) and why one of its parts was left out.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("error,gw_plugin_wasm=warn"),
    )
    .init();
    // Release builds have no console to print a panic to (see the top of
    // this file), so show it instead of vanishing without a word.
    if cfg!(not(debug_assertions)) {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            default_hook(info);
            show_error(&format!("Gausswerk crashed.\n\n{info}"));
        }));
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(concat!("Gausswerk ", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1280.0, 800.0])
            .with_drag_and_drop(true)
            .with_icon(eframe::egui::IconData {
                rgba: icon::rgba(icon::WINDOW_ICON_SIZE),
                width: icon::WINDOW_ICON_SIZE,
                height: icon::WINDOW_ICON_SIZE,
            }),
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Gausswerk",
        options,
        Box::new(|cc| Ok(Box::new(GausswerkApp::new(cc)))),
    );
    // E.g. no usable GPU, or the window couldn't be created.
    if let Err(e) = &result {
        log::error!("failed to start Gausswerk: {e}");
        show_error(&format!("Gausswerk could not start.\n\n{e}"));
    }
    result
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

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Debug).ok();
    // In the threaded build a plugin's formats and jobs run on a worker
    // apart (gw-threads' `spawn_apart`): an instance of this module on a
    // memory of its own, which starts here too, but has no page to run.
    if web_sys::window().is_none() {
        return;
    }
    // Before anything uses rayon: in the threaded build, the UI thread's
    // parallel loops get workers.
    gw_threads::start();
    pointer_lock::install();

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
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(|cc| {
                    #[cfg(feature = "automation")]
                    automation::install(&cc.egui_ctx);
                    Ok(Box::new(GausswerkApp::new(cc)))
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
