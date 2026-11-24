//! The Mesh to Splats panel: bakes the active mesh layer, lit as the viewport
//! shows it, into a splat layer that standard splat viewers can show. The bake runs on the GPU, so the panel
//! asks the app for it with a [`BakeRequest`]. Merging the splats down runs
//! in its finish, and the app refines them against views of the mesh from
//! cameras the panel picks ([`views`]).

mod views;

use gw_core::bake::{spacing_for_budget, surface_area};
use gw_core::mesh::MeshScene;
use gw_core::primitive::SplatStyle;
use gw_op_decimate::{Budget, DecimateSettings, decimate_cloud};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::{
    BakeFinish, BakeRequest, EditorContext, JobError, Panel, PanelCategory, Progress, RefineRequest,
};
use gw_plugin_api::{egui, gw_core};

use gw_plugin_kit::widgets::{self, PanelJob, format_count};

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
/// The most views a refine has (`RefineRequest::cameras`).
const MAX_VIEWS: usize = 256;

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
    /// merging), for this many steps.
    refine: bool,
    steps: usize,
    /// How many views to train against from all around, how many from
    /// closer in (as many as fit in `MAX_VIEWS` with the others), and their
    /// largest size in pixels: the far ones are made about two pixels a
    /// splat up to that (`refine_request`).
    views: usize,
    close_views: usize,
    view_size: u32,
    /// The active mesh layer's surface area, for (document revision, layer).
    area: Option<((u64, usize), f32)>,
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
            // With as many views as below, training still gains past this,
            // but slowly for the time it takes.
            steps: 1000,
            // As many as fit: the training fits the views it has, and on
            // views it wasn't trained on it does better the more it had
            // (`tests::refining_at_a_chosen_size` measures it). Views are
            // drawn as each step needs one, so more of them cost nothing.
            views: MAX_VIEWS / 2,
            // As many as from all around: with fewer, the splats still sink
            // into the surface for the far views (the `views` module's docs).
            close_views: MAX_VIEWS / 2,
            // High, so that large budgets still get about two pixels a
            // splat: views are drawn as they're needed, so their size costs
            // time rather than memory, and splats smaller than a pixel train
            // poorly.
            view_size: 4096,
            area: None,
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
        Some("Bake a lit mesh layer into a splat layer")
    }

    fn keywords(&self) -> &[&str] {
        &["bake", "convert"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Generate
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let Some((index, layer, scene)) = widgets::active_mesh_layer(
            ui,
            doc,
            "Make a mesh layer active to bake it into splats, lit as it's shown.",
        ) else {
            return;
        };
        // Summing triangle areas is a pass over the whole mesh: only redo
        // it when the document changes.
        let key = (doc.revision(), index);
        let area = match self.area {
            Some((k, area)) if k == key => area,
            _ => {
                let area = surface_area(scene, layer.transform.matrix());
                self.area = Some((key, area));
                area
            }
        };
        // What's baked: the budget, or more to merge down to it.
        let baked = (self.budget * self.oversample).min(MAX_SPLATS.max(self.budget));
        let merge_to = (baked > self.budget).then_some(self.budget);
        let spacing = spacing_for_budget(area, baked);

        let running = self.job.ui(ui);
        ui.horizontal_wrapped(|ui| {
            if running {
                return;
            }
            let why_not = ctx
                .why_no_job()
                .or((area <= 0.0).then(|| "The mesh has no surface to bake.".into()));
            if widgets::add_unless(
                ui,
                why_not.as_deref(),
                egui::Button::new("Convert to splats"),
            )
            .on_hover_text(
                "Bakes the layer's look under the current lighting (environment, \
                     sun, shadows, exposure, tone mapping) into a new splat layer and \
                     hides the mesh layer. Undo to change settings and bake again.",
            )
            .clicked()
            {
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
                    // Merged and refined in the bake's job, so it's one undo
                    // step and the dense splats never become a layer.
                    let finish =
                        BakeFinish::new(move |cloud, progress| merge(cloud, merge_to, progress));
                    let up = ctx.camera.up_frame * Vec3::Y;
                    match self.refine_request(scene, layer.transform.matrix(), area, up) {
                        Some(refine) => ctx.bake_mesh_with(request, finish.refined(refine)),
                        None => ctx.bake_mesh_with(request, finish),
                    }
                };
                self.job.start(handle);
            }
            let what = match merge_to {
                Some(n) => format!(
                    "“{}”: {} splats {spacing:.4} apart, merged to {}",
                    layer.name,
                    format_count(baked),
                    format_count(n)
                ),
                None => format!("“{}”, splats {spacing:.4} apart", layer.name),
            };
            ui.label(egui::RichText::new(what).small().weak());
            if !self.job.status.is_empty() {
                ui.label(egui::RichText::new(&self.job.status).small().weak());
            }
        });
        ui.separator();

        egui::Grid::new("bake settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Splats");
                ui.add(
                    egui::Slider::new(&mut self.budget, 10_000..=20_000_000)
                        .logarithmic(true)
                        .custom_formatter(|n, _| format_count(n as usize)),
                )
                .on_hover_text(
                    "About how many splats to make. Aim for splats about as big as \
                     the scene's around the object.",
                );
                ui.end_row();
                ui.label("Oversample");
                ui.add(egui::Slider::new(&mut self.oversample, 1..=16).suffix("×"))
                    .on_hover_text(
                        "Bakes this many times as many splats, then merges neighbouring \
                         ones down to the count above, as Decimate does: flat, even areas \
                         end up with fewer, larger splats, and edges and texture detail \
                         keep more, smaller ones. 1 bakes the count directly, spread \
                         evenly. Higher takes longer and needs more memory while baking.",
                    );
                ui.end_row();
                ui.label("Min. roughness");
                ui.add(egui::Slider::new(&mut self.min_roughness, 0.0..=1.0))
                    .on_hover_text(
                        "Shinier materials are lit as if this rough. Splat colors (SH \
                         degree 3) can't hold sharp highlights: below about 0.5 they \
                         come out wrong rather than sharp.",
                    );
                ui.end_row();
                ui.label("Refine");
                ui.checkbox(&mut self.refine, "").on_hover_text(
                    "After baking (and merging), trains the splats against \
                     views of the mesh lit as baked, on the GPU, so that drawn together \
                     they match it: colors and opacities settle where splats overlap, \
                     edges and silhouettes sharpen. The settings are under Advanced.",
                );
                ui.end_row();
                ui.label("Sky occlusion");
                ui.checkbox(&mut self.sky_occlusion, "").on_hover_text(
                    "The meshes and splats around block the environment's light, as \
                         contact shadows do in the viewport but from more directions: \
                         corners, gaps and the ground under things get darker, and what \
                         light is left comes from where the sky is open. Layers that \
                         don't cast contact shadows don't block it.",
                );
                ui.end_row();
            });
        widgets::advanced(ui, "bake advanced", |ui| self.advanced_ui(ui));
    }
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
        let views = self.views.min(MAX_VIEWS);
        let mut cameras = views::cameras_around(lo, hi, up, views, pixel, self.view_size);
        let close = self.close_views.min(MAX_VIEWS - views);
        cameras.extend(views::cameras_closer(
            scene,
            model,
            area,
            (lo, hi),
            &cameras,
            close,
            pixel,
        ));
        Some(RefineRequest {
            steps: self.steps,
            ..RefineRequest::new(cameras)
        })
    }

    fn advanced_ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("bake advanced settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Sun size");
                ui.add(
                    egui::Slider::new(&mut self.sun_size, 0.0..=10.0)
                        .suffix("°")
                        .max_decimals(2),
                )
                .on_hover_text(
                    "How wide the sun looks: its shadows get soft edges as wide as a \
                     disc that size makes them, wider the farther they fall from what \
                     casts them. The real sun is 0.53°; haze makes it look bigger. \
                     0 gives hard edges. Only with the sun's hard shadows on.",
                );
                ui.end_row();
                ui.label("Splat size");
                ui.add(egui::Slider::new(&mut self.style.size, 0.3..=1.5).suffix(" × spacing"))
                    .on_hover_text("Around 0.7 the splats blend into a closed surface.");
                ui.end_row();
                ui.label("Thickness");
                ui.add(egui::Slider::new(&mut self.style.thickness, 0.01..=1.0))
                    .on_hover_text("1 makes round blobs, small values flat discs.");
                ui.end_row();
                ui.label("Opacity");
                ui.add(egui::Slider::new(&mut self.style.opacity, 0.01..=1.0));
                ui.end_row();
                ui.label("Refine steps");
                ui.add(egui::Slider::new(&mut self.steps, 50..=5000).logarithmic(true))
                    .on_hover_text("Steps of training, one view each.");
                ui.end_row();
                ui.label("Refine views");
                ui.add(egui::Slider::new(&mut self.views, 8..=MAX_VIEWS))
                    .on_hover_text(
                        "Views of the mesh to train against, from all around it and \
                         above; one in eight of these and the close-up views is held \
                         out to measure the result.",
                    );
                ui.end_row();
                ui.label("Close-up views");
                ui.add(egui::Slider::new(&mut self.close_views, 0..=MAX_VIEWS - 8))
                    .on_hover_text(format!(
                        "Views from closer in, spread over the surface, each looking \
                         along a line of sight of one from all around. Trained only from \
                         all around, the splats sink into the surface to look sharp from \
                         there, and look shrunk from closer. Up to {MAX_VIEWS} views in \
                         all, with those from all around."
                    ));
                ui.end_row();
                ui.label("View size");
                ui.add(egui::Slider::new(&mut self.view_size, 128..=4096).suffix(" px"))
                    .on_hover_text(
                        "The views' largest size across: they're made about two pixels \
                         a splat, up to this. Smaller trains faster, but splats smaller \
                         than a pixel train poorly and can turn see-through.",
                    );
                ui.end_row();
            });
    }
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
