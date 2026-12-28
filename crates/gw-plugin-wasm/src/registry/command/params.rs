//! A command's parameters: what's kept of each and its checks, the `param`
//! handle that sets one up, and the values lent to a command's run
//! (`command-values`).

use std::collections::BTreeMap;

use gw_plugin_api::serde_json::{Value, json};
use gw_plugin_api::{Param, ParamChoice, ParamKind, ParamRange, ParamValues, When};

use super::super::ONLY_IN_REGISTER;
use super::CommandHandle;
use crate::bindings::gausswerk::plugin::registry::{HostCommandValues, HostParam, Point, Rgb};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;

/// The most parameters a command has, and options a choice.
const MAX_PARAMS: usize = 100;

/// The largest count a parameter takes: its range is of `f64`s, which past
/// this skip whole numbers.
const MAX_COUNT: u64 = 1 << 53;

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
pub(super) enum KindSpec {
    Switch,
    Number(RangeSpec),
    Count(RangeSpec),
    Choice(Vec<OptionSpec>),
    Color,
    Point,
}

#[derive(Clone, Debug)]
pub(super) struct RangeSpec {
    min: f64,
    max: f64,
    unit: String,
    logarithmic: bool,
}

#[derive(Clone, Debug)]
pub(super) struct OptionSpec {
    id: String,
    name: String,
    hint: String,
}

/// `text` for as long as the app runs.
pub(super) fn kept(text: &str) -> &'static str {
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
    /// Its id and default.
    pub(super) fn default(&self) -> (String, Value) {
        (self.id.clone(), self.default.clone())
    }

    /// Its id and its value among `values`, as the plugin reads it.
    pub(super) fn lent(&self, values: &ParamValues) -> Result<(String, ParamValue), String> {
        let value = values.get(&self.id).and_then(|v| self.kind.value(v));
        let value = value.ok_or_else(|| format!("no value for `{}`", self.id))?;
        Ok((self.id.clone(), value))
    }

    /// As the app takes it, for as long as it runs.
    pub(super) fn kept(&self) -> Param<'static> {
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

/// What a new parameter takes and its default, or what's wrong with them.
pub(super) type Declared = Result<(KindSpec, Value), String>;

impl KindSpec {
    pub(super) fn number(default: f64, min: f64, max: f64) -> Declared {
        // Compared, a NaN fails too.
        if !(min.is_finite() && max.is_finite() && min < max) {
            return Err(format!("a range from {min} to {max}"));
        }
        if !(min..=max).contains(&default) {
            return Err(format!("a default of {default}, outside {min} to {max}"));
        }
        Ok((Self::Number(RangeSpec::new(min, max)), json!(default)))
    }

    pub(super) fn count(default: u64, min: u64, max: u64) -> Declared {
        if min >= max || max > MAX_COUNT {
            return Err(format!("a range from {min} to {max}"));
        }
        if !(min..=max).contains(&default) {
            return Err(format!("a default of {default}, outside {min} to {max}"));
        }
        let range = RangeSpec::new(min as f64, max as f64);
        Ok((Self::Count(range), json!(default)))
    }

    pub(super) fn choice(default: &str, options: Vec<(String, String)>) -> Declared {
        let options = options_of(options)?;
        match options.iter().any(|o| o.id == default) {
            true => Ok((Self::Choice(options), json!(default))),
            false => Err(format!("a default of {default:?}, which is no option")),
        }
    }

    pub(super) fn color((r, g, b): Rgb) -> Declared {
        match [r, g, b].iter().all(|c| (0.0..=1.0).contains(c)) {
            true => Ok((Self::Color, json!([r, g, b]))),
            false => Err(format!("a default of {r}, {g}, {b} (0 to 1 each expected)")),
        }
    }

    pub(super) fn point((x, y, z): Point) -> Declared {
        match [x, y, z].iter().all(|v| v.is_finite()) {
            true => Ok((Self::Point, json!([x, y, z]))),
            false => Err(format!("a default of {x}, {y}, {z}")),
        }
    }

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

impl State {
    /// Adds a parameter to command `handle`, by its id and name, unless
    /// something's wrong with it.
    pub(super) fn add_param(
        &mut self,
        handle: &Resource<CommandHandle>,
        (id, name): (String, String),
        declared: Declared,
    ) -> HostResult<Resource<ParamHandle>> {
        let spec = match self.registry.command_spec(handle)? {
            Ok(spec) => spec,
            Err(why) => return Ok(Err(why)),
        };
        let (kind, default) = match check_param_id(&id).and(declared) {
            Ok(declared) => declared,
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
