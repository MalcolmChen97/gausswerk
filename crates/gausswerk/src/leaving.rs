//! Leaving the web app with work that would be lost: closing its tab,
//! reloading, or going to another page. Only the browser can ask then, in its
//! own words and without a Save button, and it doesn't say what was answered.
//! Natively the app asks itself (`GausswerkApp::check_close`).

use std::cell::Cell;

use eframe::wasm_bindgen::JsCast as _;
use eframe::wasm_bindgen::closure::Closure;

thread_local! {
    // The listener runs on the page's thread, as the app does.
    /// Whether leaving would lose something.
    static WOULD_LOSE: Cell<bool> = const { Cell::new(false) };
}

/// Whether the browser is to ask before the page goes. It may go between two
/// frames, so each frame says.
pub(crate) fn would_lose(work: bool) {
    WOULD_LOSE.set(work);
}

/// Has the browser ask when it's needed. Call once at start-up.
pub(crate) fn install() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let on_leave = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        if WOULD_LOSE.get() {
            // What makes the browser ask.
            event.prevent_default();
        }
    });
    let listening =
        window.add_event_listener_with_callback("beforeunload", on_leave.as_ref().unchecked_ref());
    if let Err(e) = listening {
        log::warn!("can't listen to beforeunload: {e:?}");
    }
    // The listener lives as long as the page: hand the closure to JS for good.
    on_leave.forget();
}
