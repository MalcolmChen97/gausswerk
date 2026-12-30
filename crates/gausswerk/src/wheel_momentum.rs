//! A trackpad's glide in browsers. After the fingers are lifted they go on
//! sending wheel events, for pages to coast to a stop, but the camera is to
//! stop with the fingers, as it does natively. Chrome and Edge mark those
//! events (`WheelEvent.momentum`, since 151). The others don't say, so there
//! the camera glides.

use std::cell::Cell;

use eframe::wasm_bindgen::JsCast as _;
use eframe::wasm_bindgen::closure::Closure;

thread_local! {
    // The listener runs on the page's thread, as the app does.
    /// Whether the pointer is over the viewport.
    static OVER_VIEWPORT: Cell<bool> = const { Cell::new(false) };
}

/// Lists and panels keep their glide.
pub(crate) fn over_viewport(over: bool) {
    OVER_VIEWPORT.set(over);
}

/// Whether the pointer was over the viewport in the last frame.
pub(crate) fn is_over_viewport() -> bool {
    OVER_VIEWPORT.get()
}

/// Keeps the glide over the viewport from eframe, whose events don't tell it
/// from the fingers. Call once at start-up.
pub(crate) fn install() {
    let Some(page) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };
    let on_wheel = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        // `undefined` where the browser doesn't have it.
        let momentum = js_sys::Reflect::get(&event, &"momentum".into());
        if OVER_VIEWPORT.get() && momentum.is_ok_and(|momentum| momentum.is_truthy()) {
            event.stop_propagation();
            event.prevent_default();
        }
    });
    let options = web_sys::AddEventListenerOptions::new();
    // On its way down to the canvas, where eframe listens.
    options.set_capture(true);
    // A page's wheel listeners can't prevent anything unless they say so.
    options.set_passive(false);
    let listening = page.add_event_listener_with_callback_and_add_event_listener_options(
        "wheel",
        on_wheel.as_ref().unchecked_ref(),
        &options,
    );
    if let Err(e) = listening {
        log::warn!("can't listen to wheel: {e:?}");
    }
    // The listener lives as long as the page: hand the closure to JS for good.
    on_wheel.forget();
}
