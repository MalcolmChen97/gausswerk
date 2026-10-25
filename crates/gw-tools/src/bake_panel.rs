//! The Mesh to Splats panel: bakes the active mesh layer, lit as the viewport
//! shows it, into a splat layer that standard splat viewers can show (see
//! `docs/design/mesh-to-splat.md`). The bake runs on the GPU, so the panel
//! asks the app for it with a [`BakeRequest`].

use gw_core::bake::{spacing_for_budget, surface_area};
use gw_core::primitive::SplatStyle;
use gw_plugin_api::egui;
use gw_plugin_api::{BakeRequest, EditorContext, Panel, PanelCategory};

use gw_plugin_api::widgets::PanelJob;

pub struct BakePanel {
    /// About this many splats.
    budget: usize,
    min_roughness: f32,
    sky_occlusion: bool,
    /// Degrees across.
    sun_size: f32,
    style: SplatStyle,
    /// The active mesh layer's surface area, for (document revision, layer).
    area: Option<((u64, usize), f32)>,
    job: PanelJob,
}

impl Default for BakePanel {
    fn default() -> Self {
        Self {
            budget: 1_000_000,
            min_roughness: 0.5,
            sky_occlusion: true,
            sun_size: 0.53,
            style: SplatStyle {
                opacity: 0.99,
                ..SplatStyle::default()
            },
            area: None,
            job: PanelJob::default(),
        }
    }
}

impl Panel for BakePanel {
    fn title(&self) -> &str {
        "Mesh to Splats"
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Generate
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let index = doc.active_layer;
        let Some((layer, scene)) = doc
            .layers
            .get(index)
            .filter(|l| !l.removed)
            .and_then(|l| Some((l, l.mesh_scene()?)))
        else {
            ui.label(
                egui::RichText::new(
                    "Make a mesh layer active to bake it into splats, lit as it's shown.",
                )
                .small()
                .weak(),
            );
            return;
        };
        // Summing triangle areas is a pass over the whole mesh: only redo
        // it when the document changes.
        let key = (doc.revision, index);
        let area = match self.area {
            Some((k, area)) if k == key => area,
            _ => {
                let area = surface_area(scene, layer.transform.matrix());
                self.area = Some((key, area));
                area
            }
        };
        let spacing = spacing_for_budget(area, self.budget);

        let running = self.job.ui(ui);
        ui.horizontal_wrapped(|ui| {
            if running {
                return;
            }
            if ui
                .add_enabled(
                    area > 0.0 && ctx.running_job.is_none(),
                    egui::Button::new("Convert to splats"),
                )
                .on_hover_text(
                    "Bakes the layer's look under the current lighting (environment, \
                     sun, shadows, exposure, tone mapping) into a new splat layer and \
                     hides the mesh layer. Undo to change settings and bake again.",
                )
                .clicked()
            {
                let handle = ctx.bake_mesh(BakeRequest {
                    layer: index,
                    spacing,
                    min_roughness: self.min_roughness,
                    sky_occlusion: self.sky_occlusion,
                    sun_size: self.sun_size,
                    style: self.style,
                });
                self.job.start(handle);
            }
            ui.label(
                egui::RichText::new(format!("“{}”, splats {spacing:.4} apart", layer.name))
                    .small()
                    .weak(),
            );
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
                    "About how many splats to make, spread evenly over the surface. \
                     Aim for splats about as big as the scene's around the object.",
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
                ui.label("Sky occlusion");
                ui.checkbox(&mut self.sky_occlusion, "").on_hover_text(
                    "The meshes around block the environment's light, as contact \
                         shadows do in the viewport but from more directions: corners, \
                         gaps and the ground under things get darker, and what light is \
                         left comes from where the sky is open. Layers that don't cast \
                         contact shadows don't block it.",
                );
                ui.end_row();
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
            });
    }
}

/// 1 234 567 → "1.23 M".
pub(crate) fn format_count(n: usize) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.0} k", n as f64 / 1e3),
        _ => format!("{:.2} M", n as f64 / 1e6),
    }
}
