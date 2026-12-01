//! The Lighting panel: environment map, sun, relighting, contact shadows and
//! exposure ([`LightingSettings`], which the app renders with). They light
//! meshes; splats keep the light they were captured in unless relit, though
//! contact shadows darken them either way.

pub mod capture;
pub mod relight;

use std::sync::Arc;

use gw_core::Document;
use gw_core::environment::HdrImage;
use gw_core::environment::ToneMapping;
use gw_plugin_api::egui;
use gw_plugin_api::glam::Mat3;
use gw_plugin_api::{
    Answer, BakeLightRequest, EditorContext, JobOutcome, JobOutput, LightingSettings, OpenMode,
    Panel, PanelCategory, Request, RequestId, ViewOutput, ViewRequest, gw_core,
};
use gw_plugin_kit::PerEdit;
use gw_plugin_kit::Slot;
use gw_plugin_kit::widgets::PanelJob;

/// The Lighting plugin.
pub struct LightingPlugin;

impl gw_plugin_api::Plugin for LightingPlugin {
    fn name(&self) -> &str {
        "Lighting"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(LightingPanel::default());
    }
}

/// Size of each cube face of an environment capture, in pixels.
const FACE_SIZE: u32 = 256;
/// Width of a captured environment.
const IMAGE_WIDTH: u32 = 1024;
/// A captured environment's name.
const CAPTURED: &str = "Captured from the splats";

#[derive(Default)]
pub struct LightingPanel {
    /// Capturing an environment from the splats.
    capture: PanelJob,
    /// The last environment captured and the one it was captured over
    /// (`None`: the default sky). Set from the UI thread only (a job's
    /// `hand_back`), which reads it too, so the lock is never contended.
    captured: Slot<Captured>,
    /// The capture whose end is waited for, to light the scene with it.
    capturing: Option<RequestId>,
    warnings: RelightWarnings,
    /// Baking the relit look into the splats.
    bake: PanelJob,
}

/// An environment captured from the splats, and the one under it.
struct Captured {
    image: Arc<HdrImage>,
    base: Option<Arc<HdrImage>>,
}

impl Panel for LightingPanel {
    fn title(&self) -> &str {
        "Lighting"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::SUN
    }

    fn hint(&self) -> Option<&str> {
        Some("Sun, sky and environment lighting, shadows and relighting")
    }

    fn keywords(&self) -> &[&str] {
        &["sun", "sky", "environment", "hdri", "shadows", "relight"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Setup
    }

    fn answered(&mut self, id: RequestId, answer: Answer, ctx: &mut EditorContext<'_>) {
        if self.capturing != Some(id) {
            return;
        }
        self.capturing = None;
        if !matches!(answer.job(), Some(JobOutcome::Done(_))) {
            return;
        }
        if let Some(image) = self.captured.with(|c| c.map(|c| Arc::clone(&c.image))) {
            ctx.lighting_mut().environment_rotation = 0.0;
            ctx.set_environment(Some(image));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        ui.label(
            egui::RichText::new(
                "Lights meshes. Splats keep the light they were captured in unless relit \
                 (below); contact shadows darken them either way.",
            )
            .small()
            .weak(),
        );
        ui.separator();
        self.environment_ui(ui, ctx);
        ui.separator();
        sun_ui(ui, ctx);
        ui.separator();
        let warnings = if ctx.lighting().relight {
            self.warnings.get(ctx.document())
        } else {
            &[]
        };
        relight_ui(ui, ctx.lighting_mut(), warnings);
        if ctx.lighting().relight {
            self.bake_ui(ui, ctx);
        }
        ui.separator();
        contact_shadows_ui(ui, ctx.lighting_mut());
        ui.separator();
        output_ui(ui, ctx.lighting_mut());
    }
}

impl LightingPanel {
    fn environment_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        ui.label(egui::RichText::new("Environment").strong());
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Load HDRI…")
                .on_hover_text("An equirectangular .hdr or .exr panorama (also .png/.jpg)")
                .clicked()
            {
                ctx.open_dialog(OpenMode::Environment);
            }
            if ui
                .add_enabled(
                    ctx.environment().is_some(),
                    egui::Button::new("Default sky"),
                )
                .on_hover_text("Go back to the built-in sky")
                .on_disabled_hover_text("The default sky is in use.")
                .clicked()
            {
                ctx.set_environment(None);
            }
        });
        if !self.capture.ui(ui) {
            let has_splats = !ctx.document().splats().is_empty();
            if ui
                .add_enabled(has_splats, egui::Button::new("Capture from splats"))
                .on_hover_text(
                    "Light the meshes with the captured scene itself, as seen from the middle \
                     of the meshes (or the view's target without any). The HDRI or default sky \
                     loaded before shows where there are no splats, usually the sky. Splat \
                     layers that aren't part of the capture (Layers panel) are left out.",
                )
                .on_disabled_hover_text("There are no splats to capture.")
                .clicked()
            {
                self.capture_environment(ctx);
            }
            if !self.capture.status.is_empty() {
                ui.label(egui::RichText::new(&self.capture.status).small().weak());
            }
        }
        let name = ctx.environment().map_or("Default sky", |e| e.name.as_str());
        ui.label(egui::RichText::new(name).weak());
        let settings = ctx.lighting_mut();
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
                    egui::Slider::new(&mut settings.environment_rotation, -180.0..=180.0)
                        .suffix("°"),
                );
                ui.end_row();
            });
        ui.checkbox(&mut settings.show_environment, "Show as background");
        ui.add_enabled(
            settings.show_environment,
            egui::Slider::new(&mut settings.background_blur, 0.0..=1.0).text("Blur"),
        )
        .on_disabled_hover_text("Only when shown as background.");
    }
}

impl LightingPanel {
    /// Baking the relit look into the relit layers' splats, saying first
    /// what else that changes.
    fn bake_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Bake into the splats").strong());
        if self.bake.ui(ui) {
            return;
        }
        let doc = ctx.document();
        let layers: Vec<usize> = (0..doc.layers().len())
            .filter(|&i| {
                let layer = &doc.layers()[i];
                !layer.is_mesh() && layer.relit && layer.is_shown()
            })
            .collect();
        let names: Vec<String> = layers
            .iter()
            .map(|&i| format!("“{}”", doc.layers()[i].name))
            .collect();
        let hidden = doc
            .layers()
            .iter()
            .any(|l| !l.removed && !l.is_mesh() && l.relit && !l.is_shown());
        let small = |text: String| egui::RichText::new(text).small().weak();
        if layers.is_empty() {
            ui.label(small("No shown splat layer is relit.".into()));
        } else {
            ui.label(small(format!(
                "Bakes the relit look of {} into the splats' colors, so they look the \
                 same in other splat viewers and in what you export. Each layer then has \
                 Relit off and Light baked in on (exposure and contact shadows don't \
                 light it again), and its color adjustment reset, as that's baked in too \
                 (opacity stays). One undo step.",
                names.join(", ")
            )));
            if hidden {
                ui.label(small("Hidden layers aren't baked.".into()));
            }
            if !ctx.lighting().sky_occlusion {
                ui.label(
                    egui::RichText::new(
                        "⚠ Turn on Sky occlusion first for a closer bake: it tells which \
                         side of each splat faces out.",
                    )
                    .small()
                    .color(ui.visuals().warn_fg_color),
                );
            }
        }
        let why_not = ctx.why_no_job().or_else(|| ctx.why_no_edit()).or_else(|| {
            layers
                .is_empty()
                .then(|| "No shown splat layer is relit.".into())
        });
        let button = egui::Button::new("Bake Lighting");
        if gw_plugin_kit::widgets::add_unless(ui, why_not.as_deref(), button)
            .on_hover_text(
                "Waits for sky occlusion to be worked out, then shades every splat of those \
                 layers from all around and fits its colors.",
            )
            .clicked()
        {
            let handle = ctx.bake_light(BakeLightRequest::new(layers));
            self.bake.start(handle);
        }
        if !self.bake.status.is_empty() {
            ui.label(small(self.bake.status.clone()));
        }
    }

    /// Captures an environment from the splats, seen from the middle of the
    /// meshes (or the camera's target without any), and lights with it.
    fn capture_environment(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let center = doc
            .mesh_bounds(None)
            .map_or(ctx.camera().target, |(lo, hi)| (lo + hi) * 0.5);
        // What shows where the splats don't: the environment the last
        // capture was made over if it's still in use, else the one in use.
        let base = {
            self.captured
                .with(|captured| match (ctx.environment(), captured) {
                    (Some(env), Some(last)) if Arc::ptr_eq(env, &last.image) => last.base.clone(),
                    (env, _) => env.cloned(),
                })
        };
        let to_y_up = Mat3::from_quat(ctx.camera().up_frame.inverse());
        let base_rotation =
            Mat3::from_rotation_y(-ctx.lighting().environment_rotation.to_radians()) * to_y_up;
        // Only the captured splat layers: not ones added to the scene.
        let layers = (0..doc.layers().len())
            .filter(|&i| {
                let layer = &doc.layers()[i];
                layer.is_shown() && !layer.is_mesh() && layer.contact_shadows.captured
            })
            .collect();
        let request = ViewRequest {
            layers: Some(layers),
            mip_filter: ctx.view_settings().mip_filter,
            max_sh_degree: ctx.view_settings().max_sh_degree,
            progress_share: 0.8,
            ..ViewRequest::new(capture::face_cameras(center, FACE_SIZE), ViewOutput::Color)
        };
        let slot = self.captured.clone();
        let handle = ctx.run_view_job(
            "Capture Environment",
            request,
            |_, view| view.into_color().expect("views drawn in color"),
            move |faces, progress| {
                progress.check()?;
                let sky = || Arc::new(gw_core::environment::default_sky());
                let under = base.clone().unwrap_or_else(sky);
                // Stored with the scene's up axis as +Y and no turn of its own.
                let image = Arc::new(capture::panorama(
                    &faces,
                    CAPTURED,
                    IMAGE_WIDTH,
                    to_y_up,
                    &under,
                    base_rotation,
                ));
                Ok(JobOutput {
                    message: "Captured the environment from the splats.".into(),
                    ..Default::default()
                }
                .hand_back(move || slot.put(Captured { image, base })))
            },
        );
        // Lit with once it has ended (`answered`).
        let id = RequestId::new();
        ctx.ask(id, Request::JobEnded(handle.clone()));
        self.capturing = Some(id);
        self.capture.start(handle);
    }
}

fn sun_ui(ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
    // Read before `lighting_mut` borrows the whole context.
    let environment = ctx.environment();
    let settings = ctx.lighting_mut();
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
                "Meshes cast shadows in the sunlight, and so do splat layers that cast \
                 contact shadows (Layers panel: Casts). With relit splats, splats and \
                 meshes shade each other.",
            );
    });
}

/// The relighting part of the panel.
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

fn contact_shadows_ui(ui: &mut egui::Ui, settings: &mut LightingSettings) {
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
}

fn output_ui(ui: &mut egui::Ui, settings: &mut LightingSettings) {
    ui.label(egui::RichText::new("Output").strong());
    egui::Grid::new("output").num_columns(2).show(ui, |ui| {
        ui.label("Exposure");
        ui.add(egui::Slider::new(&mut settings.exposure, -6.0..=6.0).suffix(" EV"));
        ui.end_row();
        ui.label("Tone mapping");
        egui::ComboBox::from_id_salt("tone mapping")
            .selected_text(settings.tone_mapping().label())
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
}

/// A relit splat layer that relighting won't suit well.
struct RelightWarning {
    layer: String,
    /// Share of its opacity in view-dependent splats (0–1).
    view_dependent: f32,
}

/// Measures the relit layers ([`relight`]) again only when the
/// document changes, and only while asked (relighting is on).
#[derive(Default)]
struct RelightWarnings {
    warnings: PerEdit<Vec<RelightWarning>>,
}

impl RelightWarnings {
    fn get(&mut self, doc: &Document) -> &[RelightWarning] {
        self.warnings.get(doc, (), || {
            let reports = crate::relight::layer_reports(doc);
            doc.layers()
                .iter()
                .zip(reports)
                .filter(|(layer, _)| layer.relit)
                .filter_map(|(layer, report)| {
                    let share = report?.view_dependent;
                    (share > crate::relight::WARN_SHARE).then(|| RelightWarning {
                        layer: layer.name.clone(),
                        view_dependent: share,
                    })
                })
                .collect()
        })
    }
}
