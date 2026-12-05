//! The scene's lighting and background settings, shared by the app (which
//! renders with them) and the Scene's lighting sections (which edit them through
//! [`crate::EditorContext::lighting`]). They light meshes, and splats where
//! they're relit; contact shadows darken splats too.

use gw_core::environment::{HdrImage, ToneMapping};
use serde::{Deserialize, Serialize};

/// What the Scene's lighting sections set. Saved between sessions and in projects
/// (the environment map itself isn't part of it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingSettings {
    pub environment_intensity: f32,
    /// Turn of the environment map around the up axis, in degrees.
    pub environment_rotation: f32,
    /// Show the environment map behind everything (else a solid color).
    pub show_environment: bool,
    /// Blur of the shown environment (0–1).
    pub background_blur: f32,
    pub sun: bool,
    /// Direction of the sun relative to the environment map, in degrees:
    /// azimuth 0 = the map's center, elevation 90 = straight up.
    pub sun_azimuth: f32,
    pub sun_elevation: f32,
    pub sun_intensity: f32,
    /// Linear RGB.
    pub sun_color: [f32; 3],
    pub shadows: bool,
    /// Exposure in stops (EV).
    pub exposure: f32,
    /// Index into [`ToneMapping::ALL`].
    pub tone_mapping: usize,
    /// The exposure applies to splats too, so both brighten together.
    pub exposure_splats: bool,
    /// Soft shadows from the sky between meshes and splats.
    pub contact_shadows: bool,
    /// How dark contact shadows get (0–1).
    pub contact_strength: f32,
    /// How far away things still block the sky, in mesh sizes.
    pub contact_reach: f32,
    /// Relight the splats of relit layers with the environment and sun.
    pub relight: bool,
    /// How bright the light was when the splats were captured, relative to
    /// the environment map.
    pub captured_light: f32,
    /// Relit splats find how much of the sky they see.
    pub sky_occlusion: bool,
}

impl Default for LightingSettings {
    fn default() -> Self {
        Self {
            environment_intensity: 1.0,
            environment_rotation: 0.0,
            show_environment: false,
            background_blur: 0.0,
            sun: false,
            sun_azimuth: 45.0,
            sun_elevation: 50.0,
            sun_intensity: 3.0,
            sun_color: [1.0, 0.96, 0.9],
            shadows: true,
            exposure: 0.0,
            tone_mapping: 0,
            exposure_splats: true,
            contact_shadows: false,
            contact_strength: Self::CONTACT_STRENGTH,
            contact_reach: Self::CONTACT_REACH,
            relight: false,
            captured_light: 1.0,
            sky_occlusion: true,
        }
    }
}

impl LightingSettings {
    /// Contact shadows' default strength and reach (the renderer's defaults).
    pub const CONTACT_STRENGTH: f32 = 1.0;
    pub const CONTACT_REACH: f32 = 4.0;

    /// The tone mapping chosen.
    pub fn tone_mapping(&self) -> ToneMapping {
        ToneMapping::ALL
            .get(self.tone_mapping)
            .copied()
            .unwrap_or_default()
    }

    /// The splats' share of the exposure (a multiplier of linear light).
    pub fn splat_exposure(&self) -> f32 {
        if self.exposure_splats {
            self.exposure.exp2()
        } else {
            1.0
        }
    }

    /// Points the sun at the brightest part of `env` (usually its sun).
    pub fn match_sun_to(&mut self, env: &HdrImage) {
        let (azimuth, elevation) = env.brightest_direction();
        self.sun_azimuth = azimuth;
        self.sun_elevation = elevation;
        self.sun = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sun_matches_the_brightest_spot() {
        let mut settings = LightingSettings::default();
        let mut pixels = vec![[0.1; 3]; 64 * 32];
        // Row 8 of 32 is 45° up; column 48 of 64 is 90° to the right.
        pixels[8 * 64 + 48] = [100.0; 3];
        settings.match_sun_to(&HdrImage::new("sun", 64, 32, pixels));
        assert!(settings.sun);
        assert!(
            (settings.sun_azimuth - 92.8).abs() < 1.0,
            "{}",
            settings.sun_azimuth
        );
        assert!(
            (settings.sun_elevation - 42.2).abs() < 1.0,
            "{}",
            settings.sun_elevation
        );
    }
}
