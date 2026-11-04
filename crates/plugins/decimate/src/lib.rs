//! The Decimate panel: fewer splats that look as close to the original as
//! possible, by merging neighbouring ones (see `gw_core::decimate`).

use gw_core::Document;
use gw_core::decimate::{Budget, DecimateSettings, DecimateSource};
use gw_core::mesh::Id;
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, JobOutput, Panel, PanelCategory, gw_core};

use gw_plugin_kit::widgets::{self, PanelJob, format_count};

/// The Decimate plugin.
pub struct DecimatePlugin;

impl gw_plugin_api::Plugin for DecimatePlugin {
    fn name(&self) -> &str {
        "Decimate"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(DecimatePanel::default());
    }
}

pub struct DecimatePanel {
    /// `settings.budget` is set from the fields below when decimating.
    settings: DecimateSettings,
    /// Budget as a splat count rather than a percentage.
    by_count: bool,
    percent: f32,
    count: usize,
    /// The number of visible, unlocked splats, for the document state
    /// (id, revision) it was counted in: counting takes a pass over all
    /// splats, too slow to repeat every frame on large scenes.
    visible: Option<(Id, u64, usize)>,
    job: PanelJob,
}

impl Default for DecimatePanel {
    fn default() -> Self {
        Self {
            settings: DecimateSettings::default(),
            by_count: false,
            percent: 50.0,
            count: 1_000_000,
            visible: None,
            job: PanelJob::default(),
        }
    }
}

impl DecimatePanel {
    fn budget(&self) -> Budget {
        if self.by_count {
            Budget::Count(self.count)
        } else {
            Budget::Share(self.percent / 100.0)
        }
    }

    /// The splats a decimation would take: the selection, or all visible
    /// unlocked ones.
    fn available(&mut self, doc: &Document, selected: usize) -> usize {
        if selected > 0 {
            return selected;
        }
        match self.visible {
            Some((id, revision, n)) if id == doc.id && revision == doc.revision => n,
            _ => {
                let n = (0..doc.state.len())
                    .filter(|&i| doc.is_selectable(i))
                    .count();
                self.visible = Some((doc.id, doc.revision, n));
                n
            }
        }
    }

    /// Gathers the splats here (that needs the document) and merges them in
    /// a background job.
    fn decimate(&mut self, ctx: &mut EditorContext<'_>) {
        let Some(source) = DecimateSource::gather(ctx.document) else {
            return;
        };
        let settings = DecimateSettings {
            budget: self.budget(),
            ..self.settings
        };
        let handle = ctx.run_job("Decimate", move |progress| {
            let command = source.decimate(&settings, progress)?;
            let (before, after) = (command.decimated(), command.kept());
            if after == before {
                return Ok(JobOutput {
                    command: None,
                    message: "Nothing to merge: already within the budget.".into(),
                    ..Default::default()
                });
            }
            let message = format!(
                "Merged {} splats into {} ({:.1} %).",
                format_count(before),
                format_count(after),
                after as f64 / before as f64 * 100.0
            );
            Ok(JobOutput {
                command: Some(Box::new(command)),
                message,
                ..Default::default()
            })
        });
        self.job.start(handle);
    }
}

impl Panel for DecimatePanel {
    fn title(&self) -> &str {
        "Decimate"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::ARROWS_IN
    }

    fn hint(&self) -> Option<&str> {
        Some("Reduce the number of splats while keeping the look")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "reduce", "simplify", "fewer", "compress", "lod", "count", "smaller",
        ]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Process
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let selected = ctx.target.selected;
        let available = self.available(ctx.document, selected);
        if !self.job.ui(ui) {
            ui.horizontal_wrapped(|ui| {
                let why_not = ctx
                    .why_no_job()
                    .or((available <= 1).then(|| "There's nothing to merge.".into()));
                if widgets::add_unless(ui, why_not.as_deref(), egui::Button::new("Decimate"))
                    .on_hover_text(
                        "Merges neighbouring splats until the budget is met, starting \
                         with the merges that change the look least. Merged-away splats \
                         are deleted (undo brings them back).",
                    )
                    .clicked()
                {
                    self.decimate(ctx);
                }
                let target = self.budget().target(available);
                let what = if selected > 0 {
                    format!(
                        "{} selected splats → {}",
                        format_count(available),
                        format_count(target)
                    )
                } else {
                    format!(
                        "all {} visible splats → {} (select some to decimate only those)",
                        format_count(available),
                        format_count(target)
                    )
                };
                ui.label(egui::RichText::new(what).small().weak());
                if !self.job.status.is_empty() {
                    ui.label(egui::RichText::new(&self.job.status).small().weak());
                }
            });
        }
        ui.separator();
        self.settings_ui(ui, available);
    }
}

impl DecimatePanel {
    fn settings_ui(&mut self, ui: &mut egui::Ui, available: usize) {
        egui::Grid::new("decimate settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Keep");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.by_count, false, "Percent")
                        .on_hover_text("A share of the splats decimated.");
                    ui.selectable_value(&mut self.by_count, true, "Count")
                        .on_hover_text("At most this many splats.");
                });
                ui.end_row();
                ui.label("");
                if self.by_count {
                    // Read before `DragValue` borrows `count` mutably.
                    let speed = (self.count as f64 * 0.005).max(1.0);
                    ui.add(
                        egui::DragValue::new(&mut self.count)
                            .speed(speed)
                            .range(1..=available.max(1)),
                    )
                    .on_hover_text("The number of splats to end up with.");
                } else {
                    ui.add(
                        egui::Slider::new(&mut self.percent, 0.1..=100.0)
                            .logarithmic(true)
                            .suffix(" %")
                            .max_decimals(1),
                    )
                    .on_hover_text("The share of the splats to keep.");
                }
                ui.end_row();
                ui.label("Color detail");
                ui.add(egui::Slider::new(
                    &mut self.settings.color_detail,
                    0.0..=4.0,
                ))
                .on_hover_text(
                    "How much color differences hold back merging: higher keeps \
                         color edges and texture sharper, 0 merges by shape alone.",
                );
                ui.end_row();
            });
    }
}
