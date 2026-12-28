//! The commands a plugin adds: what's kept of each, and the `command` and
//! `param` handles that set it up.

use std::collections::BTreeMap;

use gw_plugin_api::names::{icon_named, shortcut_named};
use gw_plugin_api::serde_json::{Value, json};
use gw_plugin_api::{
    CommandInput, Menu, Param, ParamChoice, ParamKind, ParamRange, ParamValues, Role, When,
};

use super::menu::{MAX_GROUP, menus};
use super::{Keywords, ONLY_IN_REGISTER, Registering, named, role_named};
use crate::bindings::gausswerk::plugin::registry::{
    HostCommand, HostCommandValues, HostParam, Point, Rgb,
};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;
use crate::manifest::check_item_id;

/// The most parameters a command has, and options a choice.
const MAX_PARAMS: usize = 100;

/// The largest count a parameter takes: its range is of `f64`s, which past
/// this skip whole numbers.
const MAX_COUNT: u64 = 1 << 53;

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

/// A command's parameter.
#[derive(Clone, Debug)]
pub(crate) struct ParamSpec {
    id: String,
    name: String,
    hint: String,
    kind: KindSpec,
    default: Value,
    advanced: bool,
    /// The switch or choice it depends on, and for a choice, which.
    when: Option<(String, Option<String>)>,
}

/// What a parameter takes.
#[derive(Clone, Debug)]
enum KindSpec {
    Switch,
    Number(RangeSpec),
    Count(RangeSpec),
    Choice(Vec<OptionSpec>),
    Color,
    Point,
}

#[derive(Clone, Debug)]
struct RangeSpec {
    min: f64,
    max: f64,
    unit: String,
    logarithmic: bool,
}

#[derive(Clone, Debug)]
struct OptionSpec {
    id: String,
    name: String,
    hint: String,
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
        let of = |p: &ParamSpec| {
            let value = values.get(&p.id).and_then(|v| p.kind.value(v));
            let value = value.ok_or_else(|| format!("no value for `{}`", p.id))?;
            Ok((p.id.clone(), value))
        };
        self.params.iter().map(of).collect()
    }

    /// The parameters' defaults.
    pub(crate) fn defaults(&self) -> ParamValues {
        let of = |p: &ParamSpec| (p.id.clone(), p.default.clone());
        self.params.iter().map(of).collect()
    }
}

fn kept(text: &str) -> &'static str {
    text.to_owned().leak()
}

impl RangeSpec {
    fn new(min: f64, max: f64) -> Self {
        Self {
            min,
            max,
            unit: String::new(),
            logarithmic: false,
        }
    }

    fn kept(&self) -> ParamRange<'static> {
        ParamRange {
            logarithmic: self.logarithmic,
            unit: kept(&self.unit),
            ..ParamRange::new(self.min, self.max)
        }
    }
}

impl ParamSpec {
    fn kept(&self) -> Param<'static> {
        let kind = match &self.kind {
            KindSpec::Switch => ParamKind::Switch,
            KindSpec::Number(range) => ParamKind::Number(range.kept()),
            KindSpec::Count(range) => ParamKind::Count(range.kept()),
            KindSpec::Choice(options) => {
                let options = options.iter().map(|o| ParamChoice {
                    id: kept(&o.id),
                    name: kept(&o.name),
                    hint: kept(&o.hint),
                });
                ParamKind::Choice(options.collect::<Vec<_>>().leak())
            }
            KindSpec::Color => ParamKind::Color,
            KindSpec::Point => ParamKind::Point,
        };
        let when = self.when.as_ref().map(|(on, choice)| match choice {
            Some(choice) => When::Is(kept(on), kept(choice)),
            None => When::On(kept(on)),
        });
        Param {
            hint: kept(&self.hint),
            advanced: self.advanced,
            when,
            ..Param::new(kept(&self.id), kept(&self.name), kind)
        }
    }
}

/// The value of a parameter as a command's run is lent it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ParamValue {
    Switch(bool),
    Number(f64),
    Count(u64),
    Choice(String),
    Color(Rgb),
    Point(Point),
}

/// The values a command runs with, by its parameters' ids.
pub(crate) type LentParams = BTreeMap<String, ParamValue>;

impl KindSpec {
    /// `value` as one of this kind.
    fn value(&self, value: &Value) -> Option<ParamValue> {
        let three = || {
            let list = value.as_array()?;
            let at = |i: usize| Some(list.get(i)?.as_f64()? as f32);
            Some((at(0)?, at(1)?, at(2)?))
        };
        Some(match self {
            Self::Switch => ParamValue::Switch(value.as_bool()?),
            Self::Number(_) => ParamValue::Number(value.as_f64()?),
            Self::Count(_) => ParamValue::Count(value.as_u64()?),
            Self::Choice(_) => ParamValue::Choice(value.as_str()?.to_owned()),
            Self::Color => ParamValue::Color(three()?),
            Self::Point => ParamValue::Point(three()?),
        })
    }

    fn range(&mut self) -> Option<&mut RangeSpec> {
        match self {
            Self::Number(range) | Self::Count(range) => Some(range),
            _ => None,
        }
    }
}

/// Fails unless `id` can name a parameter or an option of one.
fn check_param_id(id: &str) -> Result<(), String> {
    let fits = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '_');
    match (1..=64).contains(&id.len()) && id.chars().all(fits) {
        true => Ok(()),
        false => Err(format!(
            "id {id:?} isn't 1 to 64 lowercase letters, digits and `_`"
        )),
    }
}

/// The options of a choice, none of them twice.
fn options_of(options: Vec<(String, String)>) -> Result<Vec<OptionSpec>, String> {
    if options.len() > MAX_PARAMS {
        return Err(format!("more than {MAX_PARAMS} options"));
    }
    let mut specs: Vec<OptionSpec> = Vec::with_capacity(options.len());
    for (id, name) in options {
        check_param_id(&id)?;
        if specs.iter().any(|o| o.id == id) {
            return Err(format!("two options named {id}"));
        }
        let hint = String::new();
        specs.push(OptionSpec { id, name, hint });
    }
    Ok(specs)
}

/// The host's side of a `command` handle: its command's number.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct CommandHandle;

/// The host's side of a `param` handle: its command's number, and its own
/// among that one's parameters.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct ParamHandle {
    command: usize,
    param: usize,
}

/// The host's side of a `command-values` handle, lent to `commands.run`:
/// the values are the store's (`JobState::values`).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentValues;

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

    /// Adds a parameter to command `handle`, if `checked` is what it takes
    /// and its default.
    fn add_param(
        &mut self,
        handle: &Resource<CommandHandle>,
        (id, name): (String, String),
        checked: Result<(KindSpec, Value), String>,
    ) -> HostResult<Resource<ParamHandle>> {
        let spec = match self.registry.command_spec(handle)? {
            Ok(spec) => spec,
            Err(why) => return Ok(Err(why)),
        };
        let (kind, default) = match check_param_id(&id).and(checked) {
            Ok(checked) => checked,
            Err(why) => return Ok(Err(format!("parameter {id:?}: {why}"))),
        };
        if spec.params.iter().any(|p| p.id == id) {
            return Ok(Err(format!("two parameters named {id}")));
        }
        if spec.params.len() >= MAX_PARAMS {
            return Ok(Err(format!("more than {MAX_PARAMS} parameters")));
        }
        spec.params.push(ParamSpec {
            id,
            name,
            hint: String::new(),
            kind,
            default,
            advanced: false,
            when: None,
        });
        let param = spec.params.len() - 1;
        let command = handle.rep() as usize;
        Ok(Ok(self.table.push(ParamHandle { command, param })?))
    }

    /// Sets the parameter of `handle` up with `set`, which is given those
    /// added before it too.
    fn set_param(
        &mut self,
        handle: &Resource<ParamHandle>,
        set: impl FnOnce(&mut ParamSpec, &[ParamSpec]) -> Result<(), String>,
    ) -> HostResult {
        let &ParamHandle { command, param } = self.table.get(handle)?;
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let commands = &mut self.registry.registered.commands;
        let params = commands.get_mut(command).map(|c| &mut c.params[..]);
        let (before, rest) = params
            .and_then(|params| params.split_at_mut_checked(param))
            .ok_or_else(|| format_err!("no command {command}"))?;
        let spec = rest.first_mut();
        let spec = spec.ok_or_else(|| format_err!("no parameter {param}"))?;
        Ok(set(spec, before))
    }

    /// The value of parameter `id` in the running command, which `of_kind`
    /// takes if it's one of `kind`.
    fn param_value<T>(
        &self,
        id: &str,
        kind: &str,
        of_kind: impl FnOnce(&ParamValue) -> Option<T>,
    ) -> HostResult<T> {
        let values = self.job.values.as_ref();
        let values = values.ok_or_else(|| format_err!("no command is running"))?;
        Ok(match values.get(id) {
            Some(value) => of_kind(value).ok_or_else(|| format!("parameter {id:?} isn't a {kind}")),
            None => Err(format!("the command has no parameter {id:?}")),
        })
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
        let checked = Ok((KindSpec::Switch, json!(default)));
        self.add_param(&command, (id, label), checked)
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
        // Compared, a NaN fails too.
        let fits = min.is_finite() && max.is_finite() && min < max;
        let checked = if !fits {
            Err(format!("a range from {min} to {max}"))
        } else if !(min..=max).contains(&default) {
            Err(format!("a default of {default}, outside {min} to {max}"))
        } else {
            let range = RangeSpec::new(min, max);
            Ok((KindSpec::Number(range), json!(default)))
        };
        self.add_param(&command, (id, label), checked)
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
        let checked = if min >= max || max > MAX_COUNT {
            Err(format!("a range from {min} to {max}"))
        } else if !(min..=max).contains(&default) {
            Err(format!("a default of {default}, outside {min} to {max}"))
        } else {
            let range = RangeSpec::new(min as f64, max as f64);
            Ok((KindSpec::Count(range), json!(default)))
        };
        self.add_param(&command, (id, label), checked)
    }

    fn add_choice(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        options: Vec<(String, String)>,
        default: String,
    ) -> HostResult<Resource<ParamHandle>> {
        let checked =
            options_of(options).and_then(|options| match options.iter().any(|o| o.id == default) {
                true => Ok((KindSpec::Choice(options), json!(default))),
                false => Err(format!("a default of {default:?}, which is no option")),
            });
        self.add_param(&command, (id, label), checked)
    }

    fn add_color(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        (r, g, b): Rgb,
    ) -> HostResult<Resource<ParamHandle>> {
        let fits = [r, g, b].iter().all(|c| (0.0..=1.0).contains(c));
        let checked = match fits {
            true => Ok((KindSpec::Color, json!([r, g, b]))),
            false => Err(format!("a default of {r}, {g}, {b} (0 to 1 each expected)")),
        };
        self.add_param(&command, (id, label), checked)
    }

    fn add_point(
        &mut self,
        command: Resource<CommandHandle>,
        id: String,
        label: String,
        (x, y, z): Point,
    ) -> HostResult<Resource<ParamHandle>> {
        let checked = match [x, y, z].iter().all(|v| v.is_finite()) {
            true => Ok((KindSpec::Point, json!([x, y, z]))),
            false => Err(format!("a default of {x}, {y}, {z}")),
        };
        self.add_param(&command, (id, label), checked)
    }

    fn drop(&mut self, _: Resource<CommandHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostParam for State {
    fn set_hint(&mut self, param: Resource<ParamHandle>, hint: String) -> HostResult {
        self.set_param(&param, |spec, _| {
            spec.hint = hint;
            Ok(())
        })
    }

    fn set_option_hints(&mut self, param: Resource<ParamHandle>, hints: Vec<String>) -> HostResult {
        self.set_param(&param, |spec, _| {
            let KindSpec::Choice(options) = &mut spec.kind else {
                return Err(format!("parameter {} isn't a choice", spec.id));
            };
            if options.len() != hints.len() {
                let (given, there) = (hints.len(), options.len());
                return Err(format!("{given} hints for {there} options"));
            }
            for (option, hint) in options.iter_mut().zip(hints) {
                option.hint = hint;
            }
            Ok(())
        })
    }

    fn set_unit(&mut self, param: Resource<ParamHandle>, unit: String) -> HostResult {
        self.set_param(&param, |spec, _| {
            let range = spec.kind.range();
            range.ok_or("only numbers and counts have a unit")?.unit = unit;
            Ok(())
        })
    }

    fn set_logarithmic(&mut self, param: Resource<ParamHandle>) -> HostResult {
        self.set_param(&param, |spec, _| {
            let range = spec.kind.range();
            let range = range.ok_or("only numbers and counts have a slider")?;
            if range.min <= 0.0 {
                return Err(format!("a range from {}, not from above 0", range.min));
            }
            range.logarithmic = true;
            Ok(())
        })
    }

    fn set_advanced(&mut self, param: Resource<ParamHandle>) -> HostResult {
        self.set_param(&param, |spec, _| {
            spec.advanced = true;
            Ok(())
        })
    }

    fn set_when(
        &mut self,
        param: Resource<ParamHandle>,
        on: String,
        choice: Option<String>,
    ) -> HostResult {
        self.set_param(&param, |spec, before| {
            let kind = before.iter().find(|p| p.id == on).map(|p| &p.kind);
            let fits = match (kind, &choice) {
                (Some(KindSpec::Switch), None) => true,
                (Some(KindSpec::Choice(options)), Some(choice)) => {
                    options.iter().any(|o| o.id == *choice)
                }
                _ => false,
            };
            if !fits {
                return Err(match choice {
                    Some(choice) => format!("no choice {on:?} before it with a {choice:?}"),
                    None => format!("no switch {on:?} before it"),
                });
            }
            spec.when = Some((on, choice));
            Ok(())
        })
    }

    fn drop(&mut self, param: Resource<ParamHandle>) -> engine::Result<()> {
        self.table.delete(param)?;
        Ok(())
    }
}

impl HostCommandValues for State {
    fn switch(&mut self, _: Resource<LentValues>, id: String) -> HostResult<bool> {
        self.param_value(&id, "switch", |value| match value {
            ParamValue::Switch(on) => Some(*on),
            _ => None,
        })
    }

    fn number(&mut self, _: Resource<LentValues>, id: String) -> HostResult<f64> {
        self.param_value(&id, "number", |value| match value {
            ParamValue::Number(number) => Some(*number),
            _ => None,
        })
    }

    fn count(&mut self, _: Resource<LentValues>, id: String) -> HostResult<u64> {
        self.param_value(&id, "count", |value| match value {
            ParamValue::Count(count) => Some(*count),
            _ => None,
        })
    }

    fn choice(&mut self, _: Resource<LentValues>, id: String) -> HostResult<String> {
        self.param_value(&id, "choice", |value| match value {
            ParamValue::Choice(choice) => Some(choice.clone()),
            _ => None,
        })
    }

    fn color(&mut self, _: Resource<LentValues>, id: String) -> HostResult<Rgb> {
        self.param_value(&id, "color", |value| match value {
            ParamValue::Color(color) => Some(*color),
            _ => None,
        })
    }

    fn point(&mut self, _: Resource<LentValues>, id: String) -> HostResult<Point> {
        self.param_value(&id, "point", |value| match value {
            ParamValue::Point(point) => Some(*point),
            _ => None,
        })
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentValues>) -> engine::Result<()> {
        Ok(())
    }
}
