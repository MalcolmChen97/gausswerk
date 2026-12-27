//! Keeps the web app from drawing frames faster than the GPU finishes them.
//!
//! A browser asks for a frame each time the screen refreshes, however far
//! behind the GPU is, and Chrome lets four or five queue up: the picture then
//! trails the pointer by as many. They stay queued after a single slow frame
//! too, as the GPU gets only as much time as new frames take up. On the desktop
//! the surface limits them (`desired_maximum_frame_latency`), which browsers
//! ignore.
//!
//! So a frame waits for the screen's next refresh while [`MOST`] are on the GPU.
//! All of it waits, input and interface included: with the scene alone left
//! out, the overlays drawn by the interface would run ahead of it. eframe has
//! no say in when its frames run, so the browser's function it asks for them
//! with is replaced (`frames_in_flight.js`).

use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use eframe::wasm_bindgen;
use eframe::wasm_bindgen::prelude::*;

/// How many frames may be on the GPU at once. With one, the GPU has nothing
/// to do from the end of a frame to the screen's next refresh, which halves the
/// frame rate where a frame takes a little longer than a refresh.
const MOST: u32 = 2;

#[wasm_bindgen(module = "/src/frames_in_flight.js")]
extern "C" {
    fn hold_frames(behind: &JsValue, ran: &JsValue);
}

/// Call once at start-up.
pub(crate) fn install(cc: &eframe::CreationContext<'_>) {
    let Some(render_state) = &cc.wgpu_render_state else {
        return;
    };
    let queue = render_state.queue.clone();
    let ctx = cc.egui_ctx.clone();
    // Atomic for wgpu's callback, which must be `Send`; it runs on the page too.
    let in_flight = Arc::new(AtomicU32::new(0));
    let sent = Arc::clone(&in_flight);
    let asked = queue.clone();
    let behind = Closure::<dyn Fn() -> bool>::new(move || {
        let behind = in_flight.load(Relaxed) >= MOST;
        if behind {
            // Firefox looks whether the GPU is done when it's given work, and
            // otherwise about ten times a second: with nothing submitted, a
            // frame would be held back that long.
            asked.submit([]);
        }
        behind
    });
    // eframe asks for a frame at every refresh and draws only those egui
    // wants: egui's count tells them apart.
    let mut drawn = ctx.cumulative_frame_nr();
    let ran = Closure::<dyn FnMut()>::new(move || {
        let frame = ctx.cumulative_frame_nr();
        if frame != std::mem::replace(&mut drawn, frame) {
            sent.fetch_add(1, Relaxed);
            let sent = Arc::clone(&sent);
            queue.on_submitted_work_done(move || {
                sent.fetch_sub(1, Relaxed);
            });
        }
    });
    // They're called as long as the page lives: hand them to JS for good.
    hold_frames(&behind.into_js_value(), &ran.into_js_value());
}
