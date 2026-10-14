//! The Fill Holes panel: patches holes in a selected, roughly flat surface
//! (see `gw_core::fill`), as a new layer.

use gw_core::fill::{FillSettings, fill_holes};
use gw_core::primitive::SelectionSample;
use gw_core::{AddLayer, Layer};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel};

use crate::primitives_panel::splat_style_ui;

pub struct FillPanel {
    settings: FillSettings,
    /// Set the cell size from the selected splats' size when filling.
    match_cell: bool,
    status: String,
}

impl Default for FillPanel {
    fn default() -> Self {
        Self {
            settings: FillSettings {
                variation: 0.03,
                ..FillSettings::default()
            },
            match_cell: true,
            status: String::new(),
        }
    }
}

impl FillPanel {
    fn fill(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        if self.match_cell
            && let Some(sample) = SelectionSample::new(doc, 4096, self.settings.seed)
        {
            self.settings.cell = sample.median_size / self.settings.style.size.max(0.1);
        }
        // The selection's axes: Y is the normal of a flat selection (or the
        // scene's up), which is the direction the surface is a height field in.
        let Some(fill) = fill_holes(doc, ctx.target.orientation, &self.settings) else {
            return;
        };
        self.settings.seed = self.settings.seed.wrapping_add(1);
        if fill.holes == 0 {
            self.status = "No holes found. Try a higher threshold or smaller cells.".into();
            return;
        }
        self.status = format!(
            "Filled {} cells ({} × {} grid, cells {:.4} wide).",
            fill.holes, fill.grid[0], fill.grid[1], fill.cell
        );
        self.settings.cell = fill.cell;
        let layer = Layer {
            transform: fill.frame,
            ..Layer::new("Fill")
        };
        // The selection stays, so the fill can be undone and redone with
        // other settings straight away.
        ctx.execute(AddLayer::new("Fill Holes", fill.splats, layer, false));
    }
}

impl Panel for FillPanel {
    fn title(&self) -> &str {
        "Fill Holes"
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let has_selection = ctx.target.selected > 0;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(has_selection, egui::Button::new("Fill holes"))
                .on_hover_text(
                    "Adds splats where the selected surface is see-through, as a new \
                     layer. Undo, change settings and fill again to tweak.",
                )
                .clicked()
            {
                self.fill(ctx);
            }
            let note = if has_selection {
                self.status.as_str()
            } else {
                "Select a roughly flat area around the holes: ground, a floor, a wall."
            };
            ui.label(egui::RichText::new(note).small().weak());
        });
        ui.separator();

        let s = &mut self.settings;
        egui::Grid::new("fill settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Cell size");
                ui.horizontal(|ui| {
                    let speed = (s.cell * 0.01).max(1e-5);
                    ui.add_enabled(
                        !self.match_cell,
                        egui::DragValue::new(&mut s.cell)
                            .speed(speed)
                            .range(1e-5..=f32::MAX)
                            .max_decimals(5),
                    )
                    .on_hover_text("Holes are found on a grid of cells; each gets one splat.");
                    ui.checkbox(&mut self.match_cell, "Match splats")
                        .on_hover_text("Set the cell size from the size of the selected splats.");
                });
                ui.end_row();
                ui.label("Hole below");
                ui.add(egui::Slider::new(&mut s.threshold, 0.05..=0.95))
                    .on_hover_text(
                        "Cells less opaque than this (seen straight on) are holes. \
                         Raise it to fill thin spots too.",
                    );
                ui.end_row();
                ui.label("Surface depth");
                ui.add(egui::Slider::new(&mut s.band, 0.5..=10.0).suffix(" cells"))
                    .on_hover_text(
                        "How far splats may lie above or below the surface and still \
                         count as part of it. Floaters further away are ignored.",
                    );
                ui.end_row();
            });
        ui.checkbox(&mut s.enclosed_only, "Only enclosed holes")
            .on_hover_text(
                "Leave gaps that reach the edge of the selected area alone; untick to \
                 also fill along the edges, e.g. where the scan ends.",
            );
        ui.separator();

        splat_style_ui(ui, "fill style", &mut s.style, &mut s.jitter);
        ui.horizontal(|ui| {
            ui.label("Variation");
            ui.add(egui::Slider::new(&mut s.variation, 0.0..=0.5))
                .on_hover_text("Random brightness changes per splat.");
        });
    }
}
