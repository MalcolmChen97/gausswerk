//! Lighting and background settings (environment map, sun, exposure) and
//! their panel. They light meshes only: splats carry their own baked light,
//! though contact shadows darken them where meshes block the sky.

use std::sync::Arc;

use eframe::egui;
use glam::{Mat3, Vec3};
use gw_core::environment::HdrImage;
use gw_core::mesh::Id;
use gw_render::relight::{IrradianceSh, irradiance_sh};
use gw_render::{Background, ContactShadows, Lighting, Relight, Sun, ToneMapping, UpAxis};

/// User-facing lighting settings, saved between sessions (except the
/// environment map itself).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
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
    /// See [`ContactShadows`].
    pub contact_strength: f32,
    pub contact_reach: f32,
    /// Relight the splats of relit layers with the environment and sun.
    pub relight: bool,
    /// How bright the light was when the splats were captured, relative to
    /// the environment map (see [`Relight::new`]).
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
            contact_strength: ContactShadows::default().strength,
            contact_reach: ContactShadows::default().reach,
            relight: false,
            captured_light: 1.0,
            sky_occlusion: true,
        }
    }
}

/// Color of the viewport behind everything when no environment is shown.
pub const BACKGROUND_GRAY: u8 = 20;

impl LightingSettings {
    /// World direction → environment direction: the scene's up axis turned
    /// to +Y, then the map's turn.
    fn environment_rotation(&self, up: UpAxis) -> Mat3 {
        Mat3::from_rotation_y(-self.environment_rotation.to_radians())
            * Mat3::from_quat(up.to_y_up())
    }

    /// The settings as the renderer takes them, for a scene whose up axis is `up`.
    pub fn to_render(&self, up: UpAxis) -> Lighting {
        let rotation = self.environment_rotation(up);
        let (azimuth, elevation) = (
            self.sun_azimuth.to_radians(),
            self.sun_elevation.to_radians(),
        );
        let in_env = Vec3::new(
            elevation.cos() * azimuth.sin(),
            elevation.sin(),
            -elevation.cos() * azimuth.cos(),
        );
        Lighting {
            environment_intensity: self.environment_intensity,
            environment_rotation: rotation,
            background: if self.show_environment {
                Background::Environment {
                    blur: self.background_blur,
                }
            } else {
                Background::Solid
            },
            background_color: [f32::from(BACKGROUND_GRAY) / 255.0; 3],
            sun: self.sun.then(|| Sun {
                // The rotation is orthonormal: its transpose is its inverse.
                direction: rotation.transpose() * in_env,
                color: Vec3::from(self.sun_color),
                intensity: self.sun_intensity,
                shadows: self.shadows,
            }),
            exposure: self.exposure,
            tone_mapping: ToneMapping::ALL
                .get(self.tone_mapping)
                .copied()
                .unwrap_or_default(),
            contact_shadows: self.contact_shadows.then_some(ContactShadows {
                strength: self.contact_strength,
                reach: self.contact_reach,
            }),
        }
    }

    /// The splats' share of the exposure (a multiplier of linear light).
    pub fn splat_exposure(&self) -> f32 {
        if self.exposure_splats {
            self.exposure.exp2()
        } else {
            1.0
        }
    }

    /// The light to relight splats with, if they are relit. `environment` is
    /// the environment map's irradiance; `region` (center, radius) is where
    /// sun shadows and sky occlusion are worked out.
    pub fn relight(
        &self,
        up: UpAxis,
        environment: &IrradianceSh,
        region: Option<(Vec3, f32)>,
    ) -> Option<Relight> {
        self.relight.then(|| Relight {
            region,
            sun_shadows: self.sun && self.shadows,
            sky_occlusion: self.sky_occlusion,
            ..Relight::new(&self.to_render(up), environment, self.captured_light)
        })
    }

    /// Points the sun at the brightest part of `env` (usually its sun).
    pub fn match_sun_to(&mut self, env: &HdrImage) {
        let (azimuth, elevation) = brightest_direction(env);
        self.sun_azimuth = azimuth;
        self.sun_elevation = elevation;
        self.sun = true;
    }
}

/// Azimuth and elevation (degrees) of the brightest spot of an
/// equirectangular map, averaged over small blocks so single hot pixels
/// don't win.
fn brightest_direction(env: &HdrImage) -> (f32, f32) {
    let block = (env.width / 128).max(1);
    let (w, h) = (env.width / block, env.height / block);
    let mut best = (0.0f32, 0, 0);
    for by in 0..h {
        for bx in 0..w {
            let mut sum = 0.0;
            for y in by * block..(by + 1) * block {
                for x in bx * block..(bx + 1) * block {
                    let [r, g, b] = env.pixels[(y * env.width + x) as usize];
                    sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                }
            }
            if sum > best.0 {
                best = (sum, bx, by);
            }
        }
    }
    let u = (best.1 as f32 + 0.5) / w.max(1) as f32;
    let v = (best.2 as f32 + 0.5) / h.max(1) as f32;
    ((u - 0.5) * 360.0, 90.0 - v * 180.0)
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

/// Where the sun casts shadows on relit splats: a sphere around the bulk of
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
        let key = (doc.id, doc.revision);
        if self.key != Some(key) {
            self.key = Some(key);
            self.sphere = sphere();
        }
        self.sphere
    }
}

/// What the panel asks the app to do.
#[derive(Default)]
pub struct LightingActions {
    pub load_environment: bool,
    pub default_environment: bool,
    pub capture_environment: bool,
}

/// Whether an environment can be captured from the splats, and how far
/// along a capture is.
pub enum CaptureState {
    Unavailable,
    Ready,
    Running(f32),
}

/// A relit splat layer that relighting won't suit well.
pub struct RelightWarning {
    pub layer: String,
    /// Share of its opacity in view-dependent splats (0–1).
    pub view_dependent: f32,
}

/// Measures the relit layers (`gw_core::relight`) again only when the
/// document changes, and only while asked (relighting is on).
#[derive(Default)]
pub struct RelightWarnings {
    /// Document id and revision measured.
    key: Option<(Id, u64)>,
    warnings: Vec<RelightWarning>,
}

impl RelightWarnings {
    pub fn get(&mut self, doc: &gw_core::Document) -> &[RelightWarning] {
        let key = (doc.id, doc.revision);
        if self.key != Some(key) {
            self.key = Some(key);
            let reports = gw_core::relight::layer_reports(doc);
            self.warnings = doc
                .layers
                .iter()
                .zip(reports)
                .filter(|(layer, _)| layer.relit)
                .filter_map(|(layer, report)| {
                    let share = report?.view_dependent;
                    (share > gw_core::relight::WARN_SHARE).then(|| RelightWarning {
                        layer: layer.name.clone(),
                        view_dependent: share,
                    })
                })
                .collect();
        }
        &self.warnings
    }
}

/// The relighting part of the Lighting panel.
fn relight_ui(ui: &mut egui::Ui, settings: &mut LightingSettings, warnings: &[RelightWarning]) {
    ui.checkbox(
        &mut settings.relight,
        egui::RichText::new("Relight splats").strong(),
    )
    .on_hover_text(
        "Splats follow the environment and the sun, like the meshes: each splat's color is \
         scaled by the light a surface facing its flat side gets now, over the light it got \
         from an overcast sky when captured. Layers can opt out (Layers panel: Relit).",
    );
    ui.add_enabled_ui(settings.relight, |ui| {
        egui::Grid::new("relight").num_columns(2).show(ui, |ui| {
            ui.label("Captured light").on_hover_text(
                "How bright the sky was when the splats were captured, relative to the \
                 environment map. Raise it if relit splats look too bright, lower it if \
                 they look too dark.",
            );
            ui.add(
                egui::Slider::new(&mut settings.captured_light, 0.25..=4.0)
                    .logarithmic(true)
                    .suffix("×"),
            );
            ui.end_row();
        });
        ui.checkbox(&mut settings.sky_occlusion, "Sky occlusion")
            .on_hover_text(
                "Work out how much of the sky each splat sees (worked out over a few frames \
                 after changes), so places that saw little of the captured sky, like under \
                 eaves and trees, still get the sun's full light.",
            );
        ui.label(
            egui::RichText::new(
                "Works best on matte surfaces captured under an overcast sky. Reflections \
                 and highlights stay where they were captured, and shadows of a sunny \
                 capture stay in. Layers block the sun if they cast contact shadows \
                 (Layers panel: Casts).",
            )
            .small()
            .weak(),
        );
        for w in warnings {
            ui.label(
                egui::RichText::new(format!(
                    "⚠ {}: {:.0} % view-dependent (reflections, shiny surfaces): relit as \
                     matte, highlights stay",
                    w.layer,
                    w.view_dependent * 100.0
                ))
                .small()
                .color(ui.visuals().warn_fg_color),
            )
            .on_hover_text(
                "Select these splats with Select by Attributes → Shiny to look at them, or \
                 turn Relit off for the layer in the Layers panel.",
            );
        }
    });
}

/// The Lighting panel. `environment` is the loaded map, if any.
pub fn lighting_ui(
    ui: &mut egui::Ui,
    settings: &mut LightingSettings,
    environment: Option<&Arc<HdrImage>>,
    capture: CaptureState,
    relight_warnings: &[RelightWarning],
) -> LightingActions {
    let mut actions = LightingActions::default();
    ui.label(
        egui::RichText::new(
            "Lights meshes. Splats keep the light they were captured in unless relit \
             (below); contact shadows darken them either way.",
        )
        .small()
        .weak(),
    );
    ui.separator();
    ui.label(egui::RichText::new("Environment").strong());
    ui.horizontal_wrapped(|ui| {
        if ui
            .button("Load HDRI…")
            .on_hover_text("An equirectangular .hdr or .exr panorama (also .png/.jpg)")
            .clicked()
        {
            actions.load_environment = true;
        }
        if ui
            .add_enabled(environment.is_some(), egui::Button::new("Default sky"))
            .clicked()
        {
            actions.default_environment = true;
        }
    });
    match capture {
        CaptureState::Running(progress) => {
            ui.add(egui::ProgressBar::new(progress).text("Capturing from the splats…"));
        }
        state => {
            if ui
                .add_enabled(
                    matches!(state, CaptureState::Ready),
                    egui::Button::new("Capture from splats"),
                )
                .on_hover_text(
                    "Light the meshes with the captured scene itself, as seen from the middle \
                     of the meshes (or the view's target without any). The HDRI or default sky \
                     loaded before shows where there are no splats, usually the sky. Splat \
                     layers that aren't part of the capture (Layers panel) are left out.",
                )
                .on_disabled_hover_text("Needs splats.")
                .clicked()
            {
                actions.capture_environment = true;
            }
        }
    }
    let name = environment.map_or("Default sky", |e| e.name.as_str());
    ui.label(egui::RichText::new(name).weak());
    egui::Grid::new("environment")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Intensity");
            ui.add(egui::Slider::new(
                &mut settings.environment_intensity,
                0.0..=4.0,
            ));
            ui.end_row();
            ui.label("Rotation");
            ui.add(
                egui::Slider::new(&mut settings.environment_rotation, -180.0..=180.0).suffix("°"),
            );
            ui.end_row();
        });
    ui.checkbox(&mut settings.show_environment, "Show as background");
    ui.add_enabled(
        settings.show_environment,
        egui::Slider::new(&mut settings.background_blur, 0.0..=1.0).text("Blur"),
    );

    ui.separator();
    ui.horizontal(|ui| {
        ui.checkbox(&mut settings.sun, egui::RichText::new("Sun").strong());
        if let Some(env) = environment
            && ui
                .small_button("Match environment")
                .on_hover_text("Point the sun at the brightest spot of the environment map")
                .clicked()
        {
            settings.match_sun_to(env);
        }
    });
    ui.add_enabled_ui(settings.sun, |ui| {
        egui::Grid::new("sun").num_columns(2).show(ui, |ui| {
            ui.label("Azimuth");
            ui.add(egui::Slider::new(&mut settings.sun_azimuth, -180.0..=180.0).suffix("°"));
            ui.end_row();
            ui.label("Elevation");
            ui.add(egui::Slider::new(&mut settings.sun_elevation, -90.0..=90.0).suffix("°"));
            ui.end_row();
            ui.label("Intensity");
            ui.add(egui::Slider::new(&mut settings.sun_intensity, 0.0..=20.0).logarithmic(true));
            ui.end_row();
            ui.label("Color");
            ui.color_edit_button_rgb(&mut settings.sun_color);
            ui.end_row();
        });
        ui.checkbox(&mut settings.shadows, "Hard shadows")
            .on_hover_text(
                "Meshes cast shadows in the sunlight. With relit splats, splats and meshes \
                 shade each other.",
            );
    });

    ui.separator();
    relight_ui(ui, settings, relight_warnings);

    ui.separator();
    ui.checkbox(
        &mut settings.contact_shadows,
        egui::RichText::new("Contact shadows").strong(),
    )
    .on_hover_text(
        "Soft shadows from the sky between meshes and splats, so meshes sit in a \
         captured scene: meshes darken the splats under and around them, and \
         splats and meshes darken meshes. Splats don't darken each other: the \
         capture already has that. Best with splats captured under an overcast sky.",
    );
    ui.add_enabled_ui(settings.contact_shadows, |ui| {
        egui::Grid::new("contact shadows")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Strength");
                ui.add(egui::Slider::new(&mut settings.contact_strength, 0.0..=1.0));
                ui.end_row();
                ui.label("Reach")
                    .on_hover_text("How far away things still block the sky, in mesh sizes");
                ui.add(egui::Slider::new(&mut settings.contact_reach, 0.5..=20.0).suffix("×"));
                ui.end_row();
            });
    });

    ui.separator();
    ui.label(egui::RichText::new("Output").strong());
    egui::Grid::new("output").num_columns(2).show(ui, |ui| {
        ui.label("Exposure");
        ui.add(egui::Slider::new(&mut settings.exposure, -6.0..=6.0).suffix(" EV"));
        ui.end_row();
        ui.label("Tone mapping");
        let current = ToneMapping::ALL
            .get(settings.tone_mapping)
            .copied()
            .unwrap_or_default();
        egui::ComboBox::from_id_salt("tone mapping")
            .selected_text(current.label())
            .show_ui(ui, |ui| {
                for (i, t) in ToneMapping::ALL.iter().enumerate() {
                    ui.selectable_value(&mut settings.tone_mapping, i, t.label());
                }
            })
            .response
            .on_hover_text(
                "For meshes and relit splats; other splats keep the look they were captured \
                 with. PBR Neutral leaves all but the brightest colors nearly unchanged, so \
                 meshes match unrelit splats best.",
            );
    });
    ui.checkbox(
        &mut settings.exposure_splats,
        "Exposure applies to splats too",
    )
    .on_hover_text(
        "Brighten or darken the splats with the meshes, so they keep matching. Splats have \
             nothing above white, so brightening them clips their highlights.",
    );
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_follows_up_axis_and_environment() {
        let mut settings = LightingSettings {
            sun: true,
            sun_elevation: 90.0,
            ..Default::default()
        };
        // Straight up in the scene, whichever axis that is.
        for up in UpAxis::ALL {
            let sun = settings.to_render(up).sun.unwrap();
            let scene_up = up.to_y_up().inverse() * Vec3::Y;
            assert!(sun.direction.abs_diff_eq(scene_up, 1e-5), "{up:?}");
        }
        // The brightest spot of a map becomes the sun's direction.
        let mut pixels = vec![[0.1; 3]; 64 * 32];
        // Row 8 of 32 is 45° up; column 48 of 64 is 90° to the right.
        pixels[8 * 64 + 48] = [100.0; 3];
        settings.match_sun_to(&HdrImage::new("sun", 64, 32, pixels));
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
