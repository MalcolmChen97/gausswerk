//! Mouse look on the web. eframe's web backend ignores
//! `ViewportCommand::CursorGrab` and `CursorVisible` (it only logs them), so
//! this uses the browser's Pointer Lock API directly, and turns the mouse's
//! own movement (`movementX/Y`) into raw motion (`egui::Event::MouseMoved`),
//! as the desktop gets from the OS: it keeps coming while the pointer is
//! locked and its position stands still.

use std::cell::Cell;

use eframe::egui;
use eframe::wasm_bindgen::closure::Closure;
use eframe::wasm_bindgen::{JsCast as _, JsValue};

thread_local! {
    // The web app runs on one thread, so plain `Cell`s are enough to share
    // state with the event listeners.
    /// Movement since the last frame, in mouse counts (roughly pixels).
    static MOTION: Cell<egui::Vec2> = const { Cell::new(egui::Vec2::ZERO) };
    /// Whether the app wants the pointer locked, so a lock granted after the
    /// right button was let go is released again.
    static WANT_LOCK: Cell<bool> = const { Cell::new(false) };
    /// The lock gives unaccelerated movement (Chrome's `unadjustedMovement`),
    /// already in mouse counts.
    static UNADJUSTED: Cell<bool> = const { Cell::new(false) };
}

const CANVAS_ID: &str = "gausswerk_canvas";

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

/// Listens to the mouse's movement and the lock's changes, and keeps the
/// middle button from starting the browser's autoscroll (it orbits and
/// focuses here). Call once at start-up.
pub(crate) fn install() {
    let Some(page) = document() else {
        return;
    };
    let on_move = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(|event: web_sys::MouseEvent| {
        let locked = document().is_some_and(|d| d.pointer_lock_element().is_some());
        // Only while dragging or locked: frames run then, so nothing piles
        // up to arrive as a jump at the start of the next drag.
        if !locked && event.buttons() == 0 {
            return;
        }
        let mut delta = egui::vec2(event.movement_x() as f32, event.movement_y() as f32);
        if !(locked && UNADJUSTED.get()) {
            // CSS pixels: to device pixels, like the desktop's fallback.
            delta *= web_sys::window().map_or(1.0, |w| w.device_pixel_ratio()) as f32;
        }
        MOTION.set(MOTION.get() + delta);
    });
    let on_change = Closure::<dyn FnMut()>::new(|| {
        if !WANT_LOCK.get() {
            exit();
        }
    });
    // Chrome on Windows starts autoscroll on a middle press; eframe doesn't
    // prevent it (its `pointerdown` leaves the default alone).
    let on_down = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(|event: web_sys::MouseEvent| {
        if event.button() == 1 {
            event.prevent_default();
        }
    });
    let listen = |name, callback: &JsValue| {
        if let Err(e) = page.add_event_listener_with_callback(name, callback.unchecked_ref()) {
            log::warn!("can't listen to {name}: {e:?}");
        }
    };
    listen("mousemove", on_move.as_ref());
    listen("pointerlockchange", on_change.as_ref());
    listen("mousedown", on_down.as_ref());
    // The listeners live as long as the page: hand the closures to JS for good.
    on_move.forget();
    on_change.forget();
    on_down.forget();
}

/// Adds the movement since the last frame to `raw_input` as raw motion.
pub(crate) fn push_motion(raw_input: &mut egui::RawInput) {
    let motion = MOTION.take();
    if motion != egui::Vec2::ZERO {
        raw_input.events.push(egui::Event::MouseMoved(motion));
    }
}

/// Locks the pointer to the canvas and hides it, or releases it.
pub(crate) fn set_locked(lock: bool) {
    WANT_LOCK.set(lock);
    if lock {
        request();
    } else {
        exit();
    }
}

fn exit() {
    if let Some(document) = document()
        && document.pointer_lock_element().is_some()
    {
        document.exit_pointer_lock();
    }
}

/// Asks for the lock with unaccelerated movement where the browser has it
/// (Chrome: `requestPointerLock` then takes options and returns a promise),
/// else a plain lock (Firefox ignores the options and returns nothing).
fn request() {
    let Some(canvas) = document().and_then(|d| d.get_element_by_id(CANVAS_ID)) else {
        return;
    };
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"unadjustedMovement".into(), &true.into()).ok();
    let promise = js_sys::Reflect::get(&canvas, &"requestPointerLock".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|request| request.call1(&canvas, &options).ok())
        .and_then(|result| result.dyn_into::<js_sys::Promise>().ok());
    UNADJUSTED.set(false);
    let Some(promise) = promise else {
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let unadjusted = wasm_bindgen_futures::JsFuture::from(promise).await.is_ok();
        UNADJUSTED.set(unadjusted);
        // Unaccelerated movement isn't on every platform (nor is a lock
        // granted every time): try a plain one.
        if !unadjusted && WANT_LOCK.get() {
            canvas.request_pointer_lock();
        }
    });
}
