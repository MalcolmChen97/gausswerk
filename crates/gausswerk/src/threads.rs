//! Work on other threads ([`gw_threads`]), waking the UI up when it's done.
//! Only where there are other threads (`cfg(threads)`, set by `build.rs`);
//! the single-threaded web build's callers do the work on the UI thread.

use eframe::egui;

/// Runs `work` on a new thread (see [`gw_threads::spawn`]), then asks `ctx`
/// for a repaint. If `work` panics, `crashed` is called first: natively on
/// the worker thread, on the web on the UI thread (a worker that traps can't
/// run anything more).
pub(crate) fn spawn(
    ctx: &egui::Context,
    work: impl FnOnce() + Send + 'static,
    crashed: impl FnOnce() + gw_threads::MaybeSend + 'static,
) {
    let ctx = ctx.clone();
    gw_threads::spawn(work, move |result| {
        if result.is_err() {
            crashed();
        }
        ctx.request_repaint();
    });
}
