//! What a plugin adds to the app (the `registry` interface): registered
//! once, in `about.register`, through the handles it returns, which the
//! plugin may keep to change what it added in later calls.
//!
//! During `register` the store collects what's added ([`Registered`]),
//! checking each name as it's given. Afterwards a handle's changes are
//! kept in the store ([`Change`]), taken with each call's answer, and
//! sent to the UI's side through a channel (never a lock the UI would wait
//! on), where the menu items and tools read them ([`Looks`]). What the app
//! fixes when the plugin is registered (a tool's role, icon, shortcut and
//! keys, what a panel is, a format's magic bytes) can only be set during
//! `register`.

use std::collections::BTreeMap;

use gw_plugin_api::{AppliesTo, Menu, PanelKind, Role, Section, SectionGroup, egui};

use crate::bindings::gausswerk::plugin::registry::{
    Host, HostFormat, HostMenuItem, HostPanel, HostRegistrar, HostTool,
};
use crate::engine::{self, Resource, format_err};
use crate::host::State;
use crate::manifest::check_item_id;

/// A menu item the plugin added.
#[derive(Clone, Debug)]
pub(crate) struct MenuItemSpec {
    pub id: String,
    pub menu: Menu,
    /// The app's submenu of `menu` it's in, by the name the app shows.
    pub submenu: Option<&'static str>,
    /// Its role and icon on the tools rail, if it's there too.
    pub rail: Option<Role>,
    pub icon: &'static str,
    /// Its place in its menu and on the rail ([`gw_plugin_api::MenuAbout::order`]).
    pub order: i32,
    /// More than its tooltip says ([`gw_plugin_api::MenuAbout::help`]).
    pub help: String,
    pub look: MenuLook,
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

#[derive(Clone, Debug)]
pub(crate) struct PanelSpec {
    pub id: String,
    pub title: String,
    /// What it's for, in a sentence, and in a few ([`gw_plugin_api::PanelAbout::help`]).
    pub description: String,
    pub help: String,
    pub icon: &'static str,
    /// A page, a section or a command.
    pub kind: PanelKind,
    /// Its place among the panels of its kind ([`gw_plugin_api::PanelAbout::order`]).
    pub order: i32,
}

/// A command a tool can take in place of the app (`tool.set-takes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Command {
    Undo,
    Redo,
    Cancel,
    Apply,
}

impl Command {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Cancel => "cancel",
            Self::Apply => "apply",
        }
    }

    pub(crate) const ALL: [Self; 4] = [Self::Undo, Self::Redo, Self::Cancel, Self::Apply];

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ToolSpec {
    pub id: String,
    pub name: String,
    /// What it's for, in a sentence, and in a few ([`gw_plugin_api::ToolAbout::help`]).
    pub description: String,
    pub help: String,
    pub role: Role,
    /// Its place among its role's tools ([`gw_plugin_api::ToolAbout::order`]).
    pub order: i32,
    pub icon: &'static str,
    pub shortcut: Option<egui::Key>,
    /// The keys it hears while active: the key, its name, and what it
    /// does in the instructions (empty: nothing shown).
    pub keys: Vec<(egui::Key, &'static str, String)>,
    pub look: ToolLook,
}

/// What a tool's handle can change after `register`.
#[derive(Clone, Debug, Default)]
pub(crate) struct ToolLook {
    pub instructions: Option<String>,
    /// Shows the shared selection options with it.
    pub selects: bool,
    /// The commands it takes, with their labels.
    pub takes: BTreeMap<Command, String>,
}

/// A file format the plugin added.
#[derive(Clone, Debug)]
pub(crate) struct FormatSpec {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub magic: Vec<u8>,
    pub reads: bool,
    pub writes: bool,
    /// For a mesh format: written Y up.
    pub y_up: bool,
}

/// What a plugin registered.
#[derive(Clone, Debug, Default)]
pub(crate) struct Registered {
    pub menu_items: Vec<MenuItemSpec>,
    pub panels: Vec<PanelSpec>,
    pub tools: Vec<ToolSpec>,
    pub formats: Vec<FormatSpec>,
    pub mesh_formats: Vec<FormatSpec>,
}

/// A change made through a kept handle after `register`: to menu item or
/// tool number so-and-so.
#[derive(Clone, Debug)]
pub(crate) enum Change {
    MenuItem(usize, MenuLook),
    Tool(usize, ToolLook),
}

/// The looks of a plugin's menu items and tools as its calls have changed
/// them, on the UI's side.
#[derive(Default)]
pub(crate) struct Looks {
    pub menu_items: Vec<MenuLook>,
    pub tools: Vec<ToolLook>,
}

impl Looks {
    pub(crate) fn of(registered: &Registered) -> Self {
        Self {
            menu_items: registered
                .menu_items
                .iter()
                .map(|m| m.look.clone())
                .collect(),
            tools: registered.tools.iter().map(|t| t.look.clone()).collect(),
        }
    }

    pub(crate) fn apply(&mut self, change: Change) {
        match change {
            Change::MenuItem(i, look) => {
                if let Some(kept) = self.menu_items.get_mut(i) {
                    *kept = look;
                }
            }
            Change::Tool(i, look) => {
                if let Some(kept) = self.tools.get_mut(i) {
                    *kept = look;
                }
            }
        }
    }
}

/// A store's part in registering.
#[derive(Default)]
pub(crate) struct Registering {
    /// `register` is running.
    open: bool,
    registered: Registered,
    /// The menu items' and tools' looks as the plugin's calls left them.
    menu_looks: Vec<MenuLook>,
    tool_looks: Vec<ToolLook>,
    /// Changes made since they were last taken.
    changes: Vec<Change>,
}

impl Registering {
    /// Starts `register`.
    pub(crate) fn begin(&mut self) {
        self.open = true;
        self.registered = Registered::default();
    }

    /// Ends `register` and takes what it registered.
    pub(crate) fn end(&mut self) -> Registered {
        self.open = false;
        self.menu_looks = self
            .registered
            .menu_items
            .iter()
            .map(|m| m.look.clone())
            .collect();
        self.tool_looks = self
            .registered
            .tools
            .iter()
            .map(|t| t.look.clone())
            .collect();
        self.changes.clear();
        std::mem::take(&mut self.registered)
    }

    /// The changes made through handles since the last time.
    pub(crate) fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    fn check_open(&self) -> engine::Result<()> {
        match self.open {
            true => Ok(()),
            false => Err(format_err!("a `registrar` is only lent during `register`")),
        }
    }

    /// Changes menu item `handle`'s look with `change`.
    fn menu_item(
        &mut self,
        handle: &Resource<MenuItemHandle>,
        change: impl FnOnce(&mut MenuLook),
    ) -> engine::Result<()> {
        let i = handle.rep() as usize;
        if self.open {
            let item = self
                .registered
                .menu_items
                .get_mut(i)
                .ok_or_else(|| format_err!("no menu item {i}"))?;
            change(&mut item.look);
            return Ok(());
        }
        let look = self
            .menu_looks
            .get_mut(i)
            .ok_or_else(|| format_err!("no menu item {i}"))?;
        change(look);
        self.changes.push(Change::MenuItem(i, look.clone()));
        Ok(())
    }

    /// Changes tool `handle`'s look with `change`.
    fn tool_look<R>(
        &mut self,
        handle: &Resource<ToolHandle>,
        change: impl FnOnce(&mut ToolLook) -> R,
    ) -> engine::Result<R> {
        let i = handle.rep() as usize;
        if self.open {
            let tool = self
                .registered
                .tools
                .get_mut(i)
                .ok_or_else(|| format_err!("no tool {i}"))?;
            return Ok(change(&mut tool.look));
        }
        let look = self
            .tool_looks
            .get_mut(i)
            .ok_or_else(|| format_err!("no tool {i}"))?;
        let r = change(look);
        self.changes.push(Change::Tool(i, look.clone()));
        Ok(r)
    }

    /// The menu item of `handle`, while the plugin registers.
    fn menu_spec(
        &mut self,
        handle: &Resource<MenuItemHandle>,
    ) -> engine::Result<Result<&mut MenuItemSpec, String>> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        let item = self.registered.menu_items.get_mut(i);
        Ok(Ok(item.ok_or_else(|| format_err!("no menu item {i}"))?))
    }

    /// The panel of `handle`, while the plugin registers.
    fn panel_spec(
        &mut self,
        handle: &Resource<PanelHandle>,
    ) -> engine::Result<Result<&mut PanelSpec, String>> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        let panel = self.registered.panels.get_mut(i);
        Ok(Ok(panel.ok_or_else(|| format_err!("no panel {i}"))?))
    }

    /// The tool of `handle`, while the plugin registers.
    fn tool_spec(
        &mut self,
        handle: &Resource<ToolHandle>,
    ) -> engine::Result<Result<&mut ToolSpec, String>> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        Ok(Ok(self
            .registered
            .tools
            .get_mut(i)
            .ok_or_else(|| format_err!("no tool {i}"))?))
    }
}

const ONLY_IN_REGISTER: &str = "only during `register`: the app sets it once, as the plugin loads";

/// The host's side of a `registrar` handle: plugins only get the borrowed
/// one lent to `register`.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Registrar;

/// The host's side of a `menu-item` handle: its menu item's number.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct MenuItemHandle;

/// The host's side of a `panel` handle: its panel's number.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct PanelHandle;

/// The host's side of a `tool` handle: its tool's number.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct ToolHandle;

/// The host's side of a `format` handle: its format's number, among the
/// mesh formats past [`MESH`].
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct FormatHandle;

/// Mesh formats' handles count from here.
const MESH: u32 = 1 << 16;

/// The app's submenus a menu item can be in: the menu, the submenu's name
/// in a path, and the name the app shows.
pub(crate) const SUBMENUS: [(&str, &str, &str); 1] = [("view", "standard-views", "Standard Views")];

/// The app's menus a menu item can be in, by name.
pub(crate) const MENUS: [(&str, Menu); 3] = [
    ("file", Menu::File),
    ("edit", Menu::Edit),
    ("view", Menu::View),
];

/// The menu and submenu `path` names ("view/standard-views").
fn menu_at(path: &str) -> Option<(Menu, Option<&'static str>)> {
    let (menu_name, rest) = path
        .split_once('/')
        .map_or((path, None), |(m, r)| (m, Some(r)));
    let &(_, menu) = MENUS.iter().find(|(name, _)| *name == menu_name)?;
    let Some(rest) = rest else {
        return Some((menu, None));
    };
    SUBMENUS
        .iter()
        .find(|(m, name, _)| *m == menu_name && *name == rest)
        .map(|(_, _, shown)| (menu, Some(*shown)))
}

/// The app's roles by name (see `tool.set-role` in the WIT file).
pub(crate) const ROLES: [(&str, Role); 8] = [
    ("select", Role::Select),
    ("transform", Role::Transform),
    ("clean-up", Role::CleanUp),
    ("color", Role::Color),
    ("measure", Role::Measure),
    ("create", Role::Create),
    ("output", Role::Output),
    ("more", Role::More),
];

/// The app's role named `name`.
pub(crate) fn role_named(name: &str) -> Option<Role> {
    ROLES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|&(_, role)| role)
}

pub(crate) const SECTION_GROUPS: [(&str, SectionGroup); 3] = [
    ("placement", SectionGroup::Placement),
    ("appearance", SectionGroup::Appearance),
    ("information", SectionGroup::Information),
];

pub(crate) const APPLIES_TO: [(&str, AppliesTo); 8] = [
    ("scene", AppliesTo::SCENE),
    ("splat-layer", AppliesTo::SPLAT_LAYERS),
    ("mesh-layer", AppliesTo::MESH_LAYERS),
    ("mesh-node", AppliesTo::MESH_NODES),
    ("crop-volume", AppliesTo::CROP_VOLUMES),
    ("measurement", AppliesTo::MEASUREMENTS),
    ("view", AppliesTo::VIEWS),
    ("path", AppliesTo::PATHS),
];

/// The section `group` and `applies_to` name, or why they don't.
fn section_named(group: &str, applies_to: &[String]) -> Result<Section, String> {
    let group = SECTION_GROUPS
        .iter()
        .find(|(n, _)| *n == group)
        .map(|&(_, g)| g)
        .ok_or_else(|| format!("no section group {group:?}"))?;
    if applies_to.is_empty() {
        return Err("a section for no objects".into());
    }
    let mut set = AppliesTo::NONE;
    for name in applies_to {
        let (_, objects) = APPLIES_TO
            .iter()
            .find(|(n, _)| n == name)
            .ok_or_else(|| format!("no objects {name:?} for a section"))?;
        set = set.union(*objects);
    }
    Ok(Section {
        applies_to: set,
        ..Section::new(group)
    })
}

/// A format's spec, checked.
fn format_spec(
    id: String,
    name: String,
    extensions: Vec<String>,
    reads: bool,
    writes: bool,
) -> Result<FormatSpec, String> {
    if extensions.is_empty() {
        return Err(format!("format {id}: no extensions"));
    }
    if let Some(bad) = extensions
        .iter()
        .find(|e| e.is_empty() || e.starts_with('.') || e.chars().any(char::is_uppercase))
    {
        return Err(format!(
            "format {id}: extension {bad:?} (lower case, without the dot)"
        ));
    }
    if !reads && !writes {
        return Err(format!("format {id}: neither reads nor writes"));
    }
    Ok(FormatSpec {
        id,
        name,
        extensions,
        magic: Vec::new(),
        reads,
        writes,
        y_up: true,
    })
}

impl HostRegistrar for State {
    fn add_menu_item(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        label: String,
        menu: String,
    ) -> engine::Result<Result<Resource<MenuItemHandle>, String>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        let items = &mut self.registry.registered.menu_items;
        if items.iter().any(|m| m.id == id) {
            return Ok(Err(format!("two menu items named {id}")));
        }
        let Some((menu, submenu)) = menu_at(&menu) else {
            return Ok(Err(format!("no menu {menu:?}")));
        };
        items.push(MenuItemSpec {
            id,
            menu,
            submenu,
            rail: None,
            icon: gw_plugin_api::icons::PUZZLE_PIECE,
            order: i32::MAX,
            help: String::new(),
            look: MenuLook {
                label,
                description: String::new(),
                enabled: true,
                why: None,
                needs_selection: None,
                checked: None,
            },
        });
        Ok(Ok(Resource::new_own(items.len() as u32 - 1)))
    }

    fn add_panel(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        title: String,
    ) -> engine::Result<Result<Resource<PanelHandle>, String>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        let panels = &mut self.registry.registered.panels;
        if panels.iter().any(|p| p.id == id) {
            return Ok(Err(format!("two panels named {id}")));
        }
        panels.push(PanelSpec {
            id,
            title,
            description: String::new(),
            help: String::new(),
            icon: gw_plugin_api::icons::PUZZLE_PIECE,
            kind: PanelKind::Page,
            order: i32::MAX,
        });
        Ok(Ok(Resource::new_own(panels.len() as u32 - 1)))
    }

    fn add_tool(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        name: String,
    ) -> engine::Result<Result<Resource<ToolHandle>, String>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        let tools = &mut self.registry.registered.tools;
        if tools.iter().any(|t| t.id == id) {
            return Ok(Err(format!("two tools named {id}")));
        }
        tools.push(ToolSpec {
            id,
            name,
            description: String::new(),
            help: String::new(),
            role: Role::More,
            order: i32::MAX,
            icon: gw_plugin_api::icons::PUZZLE_PIECE,
            shortcut: None,
            keys: Vec::new(),
            look: ToolLook::default(),
        });
        Ok(Ok(Resource::new_own(tools.len() as u32 - 1)))
    }

    fn add_format(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        name: String,
        extensions: Vec<String>,
        reads: bool,
        writes: bool,
    ) -> engine::Result<Result<Resource<FormatHandle>, String>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        let formats = &mut self.registry.registered.formats;
        if formats.iter().any(|f| f.id == id) {
            return Ok(Err(format!("two splat formats named {id}")));
        }
        Ok(
            format_spec(id, name, extensions, reads, writes).map(|spec| {
                formats.push(spec);
                Resource::new_own(formats.len() as u32 - 1)
            }),
        )
    }

    fn add_mesh_format(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        name: String,
        extensions: Vec<String>,
        reads: bool,
        writes: bool,
    ) -> engine::Result<Result<Resource<FormatHandle>, String>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        let formats = &mut self.registry.registered.mesh_formats;
        if formats.iter().any(|f| f.id == id) {
            return Ok(Err(format!("two mesh formats named {id}")));
        }
        Ok(
            format_spec(id, name, extensions, reads, writes).map(|spec| {
                formats.push(spec);
                Resource::new_own(MESH + formats.len() as u32 - 1)
            }),
        )
    }

    fn drop(&mut self, _: Resource<Registrar>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostMenuItem for State {
    fn set_help(
        &mut self,
        item: Resource<MenuItemHandle>,
        help: String,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.help = help))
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

    fn set_role(
        &mut self,
        item: Resource<MenuItemHandle>,
        role: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.rail = Some(role)))
    }

    fn set_icon(
        &mut self,
        item: Resource<MenuItemHandle>,
        icon: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(icon) = crate::tool::keys::icon_named(&icon) else {
            return Ok(Err(format!("no icon {icon:?}")));
        };
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.icon = icon))
    }

    fn set_order(
        &mut self,
        item: Resource<MenuItemHandle>,
        order: i32,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.menu_spec(&item)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn drop(&mut self, _: Resource<MenuItemHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostPanel for State {
    fn set_description(
        &mut self,
        panel: Resource<PanelHandle>,
        description: String,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.description = description))
    }

    fn set_help(
        &mut self,
        panel: Resource<PanelHandle>,
        help: String,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.help = help))
    }

    fn set_icon(
        &mut self,
        panel: Resource<PanelHandle>,
        icon: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(icon) = crate::tool::keys::icon_named(&icon) else {
            return Ok(Err(format!("no icon {icon:?}")));
        };
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.icon = icon))
    }

    fn set_order(
        &mut self,
        panel: Resource<PanelHandle>,
        order: i32,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn set_command(
        &mut self,
        panel: Resource<PanelHandle>,
        role: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.kind = PanelKind::Command(role)))
    }

    fn set_section(
        &mut self,
        panel: Resource<PanelHandle>,
        group: String,
        applies_to: Vec<String>,
    ) -> engine::Result<Result<(), String>> {
        let section = match section_named(&group, &applies_to) {
            Ok(section) => section,
            Err(why) => return Ok(Err(why)),
        };
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.kind = PanelKind::Section(section)))
    }

    fn drop(&mut self, _: Resource<PanelHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostTool for State {
    fn set_description(
        &mut self,
        tool: Resource<ToolHandle>,
        description: String,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.description = description))
    }

    fn set_help(
        &mut self,
        tool: Resource<ToolHandle>,
        help: String,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.help = help))
    }

    fn set_role(
        &mut self,
        tool: Resource<ToolHandle>,
        role: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        Ok(self.registry.tool_spec(&tool)?.map(|spec| spec.role = role))
    }

    fn set_order(
        &mut self,
        tool: Resource<ToolHandle>,
        order: i32,
    ) -> engine::Result<Result<(), String>> {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn set_icon(
        &mut self,
        tool: Resource<ToolHandle>,
        icon: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(icon) = crate::tool::keys::icon_named(&icon) else {
            return Ok(Err(format!("no icon {icon:?}")));
        };
        Ok(self.registry.tool_spec(&tool)?.map(|spec| spec.icon = icon))
    }

    fn set_instructions(
        &mut self,
        tool: Resource<ToolHandle>,
        instructions: String,
    ) -> engine::Result<()> {
        self.registry
            .tool_look(&tool, |look| look.instructions = Some(instructions))
    }

    fn set_shortcut(
        &mut self,
        tool: Resource<ToolHandle>,
        key: String,
    ) -> engine::Result<Result<(), String>> {
        let Some(letter) =
            crate::tool::keys::letter_key(&key).filter(|_| key.len() == 1 && key != "d")
        else {
            return Ok(Err(format!(
                "no shortcut {key:?} (a letter, a to z, but d)"
            )));
        };
        let i = tool.rep() as usize;
        let taken = self
            .registry
            .registered
            .tools
            .iter()
            .enumerate()
            .any(|(j, t)| j != i && t.shortcut == Some(letter));
        if taken {
            return Ok(Err(format!("another of the plugin's tools has {key:?}")));
        }
        Ok(self
            .registry
            .tool_spec(&tool)?
            .map(|spec| spec.shortcut = Some(letter)))
    }

    fn set_selects(&mut self, tool: Resource<ToolHandle>, on: bool) -> engine::Result<()> {
        self.registry.tool_look(&tool, |look| look.selects = on)
    }

    fn add_key(
        &mut self,
        tool: Resource<ToolHandle>,
        key: String,
        does: String,
    ) -> engine::Result<Result<(), String>> {
        let Some((egui_key, name)) = crate::tool::keys::tool_key(&key) else {
            return Ok(Err(format!("no key {key:?} for tools")));
        };
        Ok(self.registry.tool_spec(&tool)?.map(|spec| {
            spec.keys.retain(|(k, ..)| *k != egui_key);
            spec.keys.push((egui_key, name, does));
        }))
    }

    fn set_takes(
        &mut self,
        tool: Resource<ToolHandle>,
        name: String,
        label: Option<String>,
    ) -> engine::Result<Result<(), String>> {
        let Some(command) = Command::named(&name) else {
            return Ok(Err(format!("no command {name:?}")));
        };
        self.registry.tool_look(&tool, |look| {
            match label {
                Some(label) => look.takes.insert(command, label),
                None => look.takes.remove(&command),
            };
        })?;
        Ok(Ok(()))
    }

    fn drop(&mut self, _: Resource<ToolHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostFormat for State {
    fn set_magic(
        &mut self,
        format: Resource<FormatHandle>,
        bytes: Vec<u8>,
    ) -> engine::Result<Result<(), String>> {
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        format_of(&mut self.registry.registered, &format)?.magic = bytes;
        Ok(Ok(()))
    }

    fn set_y_up(
        &mut self,
        format: Resource<FormatHandle>,
        on: bool,
    ) -> engine::Result<Result<(), String>> {
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        if format.rep() < MESH {
            return Ok(Err("only mesh formats are written Y up".into()));
        }
        format_of(&mut self.registry.registered, &format)?.y_up = on;
        Ok(Ok(()))
    }

    fn drop(&mut self, _: Resource<FormatHandle>) -> engine::Result<()> {
        Ok(())
    }
}

/// The format `handle` names.
fn format_of<'a>(
    registered: &'a mut Registered,
    handle: &Resource<FormatHandle>,
) -> engine::Result<&'a mut FormatSpec> {
    let rep = handle.rep();
    let found = match rep.checked_sub(MESH) {
        Some(i) => registered.mesh_formats.get_mut(i as usize),
        None => registered.formats.get_mut(rep as usize),
    };
    found.ok_or_else(|| format_err!("no format {rep}"))
}

// `registry` has only resources, but every imported interface gets a trait.
impl Host for State {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_are_found_by_path() {
        assert_eq!(menu_at("file"), Some((Menu::File, None)));
        assert_eq!(
            menu_at("view/standard-views"),
            Some((Menu::View, Some("Standard Views")))
        );
        assert_eq!(menu_at("splats"), None);
        assert_eq!(menu_at("edit/standard-views"), None);
        assert_eq!(menu_at("view/"), None);
    }
}
