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

use gw_plugin_api::names::shortcut_named;
use gw_plugin_api::{
    AppliesTo, PanelKind, Role, Section, SectionGroup, SharedOptions, SourceFile, egui,
};

use crate::bindings::gausswerk::plugin::registry::{Host, HostPanel, HostRegistrar, HostTool};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;
use crate::manifest::check_item_id;

mod command;
mod formats;
mod keywords;
mod menu;

#[cfg(test)]
pub(crate) use self::command::NEEDS;
#[expect(unreachable_pub, reason = "`bindgen!` re-exports them with `pub use`")]
pub use self::command::{CommandHandle, LentValues, ParamHandle};
pub(crate) use self::command::{CommandSpec, LentParams, Place};
use self::formats::format_spec;
pub(crate) use self::keywords::Keywords;
use self::menu::menu_at;
#[cfg(test)]
pub(crate) use self::menu::{CLIPBOARD, SUBMENUS, menus};
pub(crate) use self::menu::{MenuItemSpec, MenuLook, SubmenuSpec};

#[derive(Clone, Debug)]
pub(crate) struct PanelSpec {
    pub id: String,
    pub title: String,
    /// What it's for, in a sentence, and in a few ([`gw_plugin_api::PanelAbout::help`]).
    pub description: String,
    pub help: String,
    pub keywords: Keywords,
    pub icon: &'static str,
    /// A page, a section or a command.
    pub kind: PanelKind,
    /// Its place among the panels of its kind ([`gw_plugin_api::PanelAbout::order`]).
    pub order: i32,
    /// The label and order of a command's button in the selection bar, if it
    /// has one.
    pub bar: Option<(String, i32)>,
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
    pub keywords: Keywords,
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
    /// The options tools share that it shows.
    pub shared: SharedOptions,
    /// The commands it takes, with their labels.
    pub takes: BTreeMap<Command, String>,
    /// A command with handles (`tool.set-command`): its main action is
    /// `actions.action`'s.
    pub command: bool,
}

/// A file format the plugin added.
#[derive(Clone, Debug)]
pub(crate) struct FormatSpec {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub magic: Vec<u8>,
    /// The plugin is asked about files that start with `magic`.
    pub sniffed: bool,
    pub reads: bool,
    pub writes: bool,
    /// For a mesh format: written Y up.
    pub y_up: bool,
}

impl FormatSpec {
    /// Whether `file` is in this format, as far as its first bytes say;
    /// `None` if that's the plugin's to say.
    pub(crate) fn by_magic(&self, file: &SourceFile) -> Option<bool> {
        if !file.starts_with(&self.magic) {
            return Some(false);
        }
        (!self.sniffed).then_some(!self.magic.is_empty())
    }
}

/// What a plugin registered.
#[derive(Clone, Debug, Default)]
pub(crate) struct Registered {
    pub commands: Vec<CommandSpec>,
    pub menu_items: Vec<MenuItemSpec>,
    pub submenus: Vec<SubmenuSpec>,
    pub panels: Vec<PanelSpec>,
    pub tools: Vec<ToolSpec>,
    pub formats: Vec<FormatSpec>,
    pub mesh_formats: Vec<FormatSpec>,
}

impl Registered {
    /// Whether one of the menu items or commands has `keys`.
    fn has_shortcut(&self, keys: &egui::KeyboardShortcut) -> bool {
        let named = |k: &String| shortcut_named(k).is_ok_and(|k| k == *keys);
        self.menu_items.iter().any(|m| m.shortcuts.contains(keys))
            || self.commands.iter().any(|c| c.shortcuts.iter().any(named))
    }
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
    /// The plugin exports `commands`, so one it adds can be run.
    pub(crate) runs_commands: bool,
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
        let mut registered = std::mem::take(&mut self.registered);
        let menu_items = registered.menu_items.iter_mut().map(|m| &mut m.keywords);
        let panels = registered.panels.iter_mut().map(|p| &mut p.keywords);
        let tools = registered.tools.iter_mut().map(|t| &mut t.keywords);
        let commands = registered.commands.iter_mut().map(|c| &mut c.keywords);
        menu_items
            .chain(commands)
            .chain(panels)
            .chain(tools)
            .for_each(Keywords::keep);
        registered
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
    fn menu_spec(&mut self, handle: &Resource<MenuItemHandle>) -> HostResult<&mut MenuItemSpec> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        let item = self.registered.menu_items.get_mut(i);
        Ok(Ok(item.ok_or_else(|| format_err!("no menu item {i}"))?))
    }

    /// The panel of `handle`, while the plugin registers.
    fn panel_spec(&mut self, handle: &Resource<PanelHandle>) -> HostResult<&mut PanelSpec> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        let panel = self.registered.panels.get_mut(i);
        Ok(Ok(panel.ok_or_else(|| format_err!("no panel {i}"))?))
    }

    /// The tool of `handle`, while the plugin registers.
    fn tool_spec(&mut self, handle: &Resource<ToolHandle>) -> HostResult<&mut ToolSpec> {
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

/// Why a command with handles can't take Enter for itself.
const ENTER_IS_ITS_ACTIONS: &str =
    "a tool that's a command has Enter for its main action (`actions.run-action`)";

const ONLY_IN_REGISTER: &str = "only during `register`: the app sets it once, as the plugin loads";

/// Why a second command can't have `id`.
fn two_commands(id: &str) -> String {
    format!("two commands named {id}")
}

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

/// What `table`, one of the host's tables of names, has for `name`. A table of an
/// enum of the API's is made from the enum's `ALL` by a `match` on it, so that a kind
/// added to the API doesn't compile here until it has its name.
pub(crate) fn named<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    let found = table.iter().find(|(n, _)| *n == name);
    found.map(|&(_, value)| value)
}

/// Finds an option's switch in a [`SharedOptions`].
type SharedOption = fn(&mut SharedOptions) -> &mut bool;

/// The options tools share, by name (see `tool.set-shared-options` in the
/// WIT file).
pub(crate) const SHARED_OPTIONS: [(&str, SharedOption); 5] = [
    ("selection-mode", |o| &mut o.selection_mode),
    ("whole-gaussian", |o| &mut o.whole_gaussian),
    ("depth-limit", |o| &mut o.depth_limit),
    ("orientation", |o| &mut o.orientation),
    ("soft-selection", |o| &mut o.soft_selection),
];

/// The shared options named `names`, and no others.
fn shared_options_named(names: &[String]) -> Result<SharedOptions, String> {
    let mut shared = SharedOptions::NONE;
    for name in names {
        let option =
            named(&SHARED_OPTIONS, name).ok_or_else(|| format!("no shared option {name:?}"))?;
        *option(&mut shared) = true;
    }
    Ok(shared)
}

/// The app's roles by name (see `tool.set-role` in the WIT file).
pub(crate) fn roles() -> [(&'static str, Role); 8] {
    Role::ALL.map(|role| {
        let name = match role {
            Role::Select => "select",
            Role::Transform => "transform",
            Role::CleanUp => "clean-up",
            Role::Color => "color",
            Role::Measure => "measure",
            Role::Create => "create",
            Role::Output => "output",
            Role::More => "more",
        };
        (name, role)
    })
}

/// The app's role named `name`.
pub(crate) fn role_named(name: &str) -> Option<Role> {
    named(&roles(), name)
}

pub(crate) fn section_groups() -> [(&'static str, SectionGroup); 3] {
    SectionGroup::ALL.map(|group| {
        let name = match group {
            SectionGroup::Placement => "placement",
            SectionGroup::Appearance => "appearance",
            SectionGroup::Information => "information",
        };
        (name, group)
    })
}

/// The objects a section can be for. They're constants, which no `match` has to
/// cover: a test checks that each has its name.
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
    let group =
        named(&section_groups(), group).ok_or_else(|| format!("no section group {group:?}"))?;
    if applies_to.is_empty() {
        return Err("a section for no objects".into());
    }
    let mut set = AppliesTo::NONE;
    for name in applies_to {
        let objects =
            named(&APPLIES_TO, name).ok_or_else(|| format!("no objects {name:?} for a section"))?;
        set = set.union(objects);
    }
    Ok(Section {
        applies_to: set,
        ..Section::new(group)
    })
}

impl HostRegistrar for State {
    fn add_menu_item(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        label: String,
        menu: String,
    ) -> HostResult<Resource<MenuItemHandle>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        if let Err(why) = self.registry.check_not_a_command(&id) {
            return Ok(Err(why));
        }
        let registered = &mut self.registry.registered;
        let items = &mut registered.menu_items;
        if items.iter().any(|m| m.id == id) {
            return Ok(Err(format!("two menu items named {id}")));
        }
        let Some(place) = menu_at(&menu, &registered.submenus) else {
            return Ok(Err(format!("no menu {menu:?}")));
        };
        items.push(MenuItemSpec::new(id, label, place));
        Ok(Ok(Resource::new_own(items.len() as u32 - 1)))
    }

    fn add_submenu(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        label: String,
        menu: String,
    ) -> HostResult {
        self.registry.check_open()?;
        let submenus = &mut self.registry.registered.submenus;
        Ok(SubmenuSpec::new(id, label, menu, submenus).map(|submenu| submenus.push(submenu)))
    }

    fn add_panel(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        title: String,
    ) -> HostResult<Resource<PanelHandle>> {
        self.registry.check_open()?;
        if let Err(why) = check_item_id(&id) {
            return Ok(Err(why));
        }
        if let Err(why) = self.registry.check_not_a_command(&id) {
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
            keywords: Keywords::default(),
            icon: gw_plugin_api::icons::PUZZLE_PIECE,
            kind: PanelKind::Page,
            order: i32::MAX,
            bar: None,
        });
        Ok(Ok(Resource::new_own(panels.len() as u32 - 1)))
    }

    fn add_tool(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        name: String,
    ) -> HostResult<Resource<ToolHandle>> {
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
            keywords: Keywords::default(),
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
    ) -> HostResult<Resource<FormatHandle>> {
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
    ) -> HostResult<Resource<FormatHandle>> {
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

    fn add_command(
        &mut self,
        _: Resource<Registrar>,
        id: String,
        name: String,
    ) -> HostResult<Resource<CommandHandle>> {
        self.registry.check_open()?;
        let added = self.registry.add_command(id, name);
        Ok(added.map(Resource::new_own))
    }

    fn drop(&mut self, _: Resource<Registrar>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostPanel for State {
    fn set_description(&mut self, panel: Resource<PanelHandle>, description: String) -> HostResult {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.description = description))
    }

    fn set_help(&mut self, panel: Resource<PanelHandle>, help: String) -> HostResult {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.help = help))
    }

    fn set_keywords(&mut self, panel: Resource<PanelHandle>, keywords: Vec<String>) -> HostResult {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.and_then(|spec| spec.keywords.set(keywords)))
    }

    fn set_icon(&mut self, panel: Resource<PanelHandle>, icon: String) -> HostResult {
        let Some(icon) = gw_plugin_api::names::icon_named(&icon) else {
            return Ok(Err(format!("no icon {icon:?}")));
        };
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.icon = icon))
    }

    fn set_order(&mut self, panel: Resource<PanelHandle>, order: i32) -> HostResult {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn set_command(&mut self, panel: Resource<PanelHandle>, role: String) -> HostResult {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        let id = match self.registry.panel_spec(&panel)? {
            Ok(spec) => spec.id.clone(),
            Err(why) => return Ok(Err(why)),
        };
        // `actions` tells a panel from a tool by its id alone.
        let mut tools = self.registry.registered.tools.iter();
        if tools.any(|t| t.id == id && t.look.command) {
            return Ok(Err(two_commands(&id)));
        }
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.map(|spec| spec.kind = PanelKind::Command(role)))
    }

    fn set_selection_bar(
        &mut self,
        panel: Resource<PanelHandle>,
        label: String,
        order: i32,
    ) -> HostResult {
        let spec = self.registry.panel_spec(&panel)?;
        Ok(spec.and_then(|spec| match spec.kind {
            PanelKind::Command(_) => {
                spec.bar = Some((label, order));
                Ok(())
            }
            _ => Err(format!("panel {} isn't a command", spec.id)),
        }))
    }

    fn set_section(
        &mut self,
        panel: Resource<PanelHandle>,
        group: String,
        applies_to: Vec<String>,
    ) -> HostResult {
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
    fn set_description(&mut self, tool: Resource<ToolHandle>, description: String) -> HostResult {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.description = description))
    }

    fn set_help(&mut self, tool: Resource<ToolHandle>, help: String) -> HostResult {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.help = help))
    }

    fn set_keywords(&mut self, tool: Resource<ToolHandle>, keywords: Vec<String>) -> HostResult {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.and_then(|spec| spec.keywords.set(keywords)))
    }

    fn set_role(&mut self, tool: Resource<ToolHandle>, role: String) -> HostResult {
        let Some(role) = role_named(&role) else {
            return Ok(Err(format!("no role {role:?}")));
        };
        Ok(self.registry.tool_spec(&tool)?.map(|spec| spec.role = role))
    }

    fn set_order(&mut self, tool: Resource<ToolHandle>, order: i32) -> HostResult {
        let spec = self.registry.tool_spec(&tool)?;
        Ok(spec.map(|spec| spec.order = order))
    }

    fn set_icon(&mut self, tool: Resource<ToolHandle>, icon: String) -> HostResult {
        let Some(icon) = gw_plugin_api::names::icon_named(&icon) else {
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

    fn set_shortcut(&mut self, tool: Resource<ToolHandle>, key: String) -> HostResult {
        let Some(letter) =
            crate::tool::keys::letter_key(&key).filter(|_| key.len() == 1 && key != "d")
        else {
            return Ok(Err(format!(
                "no shortcut {key:?} (a letter, a to z, but d)"
            )));
        };
        Ok(self
            .registry
            .tool_spec(&tool)?
            .map(|spec| spec.shortcut = Some(letter)))
    }

    fn set_shared_options(&mut self, tool: Resource<ToolHandle>, names: Vec<String>) -> HostResult {
        let shared = match shared_options_named(&names) {
            Ok(shared) => shared,
            Err(why) => return Ok(Err(why)),
        };
        self.registry
            .tool_look(&tool, |look| look.shared = shared)
            .map(Ok)
    }

    fn add_key(&mut self, tool: Resource<ToolHandle>, key: String, does: String) -> HostResult {
        let Some((egui_key, name)) = gw_plugin_api::names::key_named(&key) else {
            return Ok(Err(format!("no key {key:?} for tools")));
        };
        Ok(self.registry.tool_spec(&tool)?.and_then(|spec| {
            if spec.look.command && egui_key == egui::Key::Enter {
                return Err(ENTER_IS_ITS_ACTIONS.into());
            }
            spec.keys.retain(|(k, ..)| *k != egui_key);
            spec.keys.push((egui_key, name, does));
            Ok(())
        }))
    }

    fn set_takes(
        &mut self,
        tool: Resource<ToolHandle>,
        name: String,
        label: Option<String>,
    ) -> HostResult {
        let Some(command) = Command::named(&name) else {
            return Ok(Err(format!("no command {name:?}")));
        };
        self.registry.tool_look(&tool, |look| {
            match label {
                Some(_) if look.command && command == Command::Apply => {
                    return Err(ENTER_IS_ITS_ACTIONS.into());
                }
                Some(label) => look.takes.insert(command, label),
                None => look.takes.remove(&command),
            };
            Ok(())
        })
    }

    fn set_command(&mut self, tool: Resource<ToolHandle>) -> HostResult {
        let id = match self.registry.tool_spec(&tool)? {
            Ok(spec) => spec.id.clone(),
            Err(why) => return Ok(Err(why)),
        };
        // As for a panel's.
        let mut panels = self.registry.registered.panels.iter();
        if panels.any(|p| p.id == id && matches!(p.kind, PanelKind::Command(_))) {
            return Ok(Err(two_commands(&id)));
        }
        Ok(self.registry.tool_spec(&tool)?.and_then(|spec| {
            let enter = spec.keys.iter().any(|(key, ..)| *key == egui::Key::Enter);
            if enter || spec.look.takes.contains_key(&Command::Apply) {
                return Err(ENTER_IS_ITS_ACTIONS.into());
            }
            spec.look.command = true;
            Ok(())
        }))
    }

    fn drop(&mut self, _: Resource<ToolHandle>) -> engine::Result<()> {
        Ok(())
    }
}

// `registry` has only resources, but every imported interface gets a trait.
impl Host for State {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_object_a_section_can_be_for_has_its_name() {
        assert_eq!(APPLIES_TO.map(|(_, objects)| objects), AppliesTo::ALL);
    }
}
