mod app;

use app::GausswerkApp;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    env_logger::init();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Gausswerk")
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Gausswerk",
        options,
        Box::new(|cc| Ok(Box::new(GausswerkApp::new(cc)))),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Debug).ok();

    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("gausswerk_canvas"))
            .expect("missing #gausswerk_canvas element")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#gausswerk_canvas is not a canvas");

        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(GausswerkApp::new(cc)))),
            )
            .await;

        if let Err(e) = result {
            log::error!("failed to start Gausswerk: {e:?}");
        }
    });
}
