//! Keep Faint Splats Out: while it's checked, every edit is answered with
//! one that takes the faint splats out of the selection (`events.on-event`),
//! whatever selected them. The answer joins the edit's undo step, so one
//! undo takes both back, and it's told as no event, so it isn't answered in
//! turn.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use gausswerk_plugin::prelude::*;

static ON: AtomicBool = AtomicBool::new(false);

/// The menu item's handle, for its check.
static ITEM: Mutex<Option<MenuItem>> = Mutex::new(None);

/// Keeps the menu item's handle, unchecked.
pub fn keep(item: MenuItem) {
    item.set_checked(Some(false));
    *ITEM.lock().unwrap() = Some(item);
}

/// Turns it on or off. On, it starts with the selection there is.
pub fn toggle(doc: &Document) -> Result<(), String> {
    let on = !ON.fetch_xor(true, Ordering::Relaxed);
    if let Some(item) = &*ITEM.lock().unwrap() {
        item.set_checked(Some(on));
    }
    if on { leave_out(doc) } else { Ok(()) }
}

pub fn hear(happened: &Happened, doc: Option<&Document>) -> Result<(), String> {
    match (happened, doc) {
        (Happened::Edited(_), Some(doc)) if ON.load(Ordering::Relaxed) => leave_out(doc),
        _ => Ok(()),
    }
}

fn leave_out(doc: &Document) -> Result<(), String> {
    // Most edits select nothing: don't read every opacity for them.
    if doc.selected_count() == 0 {
        return Ok(());
    }
    selecting::select(
        &SplatSet::Indices(crate::menu::faint(doc)),
        SelectionMode::Subtract,
        "Leave Out Faint Splats",
    )
}
