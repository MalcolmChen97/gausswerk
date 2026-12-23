//! A layer's settings by name (`layer.setting`, `editing.set-layer-setting`):
//! its color adjustment and how it takes part in the lighting. An edit sets
//! a whole part of a layer ([`LayerChange`]), such as all of the color
//! adjustment, so a setting's edit is its part as the call's edits before
//! leave it, with the one value changed.

use gw_plugin_api::gw_core::{ColorAdjust, ContactShadowSettings, Layer, LayerChange};

use super::{ABOVE_ZERO, ANY, Field, no_setting};
use crate::bindings::gausswerk::plugin::host::SettingValue;

/// A layer's parts that have settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerSettings {
    pub(crate) adjust: ColorAdjust,
    contact_shadows: ContactShadowSettings,
    relit: bool,
    captured_light: f32,
    light_baked: bool,
}

#[cfg(wire)]
crate::wire::wire!(struct LayerSettings {
    adjust, contact_shadows, relit, captured_light, light_baked,
});
#[cfg(wire)]
crate::wire::wire!(struct ColorAdjust { hue_deg, saturation, brightness, opacity });
#[cfg(wire)]
crate::wire::wire!(struct ContactShadowSettings { casts, receives, captured });

impl LayerSettings {
    pub(crate) fn of(layer: &Layer) -> Self {
        Self {
            adjust: layer.adjust,
            contact_shadows: layer.contact_shadows,
            relit: layer.relit,
            captured_light: layer.captured_light,
            light_baked: layer.light_baked,
        }
    }

    /// Makes `change`, if it's of a part with settings.
    pub(crate) fn make(&mut self, change: &LayerChange) {
        match change {
            LayerChange::Adjust(adjust) => self.adjust = *adjust,
            LayerChange::ContactShadows(settings) => self.contact_shadows = *settings,
            LayerChange::Relit(relit) => self.relit = *relit,
            LayerChange::CapturedLight(light) => self.captured_light = *light,
            LayerChange::LightBaked(baked) => self.light_baked = *baked,
            _ => {}
        }
    }
}

/// `change` sets a part with settings.
pub(crate) fn is_setting(change: &LayerChange) -> bool {
    matches!(
        change,
        LayerChange::Adjust(_)
            | LayerChange::ContactShadows(_)
            | LayerChange::Relit(_)
            | LayerChange::CapturedLight(_)
            | LayerChange::LightBaked(_)
    )
}

/// A setting: where it is, and the change that sets its part.
struct Setting {
    field: Field<LayerSettings>,
    part: fn(&LayerSettings) -> LayerChange,
    /// Mesh layers don't have it.
    splats_only: bool,
}

/// Setting `name`, if the app has it.
fn setting(name: &str) -> Option<Setting> {
    use Field::{Flag, Number};
    // Below this the adjustment can't be undone from the colors, which
    // merging layers does.
    let least = |v| v >= 0.01;
    let above_zero = |v| v > 0.0;
    let color = |field| Setting {
        field,
        part: |s| LayerChange::Adjust(s.adjust),
        splats_only: false,
    };
    let contact = |field, splats_only| Setting {
        field,
        part: |s| LayerChange::ContactShadows(s.contact_shadows),
        splats_only,
    };
    const LEAST: &str = "a number, 0.01 or more";
    Some(match name {
        "color.hue" => color(Number(|s| &mut s.adjust.hue_deg, |_| true, ANY)),
        "color.saturation" => color(Number(|s| &mut s.adjust.saturation, least, LEAST)),
        "color.brightness" => color(Number(|s| &mut s.adjust.brightness, least, LEAST)),
        "color.opacity" => color(Number(
            |s| &mut s.adjust.opacity,
            |v| (0.01..=1.0).contains(&v),
            "a number from 0.01 to 1",
        )),
        "lighting.casts-contact-shadows" => contact(Flag(|s| &mut s.contact_shadows.casts), false),
        "lighting.receives-contact-shadows" => {
            contact(Flag(|s| &mut s.contact_shadows.receives), false)
        }
        "lighting.captured-together" => contact(Flag(|s| &mut s.contact_shadows.captured), true),
        "lighting.relit" => Setting {
            field: Flag(|s| &mut s.relit),
            part: |s| LayerChange::Relit(s.relit),
            splats_only: false,
        },
        "lighting.captured-light" => Setting {
            field: Number(|s| &mut s.captured_light, above_zero, ABOVE_ZERO),
            part: |s| LayerChange::CapturedLight(s.captured_light),
            splats_only: true,
        },
        "lighting.light-baked" => Setting {
            field: Flag(|s| &mut s.light_baked),
            part: |s| LayerChange::LightBaked(s.light_baked),
            splats_only: true,
        },
        _ => return None,
    })
}

/// Whether only splat layers have setting `name`.
pub(crate) fn splats_only(name: &str) -> bool {
    setting(name).is_some_and(|s| s.splats_only)
}

/// Setting `name` of `settings`, if a layer of meshes (`meshes`) or of
/// splats has it.
pub(crate) fn get(settings: &LayerSettings, meshes: bool, name: &str) -> Option<SettingValue> {
    let setting = setting(name).filter(|s| !(meshes && s.splats_only))?;
    Some(setting.field.read(settings))
}

/// Sets setting `name` of `settings`, a layer's of meshes (`meshes`) or
/// splats, to `value`: the change that does so, or why it can't.
pub(crate) fn set(
    settings: &mut LayerSettings,
    meshes: bool,
    name: &str,
    value: SettingValue,
) -> Result<LayerChange, String> {
    let setting = setting(name).ok_or_else(|| no_setting(name))?;
    if meshes && setting.splats_only {
        return Err(format!("{name} is a setting of splat layers"));
    }
    setting.field.write(settings, name, value)?;
    Ok((setting.part)(settings))
}

#[cfg(test)]
mod tests {
    use super::super::{kind, listed};
    use super::*;

    fn new() -> LayerSettings {
        LayerSettings::of(&Layer::new(""))
    }

    #[test]
    fn the_wit_file_lists_each_layer_setting_with_its_kind() {
        let listed = listed("resource layer");
        // As many as the parts with settings have fields.
        assert_eq!(listed.len(), 10);
        for (name, listed) in &listed {
            let value = get(&new(), false, name).unwrap_or_else(|| panic!("no {name}"));
            assert_eq!(kind(&value), listed, "{name}");
        }
    }

    #[test]
    fn each_layer_setting_is_set_to_what_it_reads_by_its_change_alone() {
        let mut changed = new();
        for (name, _) in listed("resource layer") {
            let value = match get(&new(), false, &name).unwrap() {
                SettingValue::Flag(v) => SettingValue::Flag(!v),
                SettingValue::Number(v) => SettingValue::Number(v * 0.5 + 0.25),
                other => panic!("{name}: {other:?}"),
            };
            let change = set(&mut changed.clone(), false, &name, value.clone()).unwrap();
            assert!(is_setting(&change), "{name}");
            changed.make(&change);
            // The WIT's types have no `PartialEq`.
            let read = format!("{:?}", get(&changed, false, &name));
            assert_eq!(read, format!("{:?}", Some(value)), "{name}");
        }
        assert_ne!(changed.adjust, ColorAdjust::IDENTITY);
    }

    #[test]
    fn a_layer_setting_that_cant_be_is_refused() {
        let refused =
            |meshes, name, value| set(&mut new(), meshes, name, value).expect_err("refused");
        assert_eq!(
            refused(false, "color.opacity", SettingValue::Number(0.0)),
            "color.opacity takes a number from 0.01 to 1"
        );
        assert_eq!(
            refused(false, "color.hue", SettingValue::Flag(true)),
            "color.hue takes a number"
        );
        assert_eq!(
            refused(false, "lighting.sun", SettingValue::Flag(true)),
            "no setting lighting.sun"
        );
        assert_eq!(
            refused(true, "lighting.captured-light", SettingValue::Number(2.0)),
            "lighting.captured-light is a setting of splat layers"
        );
        assert!(get(&new(), true, "lighting.captured-light").is_none());
        assert!(get(&new(), true, "color.hue").is_some());
    }
}
