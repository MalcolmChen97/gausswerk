//! Settings by name (`document.setting` and `editing.set-setting` for the
//! scene's, which are the lighting; [`layer`] for a layer's, [`view`] for the
//! viewport's, [`shared`] for the options tools share), read and set a value at a time. A name rather than a record of fields, because a record
//! can't gain a field within a WIT version and a name can be added at any
//! time; a name the app doesn't have reads none. The WIT file lists the
//! names, and the lists become `wit/names.txt`'s sets, and so the SDK's
//! constants.

pub(crate) mod layer;
pub(crate) mod shared;
pub(crate) mod view;

use gw_plugin_api::gw_core::lighting::LightingSettings;

use crate::bindings::gausswerk::plugin::host::SettingValue;

/// The tone mappings' names, in
/// [`ToneMapping::ALL`](gw_plugin_api::gw_core::environment::ToneMapping::ALL)'s
/// order.
pub(crate) const TONE_MAPPINGS: [&str; 3] = ["pbr-neutral", "aces", "none"];

/// A setting of the settings `S`: where it is in them, and what it takes.
/// Where is a function to a `&mut`, which serves both for reading (from a
/// copy) and for setting.
enum Field<S> {
    Flag(fn(&mut S) -> &mut bool),
    /// Which finite numbers it takes, and how an error says it.
    Number(fn(&mut S) -> &mut f32, fn(f32) -> bool, &'static str),
    Color(fn(&mut S) -> &mut [f32; 3]),
    /// An index into the choices' names; one past the end is the first.
    Choice(fn(&mut S) -> &mut usize, &'static [&'static str]),
}

impl<S: Clone> Field<S> {
    /// What it takes, as an error says it.
    fn takes(&self) -> String {
        match self {
            Self::Flag(_) => "a flag".into(),
            Self::Number(_, _, range) => (*range).into(),
            Self::Color(_) => "a color, each of its parts 0 or more".into(),
            Self::Choice(_, names) => format!("one of {}", names.join(", ")),
        }
    }

    /// Its value in `settings`.
    fn read(&self, settings: &S) -> SettingValue {
        let mut s = settings.clone();
        match self {
            Self::Flag(f) => SettingValue::Flag(*f(&mut s)),
            Self::Number(f, ..) => SettingValue::Number(*f(&mut s)),
            Self::Color(f) => {
                let [r, g, b] = *f(&mut s);
                SettingValue::Color((r, g, b))
            }
            Self::Choice(f, names) => {
                let name = names.get(*f(&mut s)).unwrap_or(&names[0]);
                SettingValue::Choice((*name).into())
            }
        }
    }

    /// Sets it, named `name`, to `value` in `settings`, or says why it can't.
    fn write(&self, settings: &mut S, name: &str, value: SettingValue) -> Result<(), String> {
        let wrong = || format!("{name} takes {}", self.takes());
        match (self, value) {
            (Self::Flag(f), SettingValue::Flag(v)) => *f(settings) = v,
            (Self::Number(f, takes, _), SettingValue::Number(v)) if v.is_finite() && takes(v) => {
                *f(settings) = v;
            }
            (Self::Color(f), SettingValue::Color((r, g, b)))
                if [r, g, b].iter().all(|c| c.is_finite() && *c >= 0.0) =>
            {
                *f(settings) = [r, g, b];
            }
            (Self::Choice(f, names), SettingValue::Choice(choice)) => {
                let i = names.iter().position(|&n| n == choice);
                *f(settings) = i.ok_or_else(wrong)?;
            }
            _ => return Err(wrong()),
        }
        Ok(())
    }
}

/// Settings a call set by name: those `names` names, as `to` has them.
#[derive(Debug, PartialEq)]
pub(crate) struct Changed<S> {
    names: Vec<String>,
    to: S,
}

impl<S: Copy> Changed<S> {
    pub(crate) fn new(name: String, to: S) -> Self {
        Self {
            names: vec![name],
            to,
        }
    }

    /// The settings as the call left them.
    pub(crate) fn to(&self) -> S {
        self.to
    }

    /// Setting `name` was set too, which made them `to`.
    pub(crate) fn add(&mut self, name: String, to: S) {
        self.to = to;
        if !self.names.contains(&name) {
            self.names.push(name);
        }
    }

    /// Sets those named in `settings`, leaving the others.
    fn onto(
        &self,
        settings: &mut S,
        get: fn(&S, &str) -> Option<SettingValue>,
        set: fn(&mut S, &str, SettingValue) -> Result<(), String>,
    ) {
        for name in &self.names {
            if let Some(value) = get(&self.to, name) {
                // Checked when the plugin set it.
                let _ = set(settings, name, value);
            }
        }
    }
}

const ANY: &str = "a number";
const NOT_NEGATIVE: &str = "a number, 0 or more";
const ABOVE_ZERO: &str = "a number above 0";
const UNIT: &str = "a number from 0 to 1";

/// Setting `name`, if the app has it.
fn field(name: &str) -> Option<Field<LightingSettings>> {
    use Field::{Flag, Number};
    let any = |_| true;
    let not_negative = |v| v >= 0.0;
    let above_zero = |v| v > 0.0;
    let unit = |v| (0.0..=1.0).contains(&v);
    Some(match name.strip_prefix("lighting.")? {
        "environment-intensity" => {
            Number(|l| &mut l.environment_intensity, not_negative, NOT_NEGATIVE)
        }
        "environment-rotation" => Number(|l| &mut l.environment_rotation, any, ANY),
        "show-environment" => Flag(|l| &mut l.show_environment),
        "background-blur" => Number(|l| &mut l.background_blur, unit, UNIT),
        "sun" => Flag(|l| &mut l.sun),
        "sun-azimuth" => Number(|l| &mut l.sun_azimuth, any, ANY),
        "sun-elevation" => Number(
            |l| &mut l.sun_elevation,
            |v| (-90.0..=90.0).contains(&v),
            "a number from -90 to 90",
        ),
        "sun-intensity" => Number(|l| &mut l.sun_intensity, not_negative, NOT_NEGATIVE),
        "sun-color" => Field::Color(|l| &mut l.sun_color),
        "shadows" => Flag(|l| &mut l.shadows),
        "exposure" => Number(|l| &mut l.exposure, any, ANY),
        "tone-mapping" => Field::Choice(|l| &mut l.tone_mapping, &TONE_MAPPINGS),
        "exposure-splats" => Flag(|l| &mut l.exposure_splats),
        "contact-shadows" => Flag(|l| &mut l.contact_shadows),
        "contact-strength" => Number(|l| &mut l.contact_strength, unit, UNIT),
        "contact-reach" => Number(|l| &mut l.contact_reach, above_zero, ABOVE_ZERO),
        "relight" => Flag(|l| &mut l.relight),
        "sky-occlusion" => Flag(|l| &mut l.sky_occlusion),
        _ => return None,
    })
}

/// Setting `name` of `lighting`, if the app has it.
pub(crate) fn get(lighting: &LightingSettings, name: &str) -> Option<SettingValue> {
    Some(field(name)?.read(lighting))
}

/// Sets setting `name` of `lighting` to `value`, or says why it can't.
pub(crate) fn set(
    lighting: &mut LightingSettings,
    name: &str,
    value: SettingValue,
) -> Result<(), String> {
    let field = field(name).ok_or_else(|| no_setting(name))?;
    field.write(lighting, name, value)
}

fn no_setting(name: &str) -> String {
    format!("no setting {name}")
}

/// The names the WIT file lists in the comment above `function` of `block`,
/// which reads a setting (`setting` of `resource document`,
/// `view-setting` of `interface app-control`), with the kind each says it
/// is.
#[cfg(test)]
pub(crate) fn listed((block, function): (&str, &str)) -> Vec<(String, String)> {
    let wit = include_str!("../wit/gausswerk.wit");
    let (_, body) = wit.split_once(&format!("{block} {{")).expect("the block");
    let (above, _) = body
        .split_once(&format!(" {function}: func("))
        .expect("the function");
    let mut names: Vec<_> = above
        .trim_end()
        .lines()
        .rev()
        .map_while(|line| line.trim().strip_prefix("//"))
        // A name's line; one going on with what the last says is further in.
        .filter_map(|line| line.strip_prefix("   ").filter(|l| !l.starts_with(' ')))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let kind = words.next()?.trim_end_matches([',', ':']);
            Some((name.into(), kind.into()))
        })
        .collect();
    names.reverse();
    names
}

/// The kind of `value`, as the WIT file's lists say it.
#[cfg(test)]
fn kind(value: &SettingValue) -> &'static str {
    match value {
        SettingValue::Flag(_) => "flag",
        SettingValue::Number(_) => "number",
        SettingValue::Color(_) => "color",
        SettingValue::Choice(_) => "choice",
        SettingValue::Text(_) => "text",
        SettingValue::Vector(_) => "vector",
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::environment::ToneMapping;

    use super::*;

    #[test]
    fn the_wit_file_lists_each_setting_with_its_kind() {
        let listed = listed(("resource document", "setting"));
        // As many as `LightingSettings` has fields.
        assert_eq!(listed.len(), 18);
        let lighting = LightingSettings::default();
        for (name, listed) in &listed {
            let value = get(&lighting, name).unwrap_or_else(|| panic!("no {name}"));
            assert_eq!(kind(&value), listed, "{name}");
        }
    }

    #[test]
    fn each_setting_is_set_to_what_it_reads() {
        assert_eq!(TONE_MAPPINGS.len(), ToneMapping::ALL.len());
        // What an index past the end reads as, here and in the app.
        assert_eq!(ToneMapping::ALL[0], ToneMapping::default());
        let mut lighting = LightingSettings::default();
        let set_to = |name: &str| match get(&LightingSettings::default(), name).unwrap() {
            SettingValue::Flag(v) => SettingValue::Flag(!v),
            SettingValue::Number(v) => SettingValue::Number(v * 0.5 + 0.25),
            SettingValue::Color((r, g, b)) => SettingValue::Color((b, g, r)),
            SettingValue::Choice(_) => SettingValue::Choice("aces".into()),
            other => panic!("no lighting setting is a {}", kind(&other)),
        };
        for (name, _) in listed(("resource document", "setting")) {
            let value = set_to(&name);
            set(&mut lighting, &name, value.clone()).unwrap();
            // The WIT's types have no `PartialEq`.
            let read = format!("{:?}", get(&lighting, &name));
            assert_eq!(read, format!("{:?}", Some(value)), "{name}");
        }
        assert_eq!(lighting.tone_mapping(), ToneMapping::Aces);
        assert_ne!(lighting, LightingSettings::default());
    }

    #[test]
    fn a_value_out_of_range_or_of_another_kind_is_refused() {
        let mut lighting = LightingSettings::default();
        let refused =
            |lighting: &mut LightingSettings, name, value| set(lighting, name, value).unwrap_err();
        let error = refused(
            &mut lighting,
            "lighting.background-blur",
            SettingValue::Number(2.0),
        );
        assert_eq!(error, "lighting.background-blur takes a number from 0 to 1");
        let error = refused(&mut lighting, "lighting.sun", SettingValue::Number(1.0));
        assert_eq!(error, "lighting.sun takes a flag");
        let error = refused(
            &mut lighting,
            "lighting.exposure",
            SettingValue::Number(f32::NAN),
        );
        assert_eq!(error, "lighting.exposure takes a number");
        let error = refused(
            &mut lighting,
            "lighting.tone-mapping",
            SettingValue::Choice("filmic".into()),
        );
        assert_eq!(
            error,
            "lighting.tone-mapping takes one of pbr-neutral, aces, none"
        );
        let text = SettingValue::Text("aces".into());
        let error = refused(&mut lighting, "lighting.tone-mapping", text);
        assert!(error.starts_with("lighting.tone-mapping takes one of"));
        let vector = SettingValue::Vector((1.0, 1.0, 1.0));
        let error = refused(&mut lighting, "lighting.sun-color", vector);
        assert!(error.starts_with("lighting.sun-color takes a color"));
        let error = refused(&mut lighting, "lighting.fog", SettingValue::Flag(true));
        assert_eq!(error, "no setting lighting.fog");
        assert!(get(&lighting, "view.rings").is_none());
        assert_eq!(lighting, LightingSettings::default());
    }
}
