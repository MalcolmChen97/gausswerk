//! How the Lighting panel's settings ([`LightingSettings`], in the plugin
//! API) become the renderer's lights, and the lighting data worked out from
//! the scene: the environment's irradiance and where the sun casts shadows.

use glam::{Mat3, Vec3};
use gw_core::environment::HdrImage;
use gw_core::mesh::Id;
use gw_plugin_api::LightingSettings;
use gw_render::relight::{IrradianceSh, irradiance_sh};
use gw_render::{Background, ContactShadows, Lighting, Relight, Sun, UpAxis};

/// Color behind everything when no environment is shown, in renders other
/// than the viewport's (which takes the theme's, [`Theme::viewport_background`]).
///
/// [`Theme::viewport_background`]: crate::theme::Theme::viewport_background
pub const BACKGROUND_GRAY: u8 = 20;

/// World direction → environment direction: the scene's up axis turned
/// to +Y, then the map's turn.
fn environment_rotation(settings: &LightingSettings, up: UpAxis) -> Mat3 {
    Mat3::from_rotation_y(-settings.environment_rotation.to_radians())
        * Mat3::from_quat(up.to_y_up())
}

/// The settings as the renderer takes them, for a scene whose up axis is `up`.
pub fn to_render(settings: &LightingSettings, up: UpAxis) -> Lighting {
    let rotation = environment_rotation(settings, up);
    let (azimuth, elevation) = (
        settings.sun_azimuth.to_radians(),
        settings.sun_elevation.to_radians(),
    );
    let in_env = Vec3::new(
        elevation.cos() * azimuth.sin(),
        elevation.sin(),
        -elevation.cos() * azimuth.cos(),
    );
    Lighting {
        environment_intensity: settings.environment_intensity,
        environment_rotation: rotation,
        background: if settings.show_environment {
            Background::Environment {
                blur: settings.background_blur,
            }
        } else {
            Background::Solid
        },
        background_color: [f32::from(BACKGROUND_GRAY) / 255.0; 3],
        background_top: [f32::from(BACKGROUND_GRAY) / 255.0; 3],
        sun: settings.sun.then(|| Sun {
            // The rotation is orthonormal: its transpose is its inverse.
            direction: rotation.transpose() * in_env,
            color: Vec3::from(settings.sun_color),
            intensity: settings.sun_intensity,
            shadows: settings.shadows,
        }),
        exposure: settings.exposure,
        tone_mapping: settings.tone_mapping(),
        contact_shadows: settings.contact_shadows.then_some(ContactShadows {
            strength: settings.contact_strength,
            reach: settings.contact_reach,
        }),
        // The app sets it from the document (`ShadowRegion`).
        splat_shadow_region: None,
    }
}

/// The light to relight splats with, if they are relit. `environment` is
/// the environment map's irradiance; `region` (center, radius) is where sun
/// shadows and sky occlusion are worked out.
pub fn relight(
    settings: &LightingSettings,
    up: UpAxis,
    environment: &IrradianceSh,
    region: Option<(Vec3, f32)>,
) -> Option<Relight> {
    settings.relight.then(|| Relight {
        region,
        sun_shadows: settings.sun && settings.shadows,
        sky_occlusion: settings.sky_occlusion,
        ..Relight::new(
            &to_render(settings, up),
            environment,
            settings.captured_light,
        )
    })
}

/// The environment map's irradiance, worked out again only when the map
/// changes.
#[derive(Default)]
pub struct IrradianceCache {
    /// For which map (`None`: the default sky), once worked out.
    cached: Option<(Option<Id>, IrradianceSh)>,
}

impl IrradianceCache {
    /// The irradiance of `env` (`None`: the default sky).
    pub fn get(&mut self, env: Option<&HdrImage>) -> &IrradianceSh {
        let id = env.map(|e| e.id);
        if self.cached.as_ref().is_none_or(|(cached, _)| *cached != id) {
            let sh = match env {
                Some(env) => irradiance_sh(env),
                None => irradiance_sh(&gw_render::scene::default_sky()),
            };
            self.cached = Some((id, sh));
        }
        // Just filled in if it was empty.
        &self.cached.as_ref().unwrap().1
    }
}

/// Where splats take part in the sun's shadows (cast on meshes, or on each
/// other while relit): a sphere around the bulk of
/// the scene (`edit::scene_sphere`), found again only when the document
/// changes.
#[derive(Default)]
pub struct ShadowRegion {
    key: Option<(Id, u64)>,
    sphere: Option<(Vec3, f32)>,
}

impl ShadowRegion {
    pub fn get(
        &mut self,
        doc: &gw_core::Document,
        sphere: impl FnOnce() -> Option<(Vec3, f32)>,
    ) -> Option<(Vec3, f32)> {
        let key = (doc.id(), doc.revision());
        if self.key != Some(key) {
            self.key = Some(key);
            self.sphere = sphere();
        }
        self.sphere
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_follows_up_axis() {
        let settings = LightingSettings {
            sun: true,
            sun_elevation: 90.0,
            ..Default::default()
        };
        // Straight up in the scene, whichever axis that is.
        for up in UpAxis::ALL {
            let sun = to_render(&settings, up).sun.unwrap();
            let scene_up = up.to_y_up().inverse() * Vec3::Y;
            assert!(sun.direction.abs_diff_eq(scene_up, 1e-5), "{up:?}");
        }
    }

    #[test]
    fn contact_shadow_defaults_are_the_renderers() {
        let defaults = ContactShadows::default();
        assert_eq!(LightingSettings::CONTACT_STRENGTH, defaults.strength);
        assert_eq!(LightingSettings::CONTACT_REACH, defaults.reach);
    }
}
