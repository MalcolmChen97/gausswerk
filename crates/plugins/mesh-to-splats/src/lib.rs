//! The Mesh to Splats panel: bakes the active mesh layer, lit as the viewport
//! shows it, into a splat layer that standard splat viewers can show. The bake runs on the GPU, so the panel
//! asks the app for it with a [`BakeRequest`]. Merging the splats down runs
//! in its finish, and the app refines them against views of the mesh from
//! cameras the panel picks ([`views`]).

use gw_core::bake::{spacing_for_budget, surface_area};
use gw_core::mesh::MeshScene;
use gw_core::primitive::SplatStyle;
use gw_op_decimate::{Budget, DecimateSettings, decimate_cloud};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::{
    BakeFinish, BakeRequest, CommandAction, EditorContext, JobError, Panel, PanelKind, Progress,
    RefineRequest, Role,
};
use gw_plugin_api::{egui, gw_core};

use gw_plugin_kit::views::{self, Surface};
use gw_plugin_kit::widgets::{self, PanelJob, format_count, on_off, value_line};
use gw_plugin_kit::{PerEdit, active_mesh_layer};

/// The Mesh to Splats plugin.
pub struct MeshToSplatsPlugin;

impl gw_plugin_api::Plugin for MeshToSplatsPlugin {
    fn name(&self) -> &str {
        "Mesh to Splats"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(BakePanel::default());
    }
}

/// The most splats a bake makes before merging (the budget slider's end).
const MAX_SPLATS: usize = 20_000_000;
/// The most views a refine holds out of the training
/// (`RefineRequest::cameras`).
const HELD_OUT: usize = 32;

pub struct BakePanel {
    /// About this many splats.
    budget: usize,
    /// Bake this many times as many, then merge them down to the budget.
    oversample: usize,
    min_roughness: f32,
    sky_occlusion: bool,
    /// Degrees across.
    sun_size: f32,
    style: SplatStyle,
    /// Train the splats against views of the mesh after baking (and
    /// merging), for this many steps, a fresh view each ([`view_counts`]).
    refine: bool,
    steps: usize,
    /// The views' largest size in pixels: the far ones are made about two
    /// pixels a splat up to that (`refine_request`).
    view_size: u32,
    /// The active mesh layer's surface area, for the layer.
    area: PerEdit<f32, usize>,
    /// The active mesh layer's surface area as of the last frame drawn
    /// (`None` without one), for [`Panel::action`].
    area_shown: Option<f32>,
    /// What baking would make as of the last frame drawn, for
    /// [`Panel::action`]'s result line.
    outcome_shown: String,
    job: PanelJob,
}

impl Default for BakePanel {
    fn default() -> Self {
        Self {
            budget: 1_000_000,
            oversample: 4,
            // A splat's SH holds a sharp sun highlight poorly: below this
            // roughness, baked splats fall well short of the mesh render,
            // and by 0.8 they come close to a diffuse surface's match
            // (`scene::tests::baked_*` measure it).
            min_roughness: 0.5,
            sky_occlusion: true,
            sun_size: 0.53,
            style: SplatStyle {
                opacity: 0.99,
                ..SplatStyle::default()
            },
            refine: true,
            // Training still gains past this, but slowly for the time it
            // takes (`tests::refining_at_a_chosen_size` measures it).
            steps: 1000,
            // High, so that large budgets still get about two pixels a
            // splat: views are drawn as they're needed, so their size costs
            // time rather than memory, and splats smaller than a pixel train
            // poorly.
            view_size: 4096,
            area: PerEdit::default(),
            area_shown: None,
            outcome_shown: String::new(),
            job: PanelJob::default(),
        }
    }
}

impl Panel for BakePanel {
    fn title(&self) -> &str {
        "Mesh to Splats"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::DROP
    }

    fn hint(&self) -> Option<&str> {
        Some("Bake a lit mesh layer into a splat layer.")
    }

    fn keywords(&self) -> &[&str] {
        &["bake", "convert"]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Command(Role::Create)
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let why_not = ctx
            .why_no_job()
            .or(self
                .job
                .is_running()
                .then(|| "Baking. Wait for it to finish.".into()))
            .or(match self.area_shown {
                None => Some("Make a mesh layer active first.".into()),
                Some(area) if area <= 0.0 => Some("The mesh has no surface to bake.".into()),
                Some(_) => None,
            });
        Some(CommandAction {
            hint: "Bakes the layer's look under the current lighting (environment, sun, \
                   shadows, exposure, tone mapping) into a new splat layer and hides the \
                   mesh layer. Undo to change settings and bake again."
                .into(),
            why_not,
            outcome: self.outcome_shown.clone(),
            ..CommandAction::new("Convert to splats")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.bake(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        self.area_shown = None;
        self.outcome_shown.clear();
        let Some((index, layer, _)) = widgets::mesh_layer(
            ui,
            doc,
            active_mesh_layer(ctx),
            "Make a mesh layer active to bake it into splats, lit as it's shown.",
        ) else {
            return;
        };
        let Some(plan) = self.plan(doc, index) else {
            return;
        };
        self.area_shown = Some(plan.area);
        self.outcome_shown = match plan.merge_to {
            Some(n) => format!(
                "“{}”: {} splats {:.4} apart, merged to {}",
                layer.name,
                format_count(plan.baked),
                plan.spacing,
                format_count(n)
            ),
            None => format!("“{}”, splats {:.4} apart", layer.name, plan.spacing),
        };
        // What it would make is the result line (`CommandAction::outcome`),
        // what it made the panel's header; the app shows its progress.
        self.job.poll();

        let d = Self::default();
        value_line(
            ui,
            "Splats",
            (&mut self.budget, &d.budget),
            &format_count(d.budget),
            |ui, v| {
                ui.add(
                    egui::Slider::new(v, 10_000..=20_000_000)
                        .logarithmic(true)
                        .custom_formatter(|n, _| format_count(n as usize)),
                )
                .on_hover_text(
                    "About how many splats to make. Aim for splats about as big as \
                     the scene's around the object.",
                )
            },
        );
        value_line(
            ui,
            "Oversample",
            (&mut self.oversample, &d.oversample),
            &format!("{}×", d.oversample),
            |ui, v| {
                ui.add(egui::Slider::new(v, 1..=16).suffix("×"))
                    .on_hover_text(
                        "Bakes this many times as many splats, then merges neighbouring \
                         ones down to the count above, as Decimate does: flat, even areas \
                         end up with fewer, larger splats, and edges and texture detail \
                         keep more, smaller ones. 1 bakes the count directly, spread \
                         evenly. Higher takes longer and needs more memory while baking.",
                    )
            },
        );
        value_line(
            ui,
            "Min. roughness",
            (&mut self.min_roughness, &d.min_roughness),
            &d.min_roughness.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=1.0)).on_hover_text(
                    "Shinier materials are lit as if this rough. Splat colors (SH \
                     degree 3) can't hold sharp highlights: below about 0.5 they \
                     come out wrong rather than sharp.",
                )
            },
        );
        value_line(
            ui,
            "Refine",
            (&mut self.refine, &d.refine),
            on_off(d.refine),
            |ui, v| {
                ui.checkbox(v, "").on_hover_text(
                    "After baking (and merging), trains the splats against \
                     views of the mesh lit as baked, on the GPU, so that drawn together \
                     they match it: colors and opacities settle where splats overlap, \
                     edges and silhouettes sharpen. The settings are under Advanced.",
                )
            },
        );
        value_line(
            ui,
            "Sky occlusion",
            (&mut self.sky_occlusion, &d.sky_occlusion),
            on_off(d.sky_occlusion),
            |ui, v| {
                ui.checkbox(v, "").on_hover_text(
                    "The meshes and splats around block the environment's light, as \
                     contact shadows do in the viewport but from more directions: \
                     corners, gaps and the ground under things get darker, and what \
                     light is left comes from where the sky is open. Layers that \
                     don't cast contact shadows don't block it.",
                )
            },
        );
        widgets::advanced(ui, "bake advanced", |ui| self.advanced_ui(ui, &d));
    }
}

impl BakePanel {
    /// What baking mesh layer `index` would make.
    fn plan(&mut self, doc: &gw_core::Document, index: usize) -> Option<Plan> {
        let layer = doc
            .layers()
            .get(index)
            .filter(|l| !l.removed && l.mesh_scene().is_some())?;
        // What's baked: the layer's faces that aren't hidden. Summing
        // triangle areas is a pass over the whole mesh: only redo it when
        // the document changes.
        let area = *self.area.get(doc, index, || {
            doc.scene_as_shown(index)
                .map_or(0.0, |s| surface_area(&s, layer.transform.matrix()))
        });
        // What's baked: the budget, or more to merge down to it.
        let baked = (self.budget * self.oversample).min(MAX_SPLATS.max(self.budget));
        Some(Plan {
            index,
            area,
            baked,
            merge_to: (baked > self.budget).then_some(self.budget),
            spacing: spacing_for_budget(area, baked),
        })
    }

    /// Bakes the active mesh layer in a background job.
    fn bake(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let Some(index) = active_mesh_layer(ctx) else {
            return;
        };
        let Some(Plan {
            index,
            area,
            merge_to,
            spacing,
            ..
        }) = self.plan(doc, index)
        else {
            return;
        };
        let layer = &doc.layers()[index];
        let request = BakeRequest {
            min_roughness: self.min_roughness,
            sky_occlusion: self.sky_occlusion,
            sun_size: self.sun_size,
            style: self.style,
            ..BakeRequest::new(index, spacing)
        };
        let handle = if merge_to.is_none() && !self.refine {
            ctx.bake_mesh(request)
        } else {
            // Merged and refined in the bake's job, so it's one undo step
            // and the dense splats never become a layer.
            let finish = BakeFinish::new(move |cloud, progress| merge(cloud, merge_to, progress));
            let up = ctx.camera().up_frame * Vec3::Y;
            let refine = doc
                .scene_as_shown(index)
                .and_then(|scene| self.refine_request(&scene, layer.transform.matrix(), area, up));
            match refine {
                Some(refine) => ctx.bake_mesh_with(request, finish.refined(refine)),
                None => ctx.bake_mesh_with(request, finish),
            }
        };
        self.job.start(handle);
    }
}

/// What baking the active mesh layer makes, from the settings ([`BakePanel::plan`]).
struct Plan {
    index: usize,
    /// The layer's shown surface area.
    area: f32,
    /// How many splats are baked.
    baked: usize,
    /// How many they're merged down to, if they are.
    merge_to: Option<usize>,
    /// How far apart the baked splats are.
    spacing: f32,
}

impl BakePanel {
    /// The refine, with views of `scene` shown with transform `model`
    /// (`area` in all), `up` being the scene's up, if it's on.
    fn refine_request(
        &self,
        scene: &MeshScene,
        model: Mat4,
        area: f32,
        up: Vec3,
    ) -> Option<RefineRequest> {
        let (lo, hi) = scene.bounds(model).filter(|_| self.refine)?;
        // About two pixels per splat across, at the center.
        let pixel = 0.5 * spacing_for_budget(area, self.budget);
        let [views, close] = view_counts(self.steps);
        let mut cameras = views::cameras_around(lo, hi, up, views, pixel, self.view_size);
        let distance = views::close_distance(&cameras, pixel);
        let surface = distance.and_then(|d| Surface::of_mesh(scene, model, area, d));
        if let (Some(surface), Some(distance)) = (surface, distance) {
            let closer = views::cameras_closer(&surface, (lo, hi), &cameras, close, distance);
            cameras.extend(closer);
        }
        Some(RefineRequest {
            steps: self.steps,
            ..RefineRequest::new(cameras)
        })
    }

    fn advanced_ui(&mut self, ui: &mut egui::Ui, d: &Self) {
        value_line(
            ui,
            "Sun size",
            (&mut self.sun_size, &d.sun_size),
            &format!("{}°", d.sun_size),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=10.0).suffix("°").max_decimals(2))
                    .on_hover_text(
                        "How wide the sun looks: its shadows get soft edges as wide as a \
                         disc that size makes them, wider the farther they fall from what \
                         casts them. The real sun is 0.53°; haze makes it look bigger. \
                         0 gives hard edges. Only with the sun's hard shadows on.",
                    )
            },
        );
        let style = d.style;
        value_line(
            ui,
            "Splat size",
            (&mut self.style.size, &style.size),
            &format!("{} × spacing", style.size),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.3..=1.5).suffix(" × spacing"))
                    .on_hover_text("Around 0.7 the splats blend into a closed surface.")
            },
        );
        value_line(
            ui,
            "Thickness",
            (&mut self.style.thickness, &style.thickness),
            &style.thickness.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.01..=1.0))
                    .on_hover_text("1 makes round blobs, small values flat discs.")
            },
        );
        value_line(
            ui,
            "Opacity",
            (&mut self.style.opacity, &style.opacity),
            &style.opacity.to_string(),
            |ui, v| ui.add(egui::Slider::new(v, 0.01..=1.0)),
        );
        value_line(
            ui,
            "Refine steps",
            (&mut self.steps, &d.steps),
            &d.steps.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 50..=5000).logarithmic(true))
                    .on_hover_text(
                        "Steps of training, each against a fresh view of the mesh: half \
                         from all around it and above, half from closer in, spread over \
                         the surface. Trained only from all around, the splats sink into \
                         the surface to look sharp from there, and look shrunk from \
                         closer. A few more views are held out to measure the result.",
                    )
            },
        );
        value_line(
            ui,
            "View size",
            (&mut self.view_size, &d.view_size),
            &format!("{} px", d.view_size),
            |ui, v| {
                ui.add(egui::Slider::new(v, 128..=4096).suffix(" px"))
                    .on_hover_text(
                        "The views' largest size across: they're made about two pixels \
                         a splat, up to this. Smaller trains faster, but splats smaller \
                         than a pixel train poorly and can turn see-through.",
                    )
            },
        );
    }
}

/// How many views a refine of `steps` steps has from all around and from
/// closer in: enough for a fresh view each step besides those held out, as
/// a fixed set, however large, is fitted better than views it doesn't
/// have. As many from closer in as from all around: with fewer, the
/// splats still sink into the surface for the far views (the `views`
/// module's docs).
fn view_counts(steps: usize) -> [usize; 2] {
    let half = (steps + HELD_OUT).div_ceil(2).max(4);
    [half, half]
}

/// The bake's splats merged down to `merge_to` as Decimate merges, if
/// that's set: the bake's finish, in the background.
fn merge(
    cloud: gw_core::SplatCloud,
    merge_to: Option<usize>,
    progress: &Progress,
) -> Result<gw_core::SplatCloud, JobError> {
    let Some(n) = merge_to else {
        return Ok(cloud);
    };
    let settings = DecimateSettings {
        budget: Budget::Count(n),
        ..DecimateSettings::default()
    };
    Ok(decimate_cloud(cloud, &settings, progress.span(0.0, 1.0))?)
}

#[cfg(test)]
mod tests;
