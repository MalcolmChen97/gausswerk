//! The Decimate panel: fewer splats that look as close to the original as
//! possible, by merging neighbouring ones (see `gw_op_decimate`), then
//! training what's kept against views of the splats before merging
//! ([`refine`], on the GPU, which the app runs: `SplatRefine`).

mod refine;

use gw_core::Document;
use gw_op_decimate::{Budget, DecimateSettings, DecimateSource, DecimateSplats, Layout};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::{
    CommandAction, EditorContext, JobError, JobOutput, Panel, PanelAbout, PanelKind, Refined, Role,
    SplatRefine, egui, gw_core,
};
use gw_plugin_kit::views::RefineSettings;
use gw_plugin_kit::widgets::{self, PanelJob, choice, format_count, on_off, value_line};
use gw_plugin_kit::{PerEdit, active_splat_layer};

use self::refine::LayerInfo;

/// The Decimate plugin.
pub struct DecimatePlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    DecimatePlugin
}

impl gw_plugin_api::Plugin for DecimatePlugin {
    fn id(&self) -> &str {
        "gausswerk.decimate"
    }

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
    /// Train the splats kept against views of those decimated.
    refine: bool,
    refine_settings: RefineSettings,
    /// The number of visible, unlocked splats in a layer: counting takes a
    /// pass over all splats, too slow to repeat every frame on large scenes.
    visible: PerEdit<usize, usize>,
    /// How many splats decimating would take, as of the last frame drawn,
    /// for [`Panel::action`] (which can't count them itself).
    available: usize,
    job: PanelJob,
}

impl Default for DecimatePanel {
    fn default() -> Self {
        Self {
            settings: DecimateSettings::default(),
            by_count: false,
            percent: 50.0,
            count: 1_000_000,
            refine: true,
            available: 0,
            refine_settings: RefineSettings::default(),
            visible: PerEdit::default(),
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

    /// The splats a decimation would take: the selection, or the visible,
    /// unlocked ones of `layer` (none without one).
    fn available(&mut self, doc: &Document, selected: usize, layer: Option<usize>) -> usize {
        if selected > 0 {
            return selected;
        }
        let Some(layer) = layer else {
            return 0;
        };
        *self.visible.get(doc, layer, || {
            doc.count_where(|i| doc.is_selectable(i) && usize::from(doc.layer_of()[i]) == layer)
        })
    }

    /// Gathers the splats here (that needs the document) and merges them in
    /// a background job, then has the app refine them if that's on.
    fn decimate(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let source = match active_splat_layer(ctx) {
            Some(layer) => DecimateSource::gather_in(doc, layer),
            // Without a splat layer, only the selection (see `action`).
            None if ctx.target().selected > 0 => DecimateSource::gather(doc),
            None => None,
        };
        let Some(source) = source else {
            return;
        };
        let settings = DecimateSettings {
            budget: self.budget(),
            ..self.settings
        };
        let refining = self.refine.then(|| {
            let world_up = ctx.camera().up_frame * Vec3::Y;
            let layers = (0..doc.layers().len())
                .map(|layer| LayerInfo {
                    layer,
                    up: doc
                        .layer_matrix(layer)
                        .inverse()
                        .transform_vector3(world_up)
                        .normalize_or(Vec3::Y),
                    capture: doc.layers()[layer].capture.clone(),
                })
                .collect::<Vec<_>>();
            (source.originals(doc), layers, self.refine_settings)
        });
        let handle = ctx.run_job("Decimate", move |progress| {
            let merging = match refining {
                Some(_) => progress.span(0.0, 0.45),
                None => progress.span(0.0, 1.0),
            };
            let command = source.decimate_in(&settings, merging)?;
            if command.kept() == command.decimated() {
                return Ok(JobOutput {
                    message: "Nothing to merge: already within the budget.".into(),
                    ..Default::default()
                });
            }
            let Some((originals, infos, refine)) = refining else {
                let message = merged_message(&command, None);
                return Ok(JobOutput {
                    message,
                    ..JobOutput::edit("Decimate", command.edit())
                });
            };
            let layout = originals.layout();
            let layers = command.refine_layers(&source, &originals);
            // Only the parts' copies are needed from here on.
            drop((source, originals));
            let indices: Vec<Vec<u32>> = layers.iter().map(|l| l.indices.clone()).collect();
            let parts = layers
                .into_iter()
                .map(|l| {
                    let info = infos.iter().find(|i| i.layer == l.layer);
                    refine::part(l, info, refine)
                })
                .collect();
            Ok(JobOutput::refine(SplatRefine::new(
                parts,
                move |refined, _| refined_output(command, &indices, refined, layout),
            )))
        });
        self.job.start(handle);
    }
}

/// The edit a refine's `refined` splats make of `command`'s, each part's
/// kept splats being at `indices` in the document.
fn refined_output(
    command: DecimateSplats,
    indices: &[Vec<u32>],
    refined: Vec<Refined>,
    layout: Layout,
) -> Result<JobOutput, JobError> {
    let mut dropped = Vec::new();
    let mut psnr = Vec::new();
    let trained: Vec<(Vec<u32>, gw_core::SplatCloud)> = indices
        .iter()
        .zip(refined)
        .map(|(indices, r)| {
            let mut left = vec![true; indices.len()];
            for &k in &r.kept {
                left[k as usize] = false;
            }
            dropped.extend((0..indices.len()).filter(|&k| left[k]).map(|k| indices[k]));
            psnr.extend(r.psnr);
            let kept = r.kept.iter().map(|&k| indices[k as usize]).collect();
            (kept, r.splats)
        })
        .collect();
    let command = command.refined(trained, dropped, layout);
    let measured = (!psnr.is_empty()).then(|| {
        let n = psnr.len() as f64;
        let mean = |k: usize| psnr.iter().map(|p| p[k]).sum::<f64>() / n;
        [mean(0), mean(1)]
    });
    let message = merged_message(&command, measured);
    Ok(JobOutput {
        message,
        ..JobOutput::edit("Decimate", command.edit())
    })
}

/// What `command` merged, and how close a refine of it came if one did.
fn merged_message(command: &DecimateSplats, refined: Option<[f64; 2]>) -> String {
    let (before, after) = (command.decimated(), command.kept());
    let refined = refined.map_or(String::new(), |[from, to]| {
        format!(" Refined: {from:.1} → {to:.1} dB on views it wasn't trained on.")
    });
    format!(
        "Merged {} splats into {} ({:.1} %).{refined}",
        format_count(before),
        format_count(after),
        after as f64 / before as f64 * 100.0
    )
}

impl Panel for DecimatePanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::CleanUp),
            icon: gw_plugin_api::icons::ARROWS_IN,
            description: "Reduces the number of splats while keeping the look.",
            help: "Merges neighbouring splats down to the count or percentage you choose, \
                  while keeping the look. Refine then trains the splats that are left to \
                  look like the original.",
            keywords: &[
                "reduce", "simplify", "fewer", "compress", "lod", "count", "smaller",
            ],
            order: 10,
            ..PanelAbout::new("decimate", "Decimate")
        }
    }

    /// Suggested for selected splats, which it then decimates alone.
    fn selection_bar(&self, ctx: &EditorContext<'_>) -> Option<gw_plugin_api::BarButton<'_>> {
        (ctx.target().selected > 0).then(|| gw_plugin_api::BarButton {
            order: 0,
            ..gw_plugin_api::BarButton::new(self.about().icon)
        })
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let selected = ctx.target().selected;
        let layer = active_splat_layer(ctx);
        let why_not = ctx
            .why_no_job()
            .or(self
                .job
                .is_running()
                .then(|| "Decimating. Wait for it to finish.".into()))
            .or((selected == 0 && layer.is_none())
                .then(|| "Pick a splat layer, or select splats.".into()))
            .or((self.available <= 1).then(|| "There's nothing to merge.".into()));
        let (available, target) = (self.available, self.budget().target(self.available));
        let outcome = match layer {
            _ if selected > 0 => format!(
                "{} selected splats → {}",
                format_count(available),
                format_count(target)
            ),
            Some(layer) => format!(
                "“{}”: {} splats → {}",
                ctx.document().layers()[layer].name,
                format_count(available),
                format_count(target)
            ),
            None => String::new(),
        };
        Some(CommandAction {
            hint: "Merges neighbouring splats until the budget is met, starting with the \
                   merges that change the look least. Merged-away splats are deleted \
                   (undo brings them back). Works on the selected splats, otherwise on \
                   the active layer."
                .into(),
            why_not,
            outcome,
            ..CommandAction::new("Decimate")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.decimate(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let selected = ctx.target().selected;
        let available = self.available(ctx.document(), selected, active_splat_layer(ctx));
        self.available = available;
        // What it would make is the result line (`CommandAction::outcome`),
        // what it made the panel's header.
        self.job.poll();
        self.settings_ui(ui, available);
    }
}

impl DecimatePanel {
    fn settings_ui(&mut self, ui: &mut egui::Ui, available: usize) {
        let d = Self::default();
        value_line(
            ui,
            "Keep",
            (&mut self.by_count, &d.by_count),
            "Percent",
            |ui, v| {
                choice(ui, |ui| {
                    ui.selectable_value(v, false, "Percent")
                        .on_hover_text("A share of the splats decimated.")
                        | ui.selectable_value(v, true, "Count")
                            .on_hover_text("At most this many splats.")
                })
            },
        );
        if self.by_count {
            // Read before `DragValue` borrows `count` mutably.
            let speed = (self.count as f64 * 0.005).max(1.0);
            // The field holds the count to the splats there are: its
            // default too, or a reset would never land on it.
            let default = d.count.min(available.max(1));
            value_line(
                ui,
                "Count",
                (&mut self.count, &default),
                &format_count(default),
                |ui, v| {
                    ui.add(
                        egui::DragValue::new(v)
                            .speed(speed)
                            .range(1..=available.max(1)),
                    )
                    .on_hover_text("The number of splats to end up with.")
                },
            );
        } else {
            value_line(
                ui,
                "Share",
                (&mut self.percent, &d.percent),
                &format!("{} %", d.percent),
                |ui, v| {
                    ui.add(
                        egui::Slider::new(v, 0.1..=100.0)
                            .logarithmic(true)
                            .suffix(" %")
                            .max_decimals(1),
                    )
                    .on_hover_text("The share of the splats to keep.")
                },
            );
        }
        let color = d.settings.color_detail;
        value_line(
            ui,
            "Color detail",
            (&mut self.settings.color_detail, &color),
            &color.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=4.0)).on_hover_text(
                    "How much color differences hold back merging: higher keeps \
                     color edges and texture sharper, 0 merges by shape alone.",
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
                    "After merging, trains the splats kept against views of the splats \
                     before merging, on the GPU, so that drawn together they look like \
                     those: colors (merged ones are averages), opacities and shapes \
                     settle where splats overlap, and edges sharpen. The views are from \
                     all around, closer in, and from the cameras of an attached capture \
                     that still see the splats. The settings are under Advanced.",
                )
            },
        );
        widgets::advanced(ui, "decimate advanced", |ui| {
            self.advanced_ui(ui, &d.refine_settings);
        });
    }

    fn advanced_ui(&mut self, ui: &mut egui::Ui, d: &RefineSettings) {
        let settings = &mut self.refine_settings;
        value_line(
            ui,
            "Refine steps",
            (&mut settings.steps, &d.steps),
            &d.steps.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 50..=5000).logarithmic(true))
                    .on_hover_text(
                        "Steps of training per layer, each against a fresh view: half \
                         from all around and above, half from closer in, and the \
                         capture's cameras besides. A few are held out to measure the \
                         result.",
                    )
            },
        );
        value_line(
            ui,
            "View size",
            (&mut settings.view_size, &d.view_size),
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
