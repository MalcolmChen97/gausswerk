//! The Scene's lighting sections: environment map, sun, relighting, contact
//! shadows and exposure ([`LightingSettings`], which the app renders with).
//! They light meshes; splats keep the light they were captured in unless
//! relit, though contact shadows darken them either way.

pub mod capture;
pub mod relight;
mod sun;

use std::sync::Arc;

use gw_core::environment::{HdrImage, ToneMapping};
use gw_core::{Document, Edit};
use gw_plugin_api::glam::Mat3;
use gw_plugin_api::{
    Answer, AppliesTo, BakeLightRequest, EditorContext, JobOutcome, JobOutput, LightingSettings,
    OpenMode, Panel, PanelAbout, PanelKind, Request, RequestId, Section, SectionGroup, SectionRow,
    ViewOutput, ViewRequest, egui, gw_core, icons,
};
use gw_plugin_kit::widgets::{PanelJob, checkbox_line, icon_toggle_default, value_line};
use gw_plugin_kit::{PerEdit, Slot};

/// The Lighting plugin.
pub struct LightingPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    LightingPlugin
}

impl gw_plugin_api::Plugin for LightingPlugin {
    fn id(&self) -> &str {
        "gausswerk.lighting"
    }

    fn name(&self) -> &str {
        "Lighting"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(EnvironmentSection::default());
        registry.register_panel(SunSection::default());
        registry.register_panel(RelightSection::default());
        registry.register_panel(ContactShadowsSection::default());
        registry.register_panel(ExposureSection::default());
    }
}

/// Size of each cube face of an environment capture, in pixels.
const FACE_SIZE: u32 = 256;
/// Width of a captured environment.
const IMAGE_WIDTH: u32 = 1024;
/// A captured environment's name.
const CAPTURED: &str = "Captured from the splats";

/// Where the Scene's lighting sections go: among its Appearance sections,
/// numbered in the order the light reaches the picture.
fn scene_section() -> Section {
    Section {
        applies_to: AppliesTo::SCENE,
        ..Section::new(SectionGroup::Appearance)
    }
}

/// A section's change to the lighting, which its widgets make on a copy:
/// previewed while one is dragged or typed into, then one undo step.
#[derive(Default)]
struct LightingEdit {
    /// The settings shown while a widget is held, not yet in the document.
    held: Option<LightingSettings>,
}

impl LightingEdit {
    /// Runs `widgets` on the lighting, and edits the document with what
    /// they changed, as `name`.
    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        name: &str,
        widgets: impl FnOnce(&mut egui::Ui, &mut LightingSettings),
    ) {
        let mut settings = self
            .held
            .take()
            .unwrap_or_else(|| ctx.document().lighting().clone());
        widgets(ui, &mut settings);
        if settings == *ctx.document().lighting() {
            return;
        }
        // A slider dragged or a number typed: each frame's value is shown,
        // and the last one becomes the edit. Edits held back (a selection
        // being worked out) wait the same way.
        let held = ui.ctx().dragged_id().is_some() || ui.ctx().text_edit_focused();
        if held || !ctx.can_edit() {
            ctx.preview_lighting(settings.clone());
            self.held = Some(settings);
            // Released, nothing else may draw a frame: the edit is made in
            // the next one.
            ui.ctx().request_repaint();
        } else {
            set_lighting(ctx, name, settings);
        }
    }
}

/// Edits the document's lighting to `lighting`, one undo step.
fn set_lighting(ctx: &mut EditorContext<'_>, name: &str, lighting: LightingSettings) {
    ctx.edit(name, Edit::SetLighting { lighting });
}

/// Whether `s` differs from what `to_defaults` (a section's) makes of it:
/// whether that section isn't at its defaults.
fn differs(s: &LightingSettings, to_defaults: fn(&mut LightingSettings)) -> bool {
    let mut defaults = s.clone();
    to_defaults(&mut defaults);
    defaults != *s
}

/// Puts a section's settings back at their defaults (`to_defaults`), one
/// undo step named `name`.
fn reset_lighting(ctx: &mut EditorContext<'_>, name: &str, to_defaults: fn(&mut LightingSettings)) {
    let mut settings = ctx.lighting().clone();
    to_defaults(&mut settings);
    set_lighting(ctx, name, settings);
}

/// An angle as a value line's reset button says it.
fn degrees(v: f32) -> String {
    format!("{v}°")
}

/// The Environment section's settings at their defaults.
fn environment_defaults(s: &mut LightingSettings) {
    let d = LightingSettings::default();
    s.environment_intensity = d.environment_intensity;
    s.environment_rotation = d.environment_rotation;
    s.show_environment = d.show_environment;
    s.background_blur = d.background_blur;
}

/// The Sun section's settings at their defaults, the sun off.
fn sun_defaults(s: &mut LightingSettings) {
    let d = LightingSettings::default();
    s.sun = d.sun;
    s.sun_azimuth = d.sun_azimuth;
    s.sun_elevation = d.sun_elevation;
    s.sun_intensity = d.sun_intensity;
    s.sun_color = d.sun_color;
    s.shadows = d.shadows;
}

/// The Relight section's settings at their defaults, relighting off.
fn relight_defaults(s: &mut LightingSettings) {
    let d = LightingSettings::default();
    s.relight = d.relight;
    s.captured_light = d.captured_light;
    s.sky_occlusion = d.sky_occlusion;
}

/// The Contact Shadows section's settings at their defaults, off.
fn contact_defaults(s: &mut LightingSettings) {
    let d = LightingSettings::default();
    s.contact_shadows = d.contact_shadows;
    s.contact_strength = d.contact_strength;
    s.contact_reach = d.contact_reach;
}

/// The Exposure section's settings at their defaults.
fn exposure_defaults(s: &mut LightingSettings) {
    let d = LightingSettings::default();
    s.exposure = d.exposure;
    s.tone_mapping = d.tone_mapping;
    s.exposure_splats = d.exposure_splats;
}

/// A row's toggle of one of the lighting's switches: `on` picks it from
/// the settings; a click flips it, one undo step named for `what`. Marked
/// while it isn't at its default.
fn toggle(
    ui: &mut egui::Ui,
    ctx: &mut EditorContext<'_>,
    (icon, label, hint): (&str, &str, &str),
    what: &str,
    on: fn(&mut LightingSettings) -> &mut bool,
) {
    let mut settings = ctx.lighting().clone();
    let was = *on(&mut settings);
    let default = *on(&mut LightingSettings::default());
    if icon_toggle_default(ui, (was, default), icon, label, hint).clicked() {
        *on(&mut settings) = !was;
        let verb = if was { "Off" } else { "On" };
        set_lighting(ctx, &format!("Turn {what} {verb}"), settings);
    }
}

/// The environment map: loaded, captured from the splats or the default
/// sky, and how it lights and shows.
#[derive(Default)]
pub struct EnvironmentSection {
    /// Capturing an environment from the splats.
    capture: PanelJob,
    /// The last environment captured and the one it was captured over
    /// (`None`: the default sky). Set from the UI thread only (a job's
    /// `hand_back`), which reads it too, so the lock is never contended.
    captured: Slot<Captured>,
    /// The capture whose end is waited for, to light the scene with it.
    capturing: Option<RequestId>,
    edit: LightingEdit,
}

/// An environment captured from the splats, and the one under it.
struct Captured {
    image: Arc<HdrImage>,
    base: Option<Arc<HdrImage>>,
}

impl Panel for EnvironmentSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(scene_section()),
            icon: icons::GLOBE_HEMISPHERE_WEST,
            description: "The sky and surroundings that light the meshes: an HDRI, the splats or \
                          the default sky.",
            keywords: &["sky", "hdri", "background", "lighting", "capture"],
            order: 0,
            ..PanelAbout::new("environment", "Environment")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            // The environment's name.
            summary: Some(
                ctx.environment()
                    .map_or("Default sky", |e| e.name.as_str())
                    .to_owned(),
            ),
            edited: ctx.environment().is_some() || differs(ctx.lighting(), environment_defaults),
            resettable: true,
        }
    }

    /// The default sky, and its settings at their defaults.
    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        let mut lighting = ctx.lighting().clone();
        environment_defaults(&mut lighting);
        let mut edits = vec![Edit::SetLighting { lighting }];
        if ctx.environment().is_some() {
            edits.push(Edit::SetEnvironment { environment: None });
        }
        ctx.edit("Reset Environment", Edit::Batch(edits));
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
            // The capture is stored the scene's way round.
            let lighting = LightingSettings {
                environment_rotation: 0.0,
                ..ctx.document().lighting().clone()
            };
            let edits = vec![
                Edit::SetEnvironment {
                    environment: Some(image),
                },
                Edit::SetLighting { lighting },
            ];
            ctx.edit("Light with Captured Environment", Edit::Batch(edits));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.environment_ui(ui, ctx);
    }
}

/// The sun: its direction, strength and color, and its hard shadows. Its
/// handle in the viewport is the sun on a dome around the orbit point.
#[derive(Default)]
pub struct SunSection {
    handle: sun::SunHandle,
    edit: LightingEdit,
}

impl Panel for SunSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(scene_section()),
            icon: icons::SUN,
            description: "The sun's direction, strength and color, and its shadows.",
            keywords: &["light", "shadows", "azimuth", "elevation", "lighting"],
            order: 10,
            ..PanelAbout::new("sun", "Sun")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let s = ctx.lighting();
        SectionRow {
            // How high it stands, while it shines. Adding 0 turns a -0 (from
            // rounding a little under the horizon) into 0.
            summary: s
                .sun
                .then(|| format!("{:.0}° up", s.sun_elevation.round() + 0.0)),
            edited: differs(s, sun_defaults),
            resettable: true,
        }
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        reset_lighting(ctx, "Reset Sun", sun_defaults);
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let hint = "The sun lights the meshes, and relit splats";
        toggle(ui, ctx, (icons::SUN, "Sun", hint), "Sun", |s| &mut s.sun);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let environment = ctx.environment();
        self.edit.ui(ui, ctx, "Change Sun", |ui, settings| {
            sun_ui(ui, environment, settings);
        });
    }

    fn handles(&mut self, ctx: &mut gw_plugin_api::ToolContext<'_>) -> bool {
        self.handle.update(ctx)
    }
}

/// Relighting the splats, and baking the relit look into them.
#[derive(Default)]
pub struct RelightSection {
    warnings: RelightWarnings,
    /// Baking the relit look into the splats.
    bake: PanelJob,
    edit: LightingEdit,
}

impl Panel for RelightSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(scene_section()),
            icon: icons::SPARKLE,
            description: "Splats follow the environment and the sun, like the meshes; bake the \
                          result into them.",
            help: "Lights splats by the environment and the sun, as the meshes are, instead \
                  of keeping the light they were captured in. The result can be baked into \
                  them.",
            keywords: &["relight", "splats", "bake", "sky occlusion", "lighting"],
            order: 20,
            ..PanelAbout::new("relight", "Relight")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            edited: differs(ctx.lighting(), relight_defaults),
            resettable: true,
            ..SectionRow::default()
        }
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        reset_lighting(ctx, "Reset Relight", relight_defaults);
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let toggled = (icons::SPARKLE, "Relight splats", RELIGHT);
        toggle(ui, ctx, toggled, "Relighting", |s| &mut s.relight);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let warnings = if ctx.lighting().relight {
            self.warnings.get(ctx.document())
        } else {
            &[]
        };
        self.edit.ui(ui, ctx, "Change Relighting", |ui, settings| {
            relight_ui(ui, settings, warnings);
        });
        if ctx.lighting().relight {
            self.bake_ui(ui, ctx);
        }
    }
}

/// What relighting does, for its toggle and its section.
const RELIGHT: &str = "Splats follow the environment and the sun, like the meshes: each \
                       splat's color is scaled by the light a surface facing its flat side gets \
                       now, over the light it got from an overcast sky when captured. Layers \
                       can opt out (their Light section: Relit).";

/// Contact shadows between meshes and splats.
#[derive(Default)]
pub struct ContactShadowsSection {
    edit: LightingEdit,
}

/// What contact shadows are, for their toggle and their section.
const CONTACT: &str = "Soft shadows from the sky between meshes and splats, so meshes sit in a \
                       captured scene: meshes darken the splats under and around them, and \
                       splats and meshes darken meshes. Splats don't darken each other: the \
                       capture already has that. Best with splats captured under an overcast \
                       sky.";

impl Panel for ContactShadowsSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(scene_section()),
            icon: icons::CIRCLE_HALF,
            description: "Soft shadows from the sky between meshes and splats.",
            keywords: &["ambient occlusion", "ao", "shadows", "lighting"],
            order: 30,
            ..PanelAbout::new("contact-shadows", "Contact Shadows")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            edited: differs(ctx.lighting(), contact_defaults),
            resettable: true,
            ..SectionRow::default()
        }
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        reset_lighting(ctx, "Reset Contact Shadows", contact_defaults);
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let toggled = (icons::CIRCLE_HALF, "Contact shadows", CONTACT);
        toggle(ui, ctx, toggled, "Contact Shadows", |s| {
            &mut s.contact_shadows
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.edit
            .ui(ui, ctx, "Change Contact Shadows", contact_shadows_ui);
    }
}

/// Exposure and tone mapping.
#[derive(Default)]
pub struct ExposureSection {
    edit: LightingEdit,
}

impl Panel for ExposureSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(scene_section()),
            icon: icons::APERTURE,
            description: "How bright the lit picture is, and its tone mapping.",
            keywords: &["brightness", "ev", "tone mapping", "output", "lighting"],
            order: 40,
            ..PanelAbout::new("exposure", "Exposure")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            summary: Some(format!("{:+.1} EV", ctx.lighting().exposure)),
            edited: differs(ctx.lighting(), exposure_defaults),
            resettable: true,
        }
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        reset_lighting(ctx, "Reset Exposure", exposure_defaults);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.edit.ui(ui, ctx, "Change Exposure", output_ui);
    }
}

impl EnvironmentSection {
    fn environment_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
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
                .on_hover_text("Go back to the built-in sky.")
                .on_disabled_hover_text("The default sky is in use.")
                .clicked()
            {
                ctx.edit(
                    "Use Default Sky",
                    Edit::SetEnvironment { environment: None },
                );
            }
        });
        // A job's progress is the top bar's.
        if !self.capture.poll() {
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
        self.edit
            .ui(ui, ctx, "Change Environment", environment_settings_ui);
    }
}

impl RelightSection {
    /// Baking the relit look into the relit layers' splats, saying first
    /// what else that changes.
    fn bake_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Bake into the splats").strong());
        // Its progress is the top bar's.
        if self.bake.poll() {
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
}

impl EnvironmentSection {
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

/// How the environment lights and shows.
fn environment_settings_ui(ui: &mut egui::Ui, settings: &mut LightingSettings) {
    let d = LightingSettings::default();
    value_line(
        ui,
        "Intensity",
        (
            &mut settings.environment_intensity,
            &d.environment_intensity,
        ),
        &d.environment_intensity.to_string(),
        |ui, v| ui.add(egui::Slider::new(v, 0.0..=4.0)),
    );
    value_line(
        ui,
        "Rotation",
        (&mut settings.environment_rotation, &d.environment_rotation),
        &degrees(d.environment_rotation),
        |ui, v| ui.add(egui::Slider::new(v, -180.0..=180.0).suffix("°")),
    );
    checkbox_line(
        ui,
        "Show as background",
        (&mut settings.show_environment, d.show_environment),
    );
    let shown = settings.show_environment;
    value_line(
        ui,
        "Blur",
        (&mut settings.background_blur, &d.background_blur),
        &d.background_blur.to_string(),
        |ui, v| {
            ui.add_enabled(shown, egui::Slider::new(v, 0.0..=1.0))
                .on_disabled_hover_text("Only when shown as background.")
        },
    );
}

fn sun_ui(ui: &mut egui::Ui, environment: Option<&Arc<HdrImage>>, settings: &mut LightingSettings) {
    let d = LightingSettings::default();
    ui.add_enabled_ui(settings.sun, |ui| {
        if let Some(env) = environment
            && ui
                .button("Match environment")
                .on_hover_text("Point the sun at the brightest spot of the environment map.")
                .clicked()
        {
            settings.match_sun_to(env);
        }
        value_line(
            ui,
            "Azimuth",
            (&mut settings.sun_azimuth, &d.sun_azimuth),
            &degrees(d.sun_azimuth),
            |ui, v| ui.add(egui::Slider::new(v, -180.0..=180.0).suffix("°")),
        );
        value_line(
            ui,
            "Elevation",
            (&mut settings.sun_elevation, &d.sun_elevation),
            &degrees(d.sun_elevation),
            |ui, v| ui.add(egui::Slider::new(v, -90.0..=90.0).suffix("°")),
        );
        value_line(
            ui,
            "Intensity",
            (&mut settings.sun_intensity, &d.sun_intensity),
            &d.sun_intensity.to_string(),
            |ui, v| ui.add(egui::Slider::new(v, 0.0..=20.0).logarithmic(true)),
        );
        value_line(
            ui,
            "Color",
            (&mut settings.sun_color, &d.sun_color),
            "warm white",
            |ui, v| ui.color_edit_button_rgb(v),
        );
        checkbox_line(ui, "Hard shadows", (&mut settings.shadows, d.shadows)).on_hover_text(
            "Meshes cast shadows in the sunlight, and so do splat layers that cast \
             contact shadows (their Light section: Casts). With relit splats, splats and \
             meshes shade each other.",
        );
    });
}

/// The Relight section's settings, off while relighting is.
fn relight_ui(ui: &mut egui::Ui, settings: &mut LightingSettings, warnings: &[RelightWarning]) {
    if !settings.relight {
        ui.label(egui::RichText::new(RELIGHT).small().weak());
    }
    let d = LightingSettings::default();
    ui.add_enabled_ui(settings.relight, |ui| {
        value_line(
            ui,
            "Captured light",
            (&mut settings.captured_light, &d.captured_light),
            &format!("{}×", d.captured_light),
            |ui, v| {
                ui.add(
                    egui::Slider::new(v, 0.25..=4.0)
                        .logarithmic(true)
                        .suffix("×"),
                )
                .on_hover_text(
                    "How bright the sky was when the splats were captured, relative to \
                         the environment map. Raise it if relit splats look too bright, lower \
                         it if they look too dark.",
                )
            },
        );
        checkbox_line(
            ui,
            "Sky occlusion",
            (&mut settings.sky_occlusion, d.sky_occlusion),
        )
        .on_hover_text(
            "Work out how much of the sky each splat sees (worked out over a few \
             frames after changes), so places that saw little of the captured sky, \
             like under eaves and trees, still get the sun's full light.",
        );
        ui.label(
            egui::RichText::new(
                "Works best on matte surfaces captured under an overcast sky. Reflections \
                 and highlights stay where they were captured, and shadows of a sunny \
                 capture stay in. Layers block the sun if they cast contact shadows \
                 (their Light section: Casts).",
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
                 turn Relit off in the layer's Light section.",
            );
        }
    });
}

fn contact_shadows_ui(ui: &mut egui::Ui, settings: &mut LightingSettings) {
    if !settings.contact_shadows {
        ui.label(egui::RichText::new(CONTACT).small().weak());
    }
    let d = LightingSettings::default();
    ui.add_enabled_ui(settings.contact_shadows, |ui| {
        value_line(
            ui,
            "Strength",
            (&mut settings.contact_strength, &d.contact_strength),
            &d.contact_strength.to_string(),
            |ui, v| ui.add(egui::Slider::new(v, 0.0..=1.0)),
        );
        value_line(
            ui,
            "Reach",
            (&mut settings.contact_reach, &d.contact_reach),
            &format!("{}×", d.contact_reach),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.5..=20.0).suffix("×"))
                    .on_hover_text("How far away things still block the sky, in mesh sizes.")
            },
        );
    });
}

fn output_ui(ui: &mut egui::Ui, settings: &mut LightingSettings) {
    let d = LightingSettings::default();
    value_line(
        ui,
        "Exposure",
        (&mut settings.exposure, &d.exposure),
        &format!("{} EV", d.exposure),
        |ui, v| ui.add(egui::Slider::new(v, -6.0..=6.0).suffix(" EV")),
    );
    value_line(
        ui,
        "Tone mapping",
        (&mut settings.tone_mapping, &d.tone_mapping),
        d.tone_mapping().label(),
        |ui, v| {
            let selected = ToneMapping::ALL.get(*v).copied().unwrap_or_default();
            egui::ComboBox::from_id_salt("tone mapping")
                .selected_text(selected.label())
                .show_ui(ui, |ui| {
                    for (i, t) in ToneMapping::ALL.iter().enumerate() {
                        ui.selectable_value(v, i, t.label());
                    }
                })
                .response
                .on_hover_text(
                    "For meshes and relit splats; other splats keep the look they were captured \
                 with. PBR Neutral leaves all but the brightest colors nearly unchanged, so \
                 meshes match unrelit splats best.",
                )
        },
    );
    checkbox_line(
        ui,
        "Exposure applies to splats too",
        (&mut settings.exposure_splats, d.exposure_splats),
    )
    .on_hover_text(
        "Brighten or darken the splats with the meshes, so they keep matching. Splats \
         have nothing above white, so brightening them clips their highlights.",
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
