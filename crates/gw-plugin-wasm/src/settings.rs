//! The scene's settings by name (`document.setting`, `editing.set-setting`):
//! the lighting, read and set a value at a time. A name rather than a
//! record of fields, because a record can't gain a field within a WIT
//! version and a name can be added at any time; a name the app doesn't
//! have reads none.

use gw_plugin_api::gw_core::environment::ToneMapping;
use gw_plugin_api::gw_core::lighting::LightingSettings;

use crate::bindings::gausswerk::plugin::host::SettingValue;

/// The tone mappings' names, in [`ToneMapping::ALL`]'s order.
const TONE_MAPPINGS: [&str; 3] = ["pbr-neutral", "aces", "none"];

type Flag = fn(&mut LightingSettings) -> &mut bool;
type Number = fn(&mut LightingSettings) -> &mut f32;
type Color = fn(&mut LightingSettings) -> &mut [f32; 3];

/// A setting: where it is in [`LightingSettings`], and what it takes.
enum Field {
    Flag(Flag),
    /// Which finite numbers it takes, and how an error says it.
    Number(Number, fn(f32) -> bool, &'static str),
    Color(Color),
    ToneMapping,
}

impl Field {
    /// What it takes, as an error says it.
    fn takes(&self) -> String {
        match self {
            Self::Flag(_) => "a flag".into(),
            Self::Number(_, _, range) => (*range).into(),
            Self::Color(_) => "a color, each of its parts 0 or more".into(),
            Self::ToneMapping => format!("one of {}", TONE_MAPPINGS.join(", ")),
        }
    }
}

const ANY: &str = "a number";
const NOT_NEGATIVE: &str = "a number, 0 or more";
const ABOVE_ZERO: &str = "a number above 0";
const UNIT: &str = "a number from 0 to 1";

/// Setting `name`, if the app has it.
fn field(name: &str) -> Option<Field> {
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
        "tone-mapping" => Field::ToneMapping,
        "exposure-splats" => Flag(|l| &mut l.exposure_splats),
        "contact-shadows" => Flag(|l| &mut l.contact_shadows),
        "contact-strength" => Number(|l| &mut l.contact_strength, unit, UNIT),
        "contact-reach" => Number(|l| &mut l.contact_reach, above_zero, ABOVE_ZERO),
        "relight" => Flag(|l| &mut l.relight),
        "captured-light" => Number(|l| &mut l.captured_light, above_zero, ABOVE_ZERO),
        "sky-occlusion" => Flag(|l| &mut l.sky_occlusion),
        _ => return None,
    })
}

/// Setting `name` of `lighting`, if the app has it.
pub(crate) fn get(lighting: &LightingSettings, name: &str) -> Option<SettingValue> {
    // The fields are reached through `&mut`, so that one table serves both
    // ways: a copy is cheap.
    let mut l = lighting.clone();
    Some(match field(name)? {
        Field::Flag(f) => SettingValue::Flag(*f(&mut l)),
        Field::Number(f, ..) => SettingValue::Number(*f(&mut l)),
        Field::Color(f) => {
            let [r, g, b] = *f(&mut l);
            SettingValue::Color((r, g, b))
        }
        Field::ToneMapping => {
            let i = ToneMapping::ALL
                .iter()
                .position(|&t| t == l.tone_mapping())
                .unwrap_or_default();
            SettingValue::Choice(TONE_MAPPINGS[i].into())
        }
    })
}

/// Sets setting `name` of `lighting` to `value`, or says why it can't.
pub(crate) fn set(
    lighting: &mut LightingSettings,
    name: &str,
    value: SettingValue,
) -> Result<(), String> {
    let field = field(name).ok_or_else(|| format!("no setting {name}"))?;
    let wrong = || format!("{name} takes {}", field.takes());
    match (&field, value) {
        (Field::Flag(f), SettingValue::Flag(v)) => *f(lighting) = v,
        (Field::Number(f, takes, _), SettingValue::Number(v)) if v.is_finite() && takes(v) => {
            *f(lighting) = v;
        }
        (Field::Color(f), SettingValue::Color((r, g, b)))
            if [r, g, b].iter().all(|c| c.is_finite() && *c >= 0.0) =>
        {
            *f(lighting) = [r, g, b];
        }
        (Field::ToneMapping, SettingValue::Choice(choice)) => {
            let i = TONE_MAPPINGS
                .iter()
                .position(|&t| t == choice)
                .ok_or_else(wrong)?;
            lighting.tone_mapping = i;
        }
        _ => return Err(wrong()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names the WIT file lists under `document.setting`, with the
    /// kind each says it is.
    fn listed() -> Vec<(String, String)> {
        let wit = include_str!("../wit/gausswerk.wit");
        wit.lines()
            .filter_map(|line| line.trim().strip_prefix("//"))
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let name = words.next()?.strip_prefix("lighting.")?;
                Some((
                    format!("lighting.{name}"),
                    words.next()?.trim_end_matches([',', ':']).into(),
                ))
            })
            .collect()
    }

    #[test]
    fn the_wit_file_lists_each_setting_with_its_kind() {
        let listed = listed();
        // As many as `LightingSettings` has fields.
        assert_eq!(listed.len(), 19);
        let lighting = LightingSettings::default();
        for (name, kind) in &listed {
            let value = get(&lighting, name).unwrap_or_else(|| panic!("no {name}"));
            let is = match value {
                SettingValue::Flag(_) => "flag",
                SettingValue::Number(_) => "number",
                SettingValue::Color(_) => "color",
                SettingValue::Choice(_) => "choice",
            };
            assert_eq!(is, kind, "{name}");
        }
    }

    #[test]
    fn the_settings_and_tone_mappings_are_names_txt_s() {
        use std::collections::BTreeSet;
        let listed: BTreeSet<String> = listed().into_iter().map(|(name, _)| name).collect();
        let names: BTreeSet<String> = crate::names::set("setting")
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(listed, names);
        let tone_mappings: BTreeSet<&str> = TONE_MAPPINGS.into_iter().collect();
        assert_eq!(tone_mappings, crate::names::set("tone-mapping"));
    }

    #[test]
    fn each_setting_is_set_to_what_it_reads() {
        assert_eq!(TONE_MAPPINGS.len(), ToneMapping::ALL.len());
        let mut lighting = LightingSettings::default();
        let set_to = |name: &str| match get(&LightingSettings::default(), name).unwrap() {
            SettingValue::Flag(v) => SettingValue::Flag(!v),
            SettingValue::Number(v) => SettingValue::Number(v * 0.5 + 0.25),
            SettingValue::Color((r, g, b)) => SettingValue::Color((b, g, r)),
            SettingValue::Choice(_) => SettingValue::Choice("aces".into()),
        };
        for (name, _) in listed() {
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
        let error = refused(&mut lighting, "lighting.fog", SettingValue::Flag(true));
        assert_eq!(error, "no setting lighting.fog");
        assert!(get(&lighting, "view.rings").is_none());
        assert_eq!(lighting, LightingSettings::default());
    }
}
