//! Plugins' menu items ([`gw_plugin_api::MenuItem`]): drawn into the app's
//! menus, and run by their shortcuts.

use eframe::egui;
use gw_plugin_api::{Menu, MenuItem};

use super::GausswerkApp;

/// The order to list `items` of `menu` in: by group (groups in the order
/// their first item was registered), then in registration order. Indices
/// into `items`, `None` between groups.
fn layout(items: &[Box<dyn MenuItem>], menu: Menu) -> Vec<Option<usize>> {
    let mut groups: Vec<&str> = Vec::new();
    for item in items.iter().filter(|i| i.menu() == menu) {
        if !groups.contains(&item.group()) {
            groups.push(item.group());
        }
    }
    let mut out = Vec::new();
    for group in groups {
        if !out.is_empty() {
            out.push(None);
        }
        out.extend(
            items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.menu() == menu && i.group() == group)
                .map(|(index, _)| Some(index)),
        );
    }
    out
}

/// Whether `shortcut` was pressed with exactly its modifiers (`consume_shortcut`
/// alone takes H for Shift+H or Alt+H), and if so consumes it. By the key
/// event's own modifiers, as `consume_shortcut` checks them.
pub(super) fn consume_exact(ctx: &egui::Context, shortcut: egui::KeyboardShortcut) -> bool {
    ctx.input_mut(|i| {
        let exact = i.events.iter().any(|e| {
            matches!(e, egui::Event::Key { key, pressed: true, modifiers, .. }
                if *key == shortcut.logical_key && modifiers.matches_exact(shortcut.modifiers))
        });
        exact && i.consume_shortcut(&shortcut)
    })
}

/// Whether a key moves the camera while flying, where its shortcuts
/// mustn't fire: the letters (WASD, QE; speed keys are modifiers).
fn is_fly_key(key: egui::Key) -> bool {
    key.name().len() == 1 && key.name().chars().all(|c| c.is_ascii_alphabetic())
}

impl GausswerkApp {
    /// Draws the plugins' items of `menu`, after a separator if there are any.
    pub(super) fn menu_items_ui(&mut self, ui: &mut egui::Ui, menu: Menu) {
        let order = layout(self.registry.menu_items_mut(), menu);
        if order.is_empty() {
            return;
        }
        ui.separator();
        let camera = self.camera_focus();
        let busy = self.pending_selection.is_some();
        let mut editor = match (&self.document, self.frame_target) {
            (Some(doc), Some(target)) => Some(editor_context!(
                self,
                doc,
                target,
                camera,
                busy,
                &mut self.frame_actions
            )),
            _ => None,
        };
        let items = self.registry.menu_items_mut();
        for entry in order {
            let Some(i) = entry else {
                ui.separator();
                continue;
            };
            let item = &mut items[i];
            let enabled = editor.as_ref().is_some_and(|e| item.enabled(e));
            let mut button = egui::Button::new(item.name());
            if let Some(shortcut) = item.shortcut() {
                button = button.shortcut_text(ui.ctx().format_shortcut(&shortcut));
            }
            let mut response = ui.add_enabled(enabled, button);
            if let Some(hint) = item.hint() {
                response = response.on_hover_text(hint);
            }
            if let Some(hint) = item.disabled_hint() {
                response = response.on_disabled_hover_text(hint);
            }
            if response.clicked()
                && let Some(editor) = &mut editor
            {
                item.run(editor);
                ui.close();
            }
        }
    }

    /// Runs the menu items whose shortcuts were pressed (with exactly their
    /// modifiers, see [`consume_exact`]).
    pub(super) fn menu_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let flying = ctx.input(|i| i.pointer.secondary_down());
        let camera = self.camera_focus();
        let busy = self.pending_selection.is_some();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            return;
        };
        let mut editor = editor_context!(self, doc, target, camera, busy, &mut self.frame_actions);
        for item in self.registry.menu_items_mut() {
            let Some(shortcut) = item.shortcut() else {
                continue;
            };
            if flying && is_fly_key(shortcut.logical_key) {
                continue;
            }
            if consume_exact(ctx, shortcut) && item.enabled(&editor) {
                item.run(&mut editor);
            }
        }
    }

    /// The menu items' shortcuts, for the Controls window: (keys, name).
    pub(super) fn menu_shortcut_rows(&mut self, ctx: &egui::Context) -> Vec<(String, String)> {
        self.registry
            .menu_items_mut()
            .iter()
            .filter_map(|item| {
                let keys = ctx.format_shortcut(&item.shortcut()?);
                Some((keys, item.name().to_owned()))
            })
            .collect()
    }

    /// Runs the menu item named `name` as if clicked (its edit is made at the
    /// end of the next frame). For tests.
    #[cfg(test)]
    pub(super) fn run_menu_item(&mut self, name: &str) {
        let camera = self.camera_focus();
        let busy = self.pending_selection.is_some();
        let target = self.transform_target();
        let (Some(doc), Some(target)) = (&self.document, target) else {
            return;
        };
        let mut editor = editor_context!(self, doc, target, camera, busy, &mut self.frame_actions);
        let item = self
            .registry
            .menu_items_mut()
            .iter_mut()
            .find(|i| i.name() == name)
            .unwrap_or_else(|| panic!("no menu item {name}"));
        if item.enabled(&editor) {
            item.run(&mut editor);
        }
    }
}
