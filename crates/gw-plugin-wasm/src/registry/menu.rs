//! The menu items a plugin adds: what's kept of each, and the `menu-item`
//! handle that sets it up.

use gw_plugin_api::names::shortcut_named;
use gw_plugin_api::{ClipboardCommand, Menu, Role, egui};

use super::{Keywords, MenuItemHandle, named, role_named};
use crate::bindings::gausswerk::plugin::registry::HostMenuItem;
use crate::engine::{self, HostResult, Resource};
use crate::host::State;
use crate::manifest::check_item_id;
use crate::settings::view;

/// The longest name of a group or a submenu, in characters.
const MAX_GROUP: usize = 100;

/// A menu item the plugin added.
#[derive(Clone, Debug)]
pub(crate) struct MenuItemSpec {
    pub id: String,
    pub menu: Menu,
    /// The submenu of `menu` it's in, by the name the app shows.
    pub submenu: Option<String>,
    /// Its role and icon on the tools rail, if it's there too.
    pub rail: Option<Role>,
    pub icon: &'static str,
    /// Its place in its menu and on the rail ([`gw_plugin_api::MenuAbout::order`]).
    pub order: i32,
    /// More than its tooltip says ([`gw_plugin_api::MenuAbout::help`]).
    pub help: String,
    pub keywords: Keywords,
    pub group: String,
    /// The keys that run it, the first the one menus show.
    pub shortcuts: Vec<egui::KeyboardShortcut>,
    pub clipboard: Option<ClipboardCommand>,
    /// The label and order of its button in the selection bar, if it has one.
    pub bar: Option<(String, i32)>,
    /// It only changes how the scene is shown (`menu-item.set-view-only`).
    pub view_only: bool,
    /// The view's setting its check mark shows.
    pub checked_by: Option<String>,
    pub look: MenuLook,
}

impl MenuItemSpec {
    pub(super) fn new(id: String, label: String, (menu, submenu): (Menu, Option<String>)) -> Self {
        Self {
            id,
            menu,
            submenu,
            rail: None,
            icon: gw_plugin_api::icons::PUZZLE_PIECE,
            order: i32::MAX,
            help: String::new(),
            keywords: Keywords::default(),
            group: String::new(),
            shortcuts: Vec::new(),
            clipboard: None,
            bar: None,
            view_only: false,
            checked_by: None,
            look: MenuLook {
                label,
                description: String::new(),
                enabled: true,
                why: None,
                needs_selection: None,
                checked: None,
            },
        }
    }
}

/// A submenu the plugin added (`registrar.add-submenu`).
#[derive(Clone, Debug)]
pub(crate) struct SubmenuSpec {
    /// The menu it's in, by its name in a path.
    pub menu: String,
    pub id: String,
    pub label: String,
}

impl SubmenuSpec {
    /// Submenu `id` of `menu`, or why there can't be one beside `others`.
    pub(super) fn new(
        id: String,
        label: String,
        menu: String,
        others: &[Self],
    ) -> Result<Self, String> {
        check_item_id(&id)?;
        if named(&menus(), &menu).is_none() {
            return Err(format!("no menu {menu:?}"));
        }
        if others.iter().any(|s| s.menu == menu && s.id == id) {
            return Err(format!("two submenus named {menu}/{id}"));
        }
        if label.trim().is_empty() {
            return Err(format!("submenu {id} without a label"));
        }
        if label.chars().count() > MAX_GROUP {
            return Err(format!("a submenu's label over {MAX_GROUP} characters"));
        }
        Ok(Self { menu, id, label })
    }
}

/// What a menu item's handle can change after `register`.
#[derive(Clone, Debug)]
pub(crate) struct MenuLook {
    pub label: String,
    pub description: String,
    pub enabled: bool,
    /// Why it's off, for its tooltip.
    pub why: Option<String>,
    /// Why it's off while no splat is selected, if it needs a selection.
    pub needs_selection: Option<String>,
    pub checked: Option<bool>,
}

/// The app's submenus a menu item can be in: the menu, the submenu's name
/// in a path, and the name the app shows.
pub(crate) const SUBMENUS: [(&str, &str, &str); 1] = [("view", "standard-views", "Standard Views")];

/// The app's menus a menu item can be in, by name.
pub(crate) fn menus() -> [(&'static str, Menu); 3] {
    Menu::ALL.map(|menu| {
        let name = match menu {
            Menu::File => "file",
            Menu::Edit => "edit",
            Menu::View => "view",
        };
        (name, menu)
    })
}

/// The clipboard's commands a menu item can answer, by name.
pub(crate) const CLIPBOARD: [(&str, ClipboardCommand); 3] = [
    ("copy", ClipboardCommand::Copy),
    ("cut", ClipboardCommand::Cut),
    ("paste", ClipboardCommand::Paste),
];

/// The menu and submenu `path` names ("view/standard-views"): one of the
/// plugin's `own` submenus before the app's, so that a name the app gains
/// doesn't take a plugin's items.
pub(super) fn menu_at(path: &str, own: &[SubmenuSpec]) -> Option<(Menu, Option<String>)> {
    let (menu_name, rest) = path
        .split_once('/')
        .map_or((path, None), |(m, r)| (m, Some(r)));
    let menu = named(&menus(), menu_name)?;
    let Some(rest) = rest else {
        return Some((menu, None));
    };
    let own = own.iter().find(|s| s.menu == menu_name && s.id == rest);
    let apps = || {
        SUBMENUS
            .iter()
            .find(|(m, name, _)| *m == menu_name && *name == rest)
    };
    let shown = match own {
        Some(submenu) => submenu.label.clone(),
        None => apps()?.2.to_owned(),
    };
    Some((menu, Some(shown)))
}

impl HostMenuItem for State {
    fn set_help(&mut self, item: Resource<MenuItemHandle>, help: String) -> HostResult {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.help = help))
    }

    fn set_keywords(
        &mut self,
        item: Resource<MenuItemHandle>,
        keywords: Vec<String>,
    ) -> HostResult {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.and_then(|spec| spec.keywords.set(keywords)))
    }

    fn set_label(&mut self, item: Resource<MenuItemHandle>, label: String) -> engine::Result<()> {
        self.registry.menu_item(&item, |look| look.label = label)
    }

    fn set_description(
        &mut self,
        item: Resource<MenuItemHandle>,
        description: String,
    ) -> engine::Result<()> {
        self.registry
            .menu_item(&item, |look| look.description = description)
    }

    fn set_enabled(
        &mut self,
        item: Resource<MenuItemHandle>,
        on: bool,
        why: Option<String>,
    ) -> engine::Result<()> {
        self.registry
            .menu_item(&item, |look| (look.enabled, look.why) = (on, why))
    }

    fn set_needs_selection(
        &mut self,
        item: Resource<MenuItemHandle>,
        why: Option<String>,
    ) -> engine::Result<()> {
        self.registry
            .menu_item(&item, |look| look.needs_selection = why)
    }

    fn set_checked(
        &mut self,
        item: Resource<MenuItemHandle>,
        checked: Option<bool>,
    ) -> engine::Result<()> {
        self.registry
            .menu_item(&item, |look| look.checked = checked)
    }

    fn set_role(&mut self, item: Resource<MenuItemHandle>, role: String) -> HostResult {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.rail = Some(role)))
    }

    fn set_icon(&mut self, item: Resource<MenuItemHandle>, icon: String) -> HostResult {
        let Some(icon) = gw_plugin_api::names::icon_named(&icon) else {
            return Ok(Err(format!("no icon {icon:?}")));
        };
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.icon = icon))
    }

    fn set_order(&mut self, item: Resource<MenuItemHandle>, order: i32) -> HostResult {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn set_group(&mut self, item: Resource<MenuItemHandle>, group: String) -> HostResult {
        if group.chars().count() > MAX_GROUP {
            return Ok(Err(format!("a group over {MAX_GROUP} characters")));
        }
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.group = group))
    }

    fn add_shortcut(&mut self, item: Resource<MenuItemHandle>, keys: String) -> HostResult {
        let shortcut = match shortcut_named(&keys) {
            Ok(shortcut) => shortcut,
            Err(why) => return Ok(Err(why)),
        };
        let mut items = self.registry.registered.menu_items.iter();
        if items.any(|m| m.shortcuts.contains(&shortcut)) {
            return Ok(Err(format!("one of the plugin's menu items has {keys:?}")));
        }
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.shortcuts.push(shortcut)))
    }

    fn set_clipboard(&mut self, item: Resource<MenuItemHandle>, command: String) -> HostResult {
        let Some(answered) = named(&CLIPBOARD, &command) else {
            return Ok(Err(format!("no clipboard command {command:?}")));
        };
        let mut items = self.registry.registered.menu_items.iter();
        if items.any(|m| m.clipboard == Some(answered)) {
            return Ok(Err(format!(
                "one of the plugin's menu items answers {command:?}"
            )));
        }
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.clipboard = Some(answered)))
    }

    fn set_selection_bar(
        &mut self,
        item: Resource<MenuItemHandle>,
        label: String,
        order: i32,
    ) -> HostResult {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.bar = Some((label, order))))
    }

    fn set_view_only(&mut self, item: Resource<MenuItemHandle>) -> HostResult {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.view_only = true))
    }

    fn set_checked_by(&mut self, item: Resource<MenuItemHandle>, setting: String) -> HostResult {
        if view::View::default().flag(&setting).is_none() {
            return Ok(Err(format!("no flag {setting} among the view's settings")));
        }
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.checked_by = Some(setting)))
    }

    fn drop(&mut self, _: Resource<MenuItemHandle>) -> engine::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_are_found_by_path() {
        let apps = |path| menu_at(path, &[]);
        assert_eq!(apps("file"), Some((Menu::File, None)));
        assert_eq!(
            apps("view/standard-views"),
            Some((Menu::View, Some("Standard Views".into())))
        );
        assert_eq!(apps("splats"), None);
        assert_eq!(apps("edit/standard-views"), None);
        assert_eq!(apps("view/"), None);
    }

    #[test]
    fn a_plugins_submenus_go_before_the_apps() {
        let mut own = Vec::new();
        let mut add = |id: &str, label: &str, menu: &str| {
            let submenu = SubmenuSpec::new(id.into(), label.into(), menu.into(), &own)?;
            own.push(submenu);
            Ok::<_, String>(())
        };
        add("thin-out", "Thin Out", "edit").unwrap();
        add("thin-out", "Thin", "view").unwrap();
        add("standard-views", "My Views", "view").unwrap();
        for (id, label, menu, why) in [
            ("thin-out", "Again", "edit", "two submenus"),
            ("Thin Out", "Thin Out", "edit", ""),
            ("nameless", " ", "edit", "without a label"),
            ("long", &"x".repeat(MAX_GROUP + 1), "edit", "over"),
            ("deeper", "Deeper", "edit/thin-out", "no menu"),
        ] {
            let failed = add(id, label, menu).unwrap_err();
            assert!(failed.contains(why), "{failed}");
        }
        let at = |path| menu_at(path, &own).and_then(|(_, submenu)| submenu);
        assert_eq!(at("edit/thin-out").as_deref(), Some("Thin Out"));
        assert_eq!(at("view/thin-out").as_deref(), Some("Thin"));
        assert_eq!(at("view/standard-views").as_deref(), Some("My Views"));
        assert_eq!(at("file/thin-out"), None);
    }
}
