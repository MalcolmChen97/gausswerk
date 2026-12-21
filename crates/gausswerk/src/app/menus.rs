//! Plugins' menu items ([`gw_plugin_api::MenuItem`]): drawn into the app's
//! menus, and run by their shortcuts.

use eframe::egui;
use gw_plugin_api::{ClipboardCommand, EditorContext, Menu, MenuItem};

use super::GausswerkApp;

/// The menu items, as indices into `items`, by their place: their
/// [`gw_plugin_api::MenuAbout::order`], then their names.
pub(super) fn item_order(items: &[Box<dyn MenuItem>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_cached_key(|&i| {
        let about = items[i].about();
        (about.order, about.name.to_owned())
    });
    order
}

/// The order to list `items` of `menu` in: each group where its first
/// item is, its items together, in [`item_order`]. Indices into `items`,
/// `None` between groups.
fn layout(items: &[Box<dyn MenuItem>], menu: Menu) -> Vec<Option<usize>> {
    let in_menu: Vec<usize> = item_order(items)
        .into_iter()
        .filter(|&i| items[i].about().menu == menu)
        .collect();
    let mut groups: Vec<&str> = Vec::new();
    for &i in &in_menu {
        let group = items[i].about().group;
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let mut out = Vec::new();
    for group in groups {
        if !out.is_empty() {
            out.push(None);
        }
        out.extend(
            (in_menu.iter())
                .filter(|&&i| items[i].about().group == group)
                .map(|&i| Some(i)),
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

/// Whether a key's shortcuts mustn't fire while flying: the letters move the
/// camera (WASD, QE; speed keys are modifiers), and the digits (standard
/// views) would turn it mid-flight.
fn is_fly_key(key: egui::Key) -> bool {
    key.name().len() == 1 && key.name().chars().all(|c| c.is_ascii_alphanumeric())
}

/// The menu's name in the menu bar.
pub(super) fn label(menu: Menu) -> &'static str {
    match menu {
        Menu::File => "File",
        Menu::Edit => "Edit",
        Menu::View => "View",
    }
}

/// The keys an item runs on, if any: its shortcut, or its clipboard command's.
pub(super) fn item_shortcut(item: &dyn MenuItem) -> Option<egui::KeyboardShortcut> {
    item.about()
        .shortcut
        .or_else(|| item.about().clipboard.map(ClipboardCommand::shortcut))
}

/// What a disabled item waits for: the document to be editable again, or
/// what the item itself says (its `disabled_hint`).
pub(super) fn why_disabled(item: &dyn MenuItem, editor: Option<&EditorContext<'_>>) -> String {
    match editor {
        None => "Open a file first.".into(),
        Some(editor) => editor
            .why_no_edit()
            .or_else(|| {
                Some(item.about().why_disabled)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Not available now.".into()),
    }
}

/// Draws one item: a checkbox for an on/off setting, else a button. Runs it
/// when clicked.
fn item_ui(ui: &mut egui::Ui, item: &mut dyn MenuItem, editor: &mut Option<EditorContext<'_>>) {
    let enabled = editor.as_ref().is_some_and(|e| item.enabled(e));
    let keys = item_shortcut(item).map(|s| ui.ctx().format_shortcut(&s));
    let checked = editor.as_ref().and_then(|e| item.checked(e));
    let mut response = match checked {
        Some(mut on) => {
            // A checkbox has no shortcut column: the keys go in its label.
            let label = match &keys {
                Some(keys) => format!("{} ({keys})", item.about().name),
                None => item.about().name.to_owned(),
            };
            ui.add_enabled(enabled, egui::Checkbox::new(&mut on, label))
        }
        None => {
            let mut button = egui::Button::new(item.about().name);
            if let Some(keys) = keys {
                button = button.shortcut_text(keys);
            }
            ui.add_enabled(enabled, button)
        }
    };
    if let Some(hint) = Some(item.about().description).filter(|s| !s.is_empty()) {
        response = response.on_hover_text(hint);
    }
    if !enabled {
        response = response.on_disabled_hover_text(why_disabled(item, editor.as_ref()));
    }

    if response.clicked()
        && let Some(editor) = editor
    {
        item.run(editor);
        ui.close();
    }
}

/// The items with a button in the selection bar
/// ([`gw_plugin_api::MenuAbout::selection_bar`]), as indices into `items`, by the buttons'
/// order. The sort is stable, so ties keep registration order.
pub(super) fn bar_items(items: &[Box<dyn MenuItem>]) -> Vec<usize> {
    let mut bar: Vec<(i32, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(k, i)| Some((i.about().selection_bar?.order, k)))
        .collect();
    bar.sort_by_key(|&(order, _)| order);
    bar.into_iter().map(|(_, k)| k).collect()
}

impl GausswerkApp {
    /// Draws the selection bar's items that aren't in `menu` as menu
    /// entries: what a menu showing all of `menu` lacks of them.
    pub(super) fn bar_items_ui(&mut self, ui: &mut egui::Ui, menu: Menu) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let mut editor = match (self.session.document(), self.target.frame) {
            (Some(doc), Some(target)) => {
                Some(
                    self.shared
                        .context(doc, busy, target, camera, &mut self.frame_actions),
                )
            }
            _ => None,
        };
        let items = self.registry.menu_items_mut();
        for k in bar_items(items) {
            if items[k].about().menu != menu {
                item_ui(ui, items[k].as_mut(), &mut editor);
            }
        }
    }

    /// Draws the plugins' items of `menu`, after a separator if there are any.
    pub(super) fn menu_items_ui(&mut self, ui: &mut egui::Ui, menu: Menu) {
        let order = layout(self.registry.menu_items_mut(), menu);
        if order.is_empty() {
            return;
        }
        ui.separator();
        let camera = self.camera_focus();
        let busy = self.busy();
        let mut editor = match (self.session.document(), self.target.frame) {
            (Some(doc), Some(target)) => {
                Some(
                    self.shared
                        .context(doc, busy, target, camera, &mut self.frame_actions),
                )
            }
            _ => None,
        };
        let items = self.registry.menu_items_mut();
        let mut submenus_shown: Vec<String> = Vec::new();
        for entry in order {
            let Some(i) = entry else {
                ui.separator();
                continue;
            };
            let Some(submenu) = items[i].about().submenu.map(str::to_owned) else {
                item_ui(ui, items[i].as_mut(), &mut editor);
                continue;
            };
            // The whole submenu goes where its first item is.
            if submenus_shown.contains(&submenu) {
                continue;
            }
            ui.menu_button(&submenu, |ui| {
                for k in item_order(items) {
                    let item = &mut items[k];
                    if item.about().menu == menu && item.about().submenu == Some(submenu.as_str()) {
                        item_ui(ui, item.as_mut(), &mut editor);
                    }
                }
            });
            submenus_shown.push(submenu);
        }
    }

    /// Runs the menu items whose shortcuts were pressed (with exactly their
    /// modifiers, see [`consume_exact`]), and those answering the platform's
    /// copy, cut and paste.
    pub(super) fn menu_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let flying = ctx.input(|i| i.pointer.secondary_down());
        // Copy, cut and paste arrive as events, not key presses (egui maps the
        // platform's shortcuts to them).
        let clipboard: Vec<(ClipboardCommand, Option<String>)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Copy => Some((ClipboardCommand::Copy, None)),
                    egui::Event::Cut => Some((ClipboardCommand::Cut, None)),
                    egui::Event::Paste(text) => Some((ClipboardCommand::Paste, Some(text.clone()))),
                    _ => None,
                })
                .collect()
        });
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (self.session.document(), self.target.frame) else {
            return;
        };
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let mut refused = false;
        for item in self.registry.menu_items_mut() {
            if let Some(command) = item.about().clipboard {
                for (_, pasted) in clipboard.iter().filter(|(c, _)| *c == command) {
                    // `with_pasted` takes the context by value, and the
                    // assignment hands it back to `editor`.
                    editor = editor.with_pasted(pasted.as_deref());
                    if item.enabled(&editor) {
                        item.run(&mut editor);
                    }
                    editor = editor.with_pasted(None);
                }
            }
            // `any` stops at the first key pressed, so one press runs it once.
            let pressed = item
                .about()
                .shortcut
                .iter()
                .chain(item.about().alt_shortcuts)
                .filter(|s| !(flying && is_fly_key(s.logical_key)))
                .any(|&s| consume_exact(ctx, s));
            if pressed && item.enabled(&editor) {
                item.run(&mut editor);
            } else if pressed {
                refused |= editor.why_no_edit().is_some();
            }
        }
        if refused {
            self.refused_edit();
        }
    }

    /// The menu items' shortcuts, for the Controls window: (menu, keys, name).
    pub(super) fn menu_shortcut_rows(
        &mut self,
        ctx: &egui::Context,
    ) -> Vec<(Menu, String, String)> {
        self.registry
            .menu_items_mut()
            .iter()
            .filter_map(|item| {
                let main = item_shortcut(item.as_ref())?;
                let keys = std::iter::once(&main)
                    .chain(item.about().alt_shortcuts)
                    .map(|s| ctx.format_shortcut(s))
                    .collect::<Vec<_>>()
                    .join(" / ");
                Some((item.about().menu, keys, item.about().name.to_owned()))
            })
            .collect()
    }

    /// Runs the one-click action `name` picked on the tools rail
    /// ([`gw_plugin_api::MenuAbout::role`]).
    pub(super) fn run_rail_action(&mut self, name: &str) {
        self.run_menu_item(name);
    }

    /// Runs the menu item named `name` as if clicked, if it's enabled (its
    /// edit is made at the end of the frame).
    pub(super) fn run_menu_item(&mut self, name: &str) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let target = self.transform_target();
        let (Some(doc), Some(target)) = (self.session.document(), target) else {
            return;
        };
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let item = self
            .registry
            .menu_items_mut()
            .iter_mut()
            .find(|i| i.about().name == name)
            .unwrap_or_else(|| panic!("no menu item {name}"));
        if item.enabled(&editor) {
            item.run(&mut editor);
        }
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::{EditorContext, Menu, MenuAbout, MenuItem};

    use super::layout;

    struct Item {
        name: &'static str,
        group: &'static str,
        order: i32,
    }

    impl MenuItem for Item {
        fn about(&self) -> MenuAbout<'_> {
            MenuAbout {
                group: self.group,
                order: self.order,
                ..MenuAbout::new(self.name, Menu::Edit)
            }
        }

        fn run(&mut self, _ctx: &mut EditorContext<'_>) {}
    }

    /// A menu lists its items by the order they give, then by name, each
    /// group where its first item is, whatever order they were registered
    /// in.
    #[test]
    fn menu_items_are_placed_by_their_order_not_registration() {
        let mut items = vec![
            ("Paste", "clipboard", 20),
            ("Crop", "crop", 500),
            ("Zebra", "select", i32::MAX),
            ("Select All", "select", 100),
            ("Cut", "clipboard", 0),
            ("Apple", "select", i32::MAX),
            ("Grow", "select", 140),
        ];
        let listed = |items: &[(&'static str, &'static str, i32)]| {
            let boxed: Vec<Box<dyn MenuItem>> = (items.iter())
                .map(|&(name, group, order)| -> Box<dyn MenuItem> {
                    Box::new(Item { name, group, order })
                })
                .collect();
            (layout(&boxed, Menu::Edit).into_iter())
                .map(|entry| entry.map(|i| items[i].0))
                .collect::<Vec<_>>()
        };
        let expected = [
            Some("Cut"),
            Some("Paste"),
            None,
            Some("Select All"),
            Some("Grow"),
            Some("Apple"),
            Some("Zebra"),
            None,
            Some("Crop"),
        ];
        assert_eq!(listed(&items), expected);
        items.reverse();
        assert_eq!(listed(&items), expected);
    }
}
