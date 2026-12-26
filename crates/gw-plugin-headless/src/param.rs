//! A command's parameters: what each is, for a panel to draw and a recipe's
//! values to be checked against, and the values themselves.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Values of a command's parameters by their ids: a JSON object, as a recipe
/// has it and as settings are saved.
pub type ParamValues = Map<String, Value>;

/// One of a command's parameters ([`crate::Command::params`]). Build it from
/// [`Param::new`] with `..`, so a field added later keeps its default:
/// `Param { hint: "The share to keep.", ..Param::new("percent", "Share", kind) }`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Param<'a> {
    /// What recipes name it by: lowercase letters, digits and `_`, the name
    /// of its field in the command's settings.
    pub id: &'a str,
    /// Its label in a panel.
    pub name: &'a str,
    /// Tooltip: what it does, as sentences with their full stops.
    pub hint: &'a str,
    pub kind: ParamKind<'a>,
    /// Under Advanced in a panel.
    pub advanced: bool,
    /// When it has an effect: a panel hides it otherwise, and a recipe that
    /// gives it is wrong. `None` (the default): always.
    pub when: Option<When<'a>>,
    /// It may have no value, which its hint says the meaning of. Another
    /// one's is its default ([`crate::Command::defaults`]) when it isn't
    /// given; in a list's record it has to be.
    pub optional: bool,
}

/// What a [`Param`] takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamKind<'a> {
    /// `true` or `false`.
    Switch,
    Number(ParamRange<'a>),
    /// A whole number, in whole bounds.
    Count(ParamRange<'a>),
    /// One of these, by its id.
    Choice(&'a [ParamChoice<'a>]),
    /// `[r, g, b]` in sRGB, each 0 to 1.
    Color,
    /// `[x, y, z]` in the scene.
    Point,
    /// Up to `max` records, each with these fields.
    List {
        of: &'a [Param<'a>],
        max: usize,
    },
}

/// The values a number may have, its ends included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamRange<'a> {
    pub min: f64,
    pub max: f64,
    /// Whether a slider moves by factors rather than by steps, for a range
    /// over several orders of magnitude.
    pub logarithmic: bool,
    /// After the number, with the space before it if it has one (" %").
    pub unit: &'a str,
}

/// One of the values of a [`ParamKind::Choice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamChoice<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// Tooltip.
    pub hint: &'a str,
}

/// When a [`Param`] has an effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When<'a> {
    /// While this choice has this value.
    Is(&'a str, &'a str),
    /// While this switch is on.
    On(&'a str),
}

impl<'a> Param<'a> {
    /// Known by `id`, labelled `name`, the rest at its defaults.
    pub const fn new(id: &'a str, name: &'a str, kind: ParamKind<'a>) -> Self {
        Self {
            id,
            name,
            hint: "",
            kind,
            advanced: false,
            when: None,
            optional: false,
        }
    }
}

impl ParamRange<'static> {
    /// Any number a setting can hold.
    pub const ANY: Self = Self::new(f32::MIN as f64, f32::MAX as f64);
}

impl<'a> ParamRange<'a> {
    /// `min` to `max`, without a unit.
    pub const fn new(min: f64, max: f64) -> Self {
        Self {
            min,
            max,
            logarithmic: false,
            unit: "",
        }
    }
}

/// `settings`, a command's settings struct, as values.
///
/// # Panics
/// If it isn't a struct whose fields JSON can hold.
pub fn to_values(settings: &impl Serialize) -> ParamValues {
    match serde_json::to_value(settings) {
        Ok(Value::Object(values)) => values,
        other => panic!("a command's settings are a struct, not {other:?}"),
    }
}

/// `values` as a command's settings struct.
pub fn from_values<T: DeserializeOwned>(values: &ParamValues) -> Result<T, String> {
    serde_json::from_value(Value::Object(values.clone())).map_err(|e| e.to_string())
}

/// Whether `param`, one of `params`, has an effect with `values`.
pub fn has_effect(param: &Param<'_>, params: &[Param<'_>], values: &ParamValues) -> bool {
    let (on, holds) = match param.when {
        None => return true,
        Some(When::Is(id, choice)) => (id, values.get(id).and_then(Value::as_str) == Some(choice)),
        Some(When::On(id)) => (id, values.get(id) == Some(&Value::Bool(true))),
    };
    let on = params.iter().find(|p| p.id == on);
    holds && on.is_some_and(|p| has_effect(p, params, values))
}

/// `defaults` with `given` in their place, or what's wrong with `given`: a
/// name that's none of `params`, a value one doesn't take, or one that
/// has no effect with the others.
pub(crate) fn resolve(
    params: &[Param<'_>],
    defaults: ParamValues,
    given: &ParamValues,
) -> Result<ParamValues, String> {
    let mut values = defaults;
    for (id, value) in given {
        let param = find(params, id)?;
        if value.is_null() && param.optional {
            values.remove(id);
            continue;
        }
        check_value(param, value)?;
        values.insert(id.clone(), value.clone());
    }
    for id in given.keys() {
        let param = find(params, id)?;
        if !has_effect(param, params, &values) {
            return Err(match param.when {
                Some(When::Is(on, choice)) => {
                    format!("`{id}` has no effect unless `{on}` is `{choice}`")
                }
                Some(When::On(on)) => format!("`{id}` has no effect unless `{on}` is on"),
                None => unreachable!("it always has an effect"),
            });
        }
    }
    Ok(values)
}

/// `defaults` with those of `saved` that `params` take in their place.
pub(crate) fn saved(
    params: &[Param<'_>],
    defaults: ParamValues,
    saved: &ParamValues,
) -> ParamValues {
    let mut values = defaults;
    for (id, value) in saved {
        if find(params, id).is_ok_and(|p| check_value(p, value).is_ok()) {
            values.insert(id.clone(), value.clone());
        }
    }
    values
}

fn find<'a, 'b>(params: &'b [Param<'a>], id: &str) -> Result<&'b Param<'a>, String> {
    params.iter().find(|p| p.id == id).ok_or_else(|| {
        let known: Vec<_> = params.iter().map(|p| p.id).collect();
        match known[..] {
            [] => format!("there's no `{id}`: it takes no parameters"),
            _ => format!("there's no `{id}`, only {}", known.join(", ")),
        }
    })
}

/// Whether `param` takes `value`; if not, what it takes.
fn check_value(param: &Param<'_>, value: &Value) -> Result<(), String> {
    let id = param.id;
    let fits = match param.kind {
        ParamKind::Switch => value.is_boolean(),
        ParamKind::Number(range) => value.as_f64().is_some_and(|v| range.holds(v)),
        ParamKind::Count(range) => value.as_u64().is_some_and(|v| range.holds(v as f64)),
        ParamKind::Choice(choices) => value
            .as_str()
            .is_some_and(|v| choices.iter().any(|c| c.id == v)),
        ParamKind::Color => {
            numbers(value).is_some_and(|n| n.iter().all(|v| (0.0..=1.0).contains(v)))
        }
        ParamKind::Point => numbers(value).is_some(),
        ParamKind::List { of, max } => {
            let records = value.as_array().filter(|r| r.len() <= max);
            let Some(records) = records else {
                return Err(format!("`{id}` is {}, not {value}", param.kind.takes()));
            };
            for (i, record) in records.iter().enumerate() {
                check_record(of, record).map_err(|e| format!("`{id}`, item {}: {e}", i + 1))?;
            }
            true
        }
    };
    match fits {
        true => Ok(()),
        false => Err(format!("`{id}` is {}, not {value}", param.kind.takes())),
    }
}

/// Whether `record` is one with the fields `of`.
fn check_record(of: &[Param<'_>], record: &Value) -> Result<(), String> {
    let record = record.as_object().ok_or("not an object")?;
    if let Some(missing) = of
        .iter()
        .find(|p| !p.optional && !record.contains_key(p.id))
    {
        return Err(format!("no `{}`", missing.id));
    }
    resolve(of, ParamValues::new(), record).map(|_| ())
}

/// The three finite numbers of `value`, if that's what it is.
fn numbers(value: &Value) -> Option<[f64; 3]> {
    let list: Option<Vec<f64>> = value.as_array()?.iter().map(Value::as_f64).collect();
    list?.try_into().ok()
}

impl ParamRange<'_> {
    /// Compared as `f32`s, which settings mostly are: the `f32` nearest to
    /// an end may be past it.
    fn holds(&self, value: f64) -> bool {
        (self.min as f32..=self.max as f32).contains(&(value as f32))
    }
}

impl ParamKind<'_> {
    /// What it takes, in words: "a number from 0 to 4".
    pub fn takes(&self) -> String {
        match self {
            Self::Switch => "true or false".into(),
            Self::Number(ParamRange::ANY) => "a number".into(),
            Self::Number(r) => format!("a number from {} to {}{}", r.min, r.max, r.unit),
            Self::Count(r) => format!("a whole number from {} to {}{}", r.min, r.max, r.unit),
            Self::Choice(choices) => {
                let ids: Vec<_> = choices.iter().map(|c| c.id).collect();
                format!("one of {}", ids.join(", "))
            }
            Self::Color => "a color, three numbers from 0 to 1".into(),
            Self::Point => "a point, three numbers".into(),
            Self::List { of, max } => {
                let ids: Vec<_> = of.iter().map(|p| p.id).collect();
                format!("a list of at most {max}, each with {}", ids.join(", "))
            }
        }
    }
}

/// The values `text` gives for some of `params`, as on a command line:
/// `percent=25 refine=false`, or a JSON object, which a list needs. They're
/// not checked yet, but for being of their parameter's kind.
pub fn values_from_text(params: &[Param<'_>], text: &str) -> Result<ParamValues, String> {
    let text = text.trim();
    if text.starts_with('{') {
        return serde_json::from_str(text).map_err(|e| format!("not a JSON object: {e}"));
    }
    let mut values = ParamValues::new();
    for word in text.split_whitespace() {
        let (id, value) = word
            .split_once('=')
            .ok_or_else(|| format!("expected name=value, not {word}"))?;
        let param = find(params, id)?;
        let value = value_from_text(param.kind, value)
            .ok_or_else(|| format!("`{id}` is {}, not {value}", param.kind.takes()))?;
        if values.insert(id.into(), value).is_some() {
            return Err(format!("`{id}` is given twice"));
        }
    }
    Ok(values)
}

fn value_from_text(kind: ParamKind<'_>, text: &str) -> Option<Value> {
    match kind {
        ParamKind::Switch => text.parse::<bool>().ok().map(Value::from),
        ParamKind::Number(range) => {
            let number = text.strip_suffix(range.unit.trim()).unwrap_or(text);
            finite(number).map(Value::from)
        }
        ParamKind::Count(_) => count_from_text(text).map(Value::from),
        ParamKind::Choice(_) => Some(text.into()),
        ParamKind::Color | ParamKind::Point => {
            let parts: Option<Vec<f64>> = text.split(',').map(finite).collect();
            parts.filter(|p| p.len() == 3).map(Value::from)
        }
        ParamKind::List { .. } => serde_json::from_str(text).ok(),
    }
}

fn finite(text: &str) -> Option<f64> {
    text.parse().ok().filter(|v: &f64| v.is_finite())
}

/// A whole number: `1000000`, `1_000_000`, `250k` or `1.5M`.
fn count_from_text(text: &str) -> Option<u64> {
    let text = text.replace('_', "");
    let (number, factor) = match text.chars().last()? {
        'k' | 'K' => (&text[..text.len() - 1], 1e3),
        'm' | 'M' => (&text[..text.len() - 1], 1e6),
        _ => return text.parse().ok(),
    };
    let count = (finite(number)? * factor).round();
    (count >= 0.0).then_some(count as u64)
}

/// What's wrong with `params` and `defaults` as a pair: see
/// [`crate::command_problems`].
pub(crate) fn problems(params: &[Param<'_>], defaults: &ParamValues) -> Vec<String> {
    let mut problems = declared_wrong(params);
    for param in params {
        match defaults.get(param.id) {
            Some(value) => problems.extend(check_value(param, value).err()),
            None if param.optional => {}
            None => problems.push(format!("`{}` has no default", param.id)),
        }
    }
    let unknown = defaults.keys().filter(|id| find(params, id).is_err());
    problems.extend(unknown.map(|id| format!("default `{id}` is no parameter")));
    problems
}

/// What's wrong with `params` by themselves.
fn declared_wrong(params: &[Param<'_>]) -> Vec<String> {
    let mut problems = Vec::new();
    for (i, param) in params.iter().enumerate() {
        let id = param.id;
        let spelled = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if id.is_empty() || !id.chars().all(spelled) {
            problems.push(format!("`{id}` isn't lowercase letters, digits and _"));
        }
        if params[..i].iter().any(|p| p.id == id) {
            problems.push(format!("`{id}` twice"));
        }
        let kind_of = |on: &str| params.iter().find(|p| p.id == on).map(|p| p.kind);
        let fits = match param.when {
            None => true,
            Some(When::On(on)) => kind_of(on) == Some(ParamKind::Switch),
            Some(When::Is(on, choice)) => matches!(
                kind_of(on), Some(ParamKind::Choice(c)) if c.iter().any(|c| c.id == choice)
            ),
        };
        if !fits {
            problems.push(format!(
                "`{id}` depends on what isn't there: {:?}",
                param.when
            ));
        }
        if let ParamKind::List { of, .. } = param.kind {
            let inside = declared_wrong(of).into_iter();
            problems.extend(inside.map(|p| format!("`{id}`: {p}")));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const RULE: &[Param<'_>] = &[
        Param::new("size", "Size", ParamKind::Number(ParamRange::new(0.0, 1.0))),
        Param {
            optional: true,
            ..Param::new("invert", "Invert", ParamKind::Switch)
        },
    ];

    const PARAMS: &[Param<'_>] = &[
        Param::new(
            "keep",
            "Keep",
            ParamKind::Choice(&[
                ParamChoice {
                    id: "percent",
                    name: "Percent",
                    hint: "",
                },
                ParamChoice {
                    id: "count",
                    name: "Count",
                    hint: "",
                },
            ]),
        ),
        Param {
            when: Some(When::Is("keep", "percent")),
            ..Param::new(
                "percent",
                "Share",
                ParamKind::Number(ParamRange {
                    unit: " %",
                    ..ParamRange::new(0.1, 100.0)
                }),
            )
        },
        Param {
            when: Some(When::Is("keep", "count")),
            ..Param::new(
                "count",
                "Count",
                ParamKind::Count(ParamRange::new(1.0, 1e9)),
            )
        },
        Param::new("refine", "Refine", ParamKind::Switch),
        Param {
            when: Some(When::On("refine")),
            ..Param::new(
                "steps",
                "Steps",
                ParamKind::Count(ParamRange::new(50.0, 5000.0)),
            )
        },
        Param {
            optional: true,
            ..Param::new("from", "From", ParamKind::Point)
        },
        Param::new("rules", "Rules", ParamKind::List { of: RULE, max: 2 }),
    ];

    fn defaults() -> ParamValues {
        let values = json!({
            "keep": "percent", "percent": 50.0, "count": 1_000_000, "refine": true,
            "steps": 1000, "rules": [],
        });
        values.as_object().expect("an object").clone()
    }

    fn given(text: &str) -> Result<ParamValues, String> {
        resolve(PARAMS, defaults(), &values_from_text(PARAMS, text)?)
    }

    #[test]
    fn what_is_given_takes_the_defaults_place() {
        let values = given("percent=25% refine=false from=1,-2,0.5").expect("fits");
        assert_eq!(values["percent"], json!(25.0));
        assert_eq!(values["refine"], json!(false));
        assert_eq!(values["from"], json!([1.0, -2.0, 0.5]));
        assert_eq!(values["steps"], json!(1000));
        for (text, count) in [("1.5M", 1_500_000), ("250k", 250_000), ("1_000", 1000)] {
            let values = given(&format!("keep=count count={text}")).expect("fits");
            assert_eq!(values["count"], json!(count));
        }
        let values = given(r#"{"rules": [{"size": 0.5}, {"size": 1, "invert": true}]}"#);
        assert_eq!(values.expect("fits")["rules"][1]["size"], json!(1));
    }

    #[test]
    fn mistakes_are_named() {
        for (text, says) in [
            ("size=3", "there's no `size`"),
            ("percent", "expected name=value"),
            (
                "percent=0",
                "`percent` is a number from 0.1 to 100 %, not 0",
            ),
            ("percent=half", "not half"),
            ("percent=1 percent=2", "given twice"),
            ("keep=some", "one of percent, count"),
            ("count=5", "`count` has no effect unless `keep` is `count`"),
            ("refine=false steps=300", "unless `refine` is on"),
            ("keep=count count=-1", "a whole number"),
            ("from=1,2", "a point"),
            (
                r#"{"rules": [{"size": 0.5}, {}]}"#,
                "`rules`, item 2: no `size`",
            ),
            (r#"{"rules": [{"size": 7}]}"#, "item 1: `size` is"),
            (
                r#"{"rules": [{"size": 1}, {"size": 1}, {"size": 1}]}"#,
                "at most 2",
            ),
            (r#"{"percent": null}"#, "not null"),
        ] {
            let error = given(text).expect_err(text);
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    #[test]
    fn parameters_and_defaults_that_disagree_are_found() {
        assert_eq!(problems(PARAMS, &defaults()), Vec::<String>::new());
        let mut wrong = defaults();
        wrong.remove("percent");
        wrong.insert("steps".into(), json!(1));
        wrong.insert("other".into(), json!(1));
        assert_eq!(problems(PARAMS, &wrong).len(), 3);
        let alone = [Param {
            when: Some(When::On("refine")),
            ..Param::new("Steps", "Steps", ParamKind::Switch)
        }];
        assert_eq!(declared_wrong(&alone).len(), 2);
    }
}
