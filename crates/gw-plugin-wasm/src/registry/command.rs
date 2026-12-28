//! The commands a plugin adds: what's kept of each, and the `command` handle
//! that sets it up. Their parameters are in `params.rs`.

use gw_plugin_api::names::{icon_named, shortcut_named};
use gw_plugin_api::serde_json::json;
use gw_plugin_api::{CommandInput, Menu, Param, ParamValues, Role};

pub(crate) use self::params::LentParams;
use self::params::{KindSpec, ParamSpec, kept};
#[expect(unreachable_pub, reason = "`bindgen!` re-exports them with `pub use`")]
pub use self::params::{LentValues, ParamHandle};
use super::menu::{MAX_GROUP, menus};
use super::{Keywords, ONLY_IN_REGISTER, Registering, named, role_named};
use crate::bindings::gausswerk::plugin::registry::{HostCommand, Point, Rgb};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;
use crate::manifest::check_item_id;

mod params;

/// A command the plugin added.
#[derive(Clone, Debug)]
pub(crate) struct CommandSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub details: String,
    pub help: String,
    pub keywords: Keywords,
    /// By its name, as [`gw_plugin_api::CommandAbout::icon`].
    pub icon: String,
    pub place: Place,
    pub order: i32,
    /// The keys that run it, by their names.
    pub shortcuts: Vec<String>,
    /// The label and order of its button in the selection bar, if it has one.
    pub bar: Option<(String, i32)>,
    pub needs: Vec<Need>,
    pub params: Vec<ParamSpec>,
}

/// Where the app shows a command.
#[derive(Clone, Debug)]
pub(crate) enum Place {
    Rail(Role),
    /// In this menu, in this group of it.
    Menu(Menu, String),
}

/// What has to be there for a command to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    SelectedSplats,
    SelectedFaces,
    /// Either of them.
    Selection,
    /// Selected splats, or a splat layer to work on.
    Splats,
    SplatLayer,
    MeshLayer,
}

/// What commands can need, by name (`command.add-need`).
pub(crate) const NEEDS: [(&str, Need); 6] = [
    ("selected-splats", Need::SelectedSplats),
    ("selected-faces", Need::SelectedFaces),
    ("selection", Need::Selection),
    ("splats", Need::Splats),
    ("splat-layer", Need::SplatLayer),
    ("mesh-layer", Need::MeshLayer),
];

impl Need {
    /// What to do for it to be there, unless it is.
    fn missing(self, input: &CommandInput<'_>) -> Option<&'static str> {
        let splats = || input.counts().selected > 0;
        let faces = || input.face_counts().selected > 0;
        let splat_layer = input.active_splat_layer().is_some();
        let (there, why_not) = match self {
            Self::SelectedSplats => (splats(), "Select some splats first."),
            Self::SelectedFaces => (faces(), "Select some mesh faces first."),
            Self::Selection => (splats() || faces(), "Select some splats or faces first."),
            Self::Splats => (
                splat_layer || splats(),
                "Pick a splat layer, or select splats.",
            ),
            Self::SplatLayer => (splat_layer, "Pick a splat layer first."),
            Self::MeshLayer => (
                input.active_layer().is_some() && !splat_layer,
                "Pick a mesh layer first.",
            ),
        };
        (!there).then_some(why_not)
    }
}

impl CommandSpec {
    pub(super) fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            description: String::new(),
            details: String::new(),
            help: String::new(),
            keywords: Keywords::default(),
            icon: "puzzle-piece".into(),
            place: Place::Rail(Role::More),
            order: i32::MAX,
            shortcuts: Vec::new(),
            bar: None,
            needs: Vec::new(),
            params: Vec::new(),
        }
    }

    /// The parameters as the app takes them, for as long as it runs: it borrows
    /// them, lists within lists, which leaves no other place to keep them. Once
    /// per load of the plugin.
    pub(crate) fn kept_params(&self) -> &'static [Param<'static>] {
        self.params
            .iter()
            .map(ParamSpec::kept)
            .collect::<Vec<_>>()
            .leak()
    }

    /// The keys that run it, kept as [`Self::kept_params`] are.
    pub(crate) fn kept_shortcuts(&self) -> &'static [&'static str] {
        let keys = self.shortcuts.iter().map(|k| kept(k));
        keys.collect::<Vec<_>>().leak()
    }

    /// Why it can't run on `input`: what it needs that isn't there.
    pub(crate) fn why_not(&self, input: &CommandInput<'_>) -> Option<&'static str> {
        self.needs.iter().find_map(|need| need.missing(input))
    }

    /// `values`, which the app checked, as the plugin reads them.
    pub(crate) fn lent(&self, values: &ParamValues) -> Result<LentParams, String> {
        self.params.iter().map(|p| p.lent(values)).collect()
    }

    /// The parameters' defaults.
    pub(crate) fn defaults(&self) -> ParamValues {
        self.params.iter().map(ParamSpec::default).collect()
    }
}

/// The host's side of a `command` handle: its command's number.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct CommandHandle;

impl Registering {
    /// The command of `handle`, while the plugin registers.
    fn command_spec(&mut self, handle: &Resource<CommandHandle>) -> HostResult<&mut CommandSpec> {
        if !self.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let i = handle.rep() as usize;
        let command = self.registered.commands.get_mut(i);
        Ok(Ok(command.ok_or_else(|| format_err!("no command {i}"))?))
    }

    /// Adds a command named `name`, for its number.
    pub(super) fn add_command(&mut self, id: String, name: String) -> Result<u32, String> {
        if !self.runs_commands {
            return Err("the plugin doesn't export `commands`".into());
        }
        check_item_id(&id)?;
        let added = &self.registered;
        if added.commands.iter().any(|c| c.id == id) {
            return Err(format!("two commands named {id}"));
        }
        // The app shows it as one of either, by its id.
        if added.panels.iter().any(|p| p.id == id) {
            return Err(format!("a panel is named {id}"));
        }
        if added.menu_items.iter().any(|m| m.id == id) {
            return Err(format!("a menu item is named {id}"));
        }
        if name.trim().is_empty() {
            return Err(format!("command {id} without a name"));
        }
        let commands = &mut self.registered.commands;
        commands.push(CommandSpec::new(id, name));
        Ok(commands.len() as u32 - 1)
    }

    /// Fails if a command has `id`, which a panel or menu item is to have.
    pub(super) fn check_not_a_command(&self, id: &str) -> Result<(), String> {
        match self.registered.commands.iter().any(|c| c.id == id) {
            true => Err(format!("a command is named {id}")),
            false => Ok(()),
        }
    }
}

impl State {
    /// Sets command `handle` up with `set`.
    fn set_command(
        &mut self,
        handle: &Resource<CommandHandle>,
        set: impl FnOnce(&mut CommandSpec) -> Result<(), String>,
    ) -> HostResult {
        Ok(self.registry.command_spec(handle)?.and_then(set))
    }
}

impl HostCommand for State {
    fn set_description(
        &mut self,
        command: Resource<CommandHandle>,
        description: String,
    ) -> HostResult {
        self.set_command(&command, |spec| {
            spec.description = description;
            Ok(())
        })
    }

    fn set_details(&mut self, command: Resource<CommandHandle>, details: String) -> HostResult {
        self.set_command(&command, |spec| {
            spec.details = details;
            Ok(())
        })
    }

    fn set_help(&mut self, command: Resource<CommandHandle>, help: String) -> HostResult {
        self.set_command(&command, |spec| {
            spec.help = help;
            Ok(())
        })
    }

    fn set_keywords(
        &mut self,
        command: Resource<CommandHandle>,
        keywords: Vec<String>,
    ) -> HostResult {
        self.set_command(&command, |spec| spec.keywords.set(keywords))
    }

    fn set_icon(&mut self, command: Resource<CommandHandle>, icon: String) -> HostResult {
        self.set_command(&command, |spec| match icon_named(&icon) {
            Some(_) => {
                spec.icon = icon;
                Ok(())
            }
            None => Err(format!("no icon {icon:?}")),
        })
    }

    fn set_order(&mut self, command: Resource<CommandHandle>, order: i32) -> HostResult {
        self.set_command(&command, |spec| {
            spec.order = order;
            Ok(())
        })
    }

    fn set_role(&mut self, command: Resource<CommandHandle>, role: String) -> HostResult {
        self.set_command(&command, |spec| {
            let role = role_named(&role).ok_or_else(|| format!("no role {role:?}"))?;
            spec.place = Place::Rail(role);
            // Keys run what's in a menu.
            spec.shortcuts.clear();
            Ok(())
        })
    }

    fn set_menu(
        &mut self,
        command: Resource<CommandHandle>,
        menu: String,
        group: String,
    ) -> HostResult {
        self.set_command(&command, |spec| {
            let menu = named(&menus(), &menu).ok_or_else(|| format!("no menu {menu:?}"))?;
            if group.chars().count() > MAX_GROUP {
                return Err(format!("a group over {MAX_GROUP} characters"));
            }
            spec.place = Place::Menu(menu, group);
            Ok(())
        })
    }

    fn add_shortcut(&mut self, command: Resource<CommandHandle>, keys: String) -> HostResult {
        let taken = match shortcut_named(&keys) {
            Ok(shortcut) => self.registry.registered.has_shortcut(&shortcut),
            Err(why) => return Ok(Err(why)),
        };
        self.set_command(&command, |spec| {
            if matches!(spec.place, Place::Rail(_)) {
                return Err(format!("command {} isn't in a menu", spec.id));
            }
            if taken {
                return Err(format!("one of the plugin's menu items has {keys:?}"));
            }
            spec.shortcuts.push(keys);
            Ok(())
        })
    }

    fn set_selection_bar(
        &mut self,
        command: Resource<CommandHandle>,
        label: String,
        order: i32,
    ) -> HostResult {
        self.set_command(&command, |spec| {
            spec.bar = Some((label, order));
            Ok(())
        })
    }

    fn add_need(&mut self, command: Resource<CommandHandle>, need: String) -> HostResult {
        self.set_command(&command, |spec| {
            let need = named(&NEEDS, &need).ok_or_else(|| format!("no need {need:?}"))?;
            if !spec.needs.contains(&need) {
                spec.needs.push(need);
            }
            Ok(())
        })
    }

    fn add_switch(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        default: bool,
    ) -> HostResult<Resource<ParamHandle>> {
        let declared = Ok((KindSpec::Switch, json!(default)));
        self.add_param(&command, (id, label), declared)
    }

    fn add_number(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        default: f64,
        min: f64,
        max: f64,
    ) -> HostResult<Resource<ParamHandle>> {
        let declared = KindSpec::number(default, min, max);
        self.add_param(&command, (id, label), declared)
    }

    fn add_count(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        default: u64,
        min: u64,
        max: u64,
    ) -> HostResult<Resource<ParamHandle>> {
        let declared = KindSpec::count(default, min, max);
        self.add_param(&command, (id, label), declared)
    }

    fn add_choice(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        options: Vec<(String, String)>,
        default: String,
    ) -> HostResult<Resource<ParamHandle>> {
        let declared = KindSpec::choice(&default, options);
        self.add_param(&command, (id, label), declared)
    }

    fn add_color(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        default: Rgb,
    ) -> HostResult<Resource<ParamHandle>> {
        self.add_param(&command, (id, label), KindSpec::color(default))
    }

    fn add_point(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        default: Point,
    ) -> HostResult<Resource<ParamHandle>> {
        self.add_param(&command, (id, label), KindSpec::point(default))
    }

    fn drop(&mut self, _: Resource<CommandHandle>) -> engine::Result<()> {
        Ok(())
    }
}
