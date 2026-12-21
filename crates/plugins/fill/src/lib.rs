//! The Fill Holes panel: patches holes in a selected, roughly flat surface
//! (see [`fill`]), as a new layer.

pub mod fill;

use gw_core::primitive::SelectionSample;
use gw_core::{Edit, LayerChange, NewLayer};
use gw_plugin_api::{
    CommandAction, EditorContext, JobOutput, Panel, PanelAbout, PanelKind, Role, egui, gw_core,
};
use gw_plugin_kit::widgets::{
    self, PanelJob, checkbox_line, splat_style_ui, value_line, variation_ui,
};

use crate::fill::{FillSettings, FillSource};

/// The Fill Holes plugin.
pub struct FillPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    FillPlugin
}

impl gw_plugin_api::Plugin for FillPlugin {
    fn id(&self) -> &str {
        "gausswerk.fill"
    }

    fn name(&self) -> &str {
        "Fill Holes"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(FillPanel::default());
    }
}

pub struct FillPanel {
    settings: FillSettings,
    /// Set the cell size from the selected splats' size when filling.
    match_cell: bool,
    job: PanelJob,
}

impl Default for FillPanel {
    fn default() -> Self {
        Self {
            settings: FillSettings {
                variation: 0.03,
                ..FillSettings::default()
            },
            match_cell: true,
            job: PanelJob::default(),
        }
    }
}

impl FillPanel {
    /// Gathers the selection here (that needs the document) and fills in a
    /// background job.
    fn fill(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        if self.match_cell
            && let Some(sample) = SelectionSample::new(doc, 4096, self.settings.seed)
        {
            self.settings.cell = sample.median_size / self.settings.style.size.max(0.1);
        }
        // The selection's axes: Y is the normal of a flat selection (or the
        // scene's up), which is the direction the surface is a height field in.
        let Some(source) = FillSource::gather(doc, ctx.target().orientation) else {
            return;
        };
        // `FillSettings` is `Copy`, so the job gets its own copy and the
        // panel's settings can change while it runs.
        let settings = self.settings;
        self.settings.seed = self.settings.seed.wrapping_add(1);
        let handle = ctx.run_job("Fill Holes", move |progress| {
            let Some(fill) = source.fill(&settings, progress)? else {
                return Err("The selection is too small to fill.".into());
            };
            if fill.holes == 0 {
                return Ok(JobOutput {
                    message: "No holes found. Try a higher threshold or smaller cells.".into(),
                    ..Default::default()
                });
            }
            let message = format!(
                "Filled {} cells ({} × {} grid, cells {:.4} wide).",
                fill.holes, fill.grid[0], fill.grid[1], fill.cell
            );
            // The selection stays, so the fill can be undone and redone with
            // other settings straight away.
            let edit = Edit::AddLayer {
                name: "Fill".into(),
                content: NewLayer::Splats(fill.splats),
                settings: vec![LayerChange::Transform(fill.frame)],
                select: false,
            };
            Ok(JobOutput {
                message,
                ..JobOutput::edit("Fill Holes", edit)
            })
        });
        self.job.start(handle);
    }
}

impl Panel for FillPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::CleanUp),
            icon: gw_plugin_api::icons::BANDAIDS,
            description: "Patches holes in a selected, roughly flat surface.",
            help: "Patches holes in a selected, roughly flat surface, such as a floor or a \
                  wall, as a new layer. Only holes with surface all around them are \
                  filled, unless you choose to fill along the edges too.",
            keywords: &["gaps", "patch", "repair", "inpaint"],
            order: 0,
            ..PanelAbout::new("fill-holes", "Fill Holes")
        }
    }

    /// Suggested for selected splats: the surface it fills.
    fn selection_bar(&self, ctx: &EditorContext<'_>) -> Option<gw_plugin_api::BarButton<'_>> {
        (ctx.target().selected > 0).then(|| gw_plugin_api::BarButton {
            order: 10,
            ..gw_plugin_api::BarButton::new(self.about().icon)
        })
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let why_not = ctx
            .why_no_job()
            .or(self
                .job
                .is_running()
                .then(|| "Filling. Wait for it to finish.".into()))
            .or((ctx.target().selected == 0)
                .then(|| "Select the area around the holes first.".into()));
        Some(CommandAction {
            hint: "Adds splats where the selected surface is see-through, as a new layer. \
                   Undo, change settings and fill again to tweak."
                .into(),
            why_not,
            ..CommandAction::new("Fill holes")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.fill(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        // Why it can't fill is the button's (`CommandAction::why_not`), what
        // it made the panel's header.
        self.job.poll();
        self.settings_ui(ui);
    }
}

impl FillPanel {
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let d = Self::default();
        let s = &mut self.settings;
        // The cell size has no default worth going back to (it's the
        // scene's scale); matching it to the splats has.
        value_line(
            ui,
            "Cell size",
            (&mut self.match_cell, &d.match_cell),
            "matched to the splats",
            |ui, matched| {
                let speed = (s.cell * 0.01).max(1e-5);
                ui.add_enabled(
                    !*matched,
                    egui::DragValue::new(&mut s.cell)
                        .speed(speed)
                        .range(1e-5..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text("Holes are found on a grid of cells; each gets one splat.")
                .on_disabled_hover_text("Set by Match splats.");
                ui.checkbox(matched, "Match splats")
                    .on_hover_text("Set the cell size from the size of the selected splats.")
            },
        );
        let ds = d.settings;
        value_line(
            ui,
            "Hole below",
            (&mut s.threshold, &ds.threshold),
            &ds.threshold.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.05..=0.95)).on_hover_text(
                    "Cells less opaque than this (seen straight on) are holes. \
                     Raise it to fill thin spots too.",
                )
            },
        );
        checkbox_line(
            ui,
            "Only enclosed holes",
            (&mut s.enclosed_only, ds.enclosed_only),
        )
        .on_hover_text(
            "Leave gaps that reach the edge of the selected area alone; untick to \
                 also fill along the edges, e.g. where the scan ends.",
        );
        widgets::advanced(ui, "fill advanced", |ui| {
            value_line(
                ui,
                "Surface depth",
                (&mut s.band, &ds.band),
                &format!("{} cells", ds.band),
                |ui, v| {
                    ui.add(egui::Slider::new(v, 0.5..=10.0).suffix(" cells"))
                        .on_hover_text(
                            "How far splats may lie above or below the surface and still \
                             count as part of it. Floaters further away are ignored.",
                        )
                },
            );
            splat_style_ui(ui, (&mut s.style, ds.style), (&mut s.jitter, ds.jitter));
            variation_ui(ui, (&mut s.variation, ds.variation));
        });
    }
}
