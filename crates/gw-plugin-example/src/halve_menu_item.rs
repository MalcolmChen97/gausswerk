//! A menu item with a shortcut: Edit → Halve Selection (Alt+T) keeps a
//! random half of the selection selected, like the Thin Out panel set to
//! 50 %.
//!
//! Menu items are for one-shot commands. The app greys one out while
//! [`MenuItem::enabled`] is false, and runs [`MenuItem::run`] when it's
//! clicked or its shortcut is pressed. Like panels, they get an
//! [`EditorContext`] and edit through `ctx.edit`.

use gw_plugin_api::egui::{Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{EditorContext, Menu, MenuItem, Progress};

use crate::thin_out;

#[derive(Default)]
pub struct HalveSelection {
    /// A new seed each time, so halving twice keeps a quarter.
    runs: u32,
}

impl MenuItem for HalveSelection {
    fn name(&self) -> &str {
        "Halve Selection"
    }

    fn menu(&self) -> Menu {
        Menu::Edit
    }

    /// Items of a group are listed together; a plugin's own group keeps its
    /// items apart from the built-in ones.
    fn group(&self) -> &str {
        "example"
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        Some(KeyboardShortcut::new(Modifiers::ALT, Key::T))
    }

    fn hint(&self) -> Option<&str> {
        Some("Keeps a random half of the selected splats selected.")
    }

    fn disabled_hint(&self) -> Option<&str> {
        Some("Select some splats first.")
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && ctx.counts().selected > 0
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        self.runs += 1;
        // Run here and now rather than as a job: a progress nobody watches
        // or cancels.
        if let Ok(Some(edit)) = thin_out(ctx.document(), 0.5, self.runs, &Progress::default()) {
            ctx.edit("Halve Selection", edit);
        }
    }
}
