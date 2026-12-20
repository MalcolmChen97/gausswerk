//! A command panel: keeps a random share of the selected splats selected,
//! e.g. to delete those and thin out an area that has far more splats than
//! it needs.
//!
//! A panel draws itself with egui every frame it's shown and gets an
//! [`EditorContext`]: the document (read-only) and ways to ask the app for
//! things. Edits are [`gw_plugin_api::gw_core::Edit`]s, which land in the
//! undo history like every built-in edit.
//!
//! Picking the splats takes a pass over every selected one, so it runs as a
//! background job (`ctx.run_job`), as the built-in commands' heavy work does:
//! the job reads a snapshot of the document, reports its progress (which the
//! app shows with Cancel in the panel's header) and returns the edit, which
//! the app makes once it ends. A [`PanelJob`] follows it and keeps how it
//! ended, shown as the result line.
//!
//! Its settings are value lines ([`value_line`]), as the built-in
//! commands' are: a label, the field, and ↺ while the value isn't the
//! panel's `Default`, which sets it back.

use gw_plugin_api::gw_core::{Edit, SelectionMode, Snapshot, Splats};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{
    Cancelled, CommandAction, EditorContext, JobOutput, Panel, PanelAbout, PanelKind, Progress,
    Role, egui, icons, serde_json,
};
use gw_plugin_kit::widgets::{PanelJob, format_count, value_line};

/// The panel's settings, remembered between sessions (see
/// `save_settings`). serde comes through the plugin API, so `crate` tells
/// its derives where to find it; `default` fills in fields missing from
/// settings saved by an older version.
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
pub struct ThinOutPanel {
    /// The share of the selection to keep, 0–1.
    keep: f32,
    /// Picks which splats are kept: the same seed keeps the same ones.
    seed: u32,
    /// The job thinning out, and how the last one ended. Not a setting.
    #[serde(skip)]
    job: PanelJob,
}

impl Default for ThinOutPanel {
    fn default() -> Self {
        Self {
            keep: 0.5,
            seed: 1,
            job: PanelJob::default(),
        }
    }
}

impl Panel for ThinOutPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            // Set up and run now and then: a command, whose button is on the
            // commands rail in Clean up, beside Decimate, and which opens in the
            // command panel over the viewport.
            kind: PanelKind::Command(Role::CleanUp),
            icon: icons::MAGIC_WAND,
            ..PanelAbout::new("Thin Out")
        }
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(saved) = serde_json::from_str::<Self>(saved) {
            // Settings files can be edited by hand: keep what makes sense.
            if saved.keep.is_finite() {
                self.keep = saved.keep.clamp(0.01, 0.99);
            }
            self.seed = saved.seed;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        // Follows the job, every frame the panel is open.
        self.job.poll();
        let d = Self::default();
        value_line(
            ui,
            "Keep",
            (&mut self.keep, &d.keep),
            &format!("{} %", d.keep * 100.0),
            |ui, keep| {
                // Stored as a share, shown as a percentage.
                let mut percent = *keep * 100.0;
                let response = ui
                    .add(egui::Slider::new(&mut percent, 1.0..=99.0).suffix(" %"))
                    .on_hover_text("The share of the selected splats kept selected.");
                if response.changed() {
                    *keep = percent / 100.0;
                }
                response
            },
        );
        value_line(
            ui,
            "Seed",
            (&mut self.seed, &d.seed),
            &d.seed.to_string(),
            |ui, seed| {
                let field = ui.add(egui::DragValue::new(seed)).on_hover_text(
                    "Picks which splats are kept: the same seed keeps the same ones.",
                );
                let mut new = ui
                    .button(icons::DICE_FIVE)
                    .on_hover_text("A new seed, which keeps other splats.");
                if new.clicked() {
                    *seed = seed.wrapping_add(1);
                    new.mark_changed();
                }
                // One response for the line: changed if either changed it.
                field | new
            },
        );
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        // Edits wait while a selection is being read back from the GPU or a
        // background job runs (the app would drop them), this one's too.
        let why_not = ctx
            .why_no_edit()
            .or((ctx.target().selected == 0).then(|| "Select some splats first.".into()));
        Some(CommandAction {
            hint: "Keeps a random share of the selected splats selected and deselects the \
                   rest: delete what's left selected to thin out the area."
                .into(),
            why_not,
            outcome: self.job.status.clone(),
            ..CommandAction::new("Thin out selection")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        // The job owns what it uses (`move`): a snapshot of the document,
        // which copies nothing and stays as it is now, and copies of the
        // settings, which can change while it runs.
        let doc = ctx.document().snapshot();
        let (keep, seed) = (self.keep, self.seed);
        let selected = ctx.target().selected;
        let handle = ctx.run_job("Thin Out", move |progress| {
            // `?` ends the job if it's cancelled.
            let Some(edit) = thin_out(&doc, keep, seed, progress)? else {
                return Ok(JobOutput {
                    message: "Nothing to deselect.".into(),
                    ..Default::default()
                });
            };
            Ok(JobOutput {
                message: format!(
                    "Kept about {:.0} % of {} splats.",
                    keep * 100.0,
                    format_count(selected)
                ),
                ..JobOutput::edit("Thin Out Selection", edit)
            })
        });
        self.job.start(handle);
    }
}

/// The edit that keeps about `keep` (0–1) of the selected splats selected,
/// chosen by `seed`: it deselects the others. `None` if it would change
/// nothing; `Err` once `progress` is cancelled.
pub fn thin_out(
    doc: &Snapshot,
    keep: f32,
    seed: u32,
    progress: &Progress,
) -> Result<Option<Edit>, Cancelled> {
    /// Splats between progress reports: often enough for the bar to move
    /// and Cancel to stop it soon, rarely enough to cost nothing.
    const CHUNK: usize = 1 << 18;
    let threshold = (f64::from(keep.clamp(0.0, 1.0)) * f64::from(u32::MAX)) as u32;
    let selected = doc.selected_indices();
    let mut dropped = Vec::new();
    for (k, chunk) in selected.chunks(CHUNK).enumerate() {
        progress.set((k * CHUNK) as f32 / selected.len() as f32)?;
        let mixed = |i: u32| hash(i ^ seed.wrapping_mul(0x9e37_79b9));
        dropped.extend(chunk.iter().copied().filter(|&i| mixed(i) > threshold));
    }
    Ok((!dropped.is_empty()).then_some(Edit::Select {
        splats: Splats::Indices(dropped),
        mode: SelectionMode::Subtract,
    }))
}

/// A well-mixed 32-bit hash ("lowbias32", public domain), so the kept
/// splats are spread evenly rather than in runs.
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::{Document, History, Named, SplatCloud};

    use super::*;

    fn document(n: usize) -> Document {
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            cloud.positions.push([i as f32, 0.0, 0.0]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        Document::new(cloud, "test")
    }

    fn selected(doc: &Document) -> usize {
        doc.states().iter().filter(|s| s.is_selected()).count()
    }

    #[test]
    fn keeps_about_the_share_asked_for_and_undoes() {
        let mut doc = document(10_000);
        let mut history = History::default();
        let all = Edit::Select {
            splats: Splats::All,
            mode: SelectionMode::Set,
        };
        let all = Named::new("Select All", all, &doc);
        assert_eq!(history.apply(&mut doc, all), Ok(true));

        let edit = thin_out(&doc, 0.25, 7, &Progress::default())
            .unwrap()
            .unwrap();
        let named = Named::new("Thin Out Selection", edit, &doc);
        assert_eq!(history.apply(&mut doc, named), Ok(true));
        let kept = selected(&doc);
        assert!((2_300..2_700).contains(&kept), "kept {kept}");

        history.undo(&mut doc);
        assert_eq!(selected(&doc), 10_000);
    }

    #[test]
    fn unselected_splats_stay_unselected() {
        let doc = document(100);
        assert_eq!(thin_out(&doc, 0.5, 1, &Progress::default()), Ok(None));
    }

    #[test]
    fn a_cancelled_job_stops() {
        let mut doc = document(100);
        let all = Edit::Select {
            splats: Splats::All,
            mode: SelectionMode::Set,
        };
        let all = Named::new("Select All", all, &doc);
        History::default().apply(&mut doc, all).unwrap();
        let progress = Progress::default();
        progress.cancel();
        assert!(thin_out(&doc, 0.5, 1, &progress).is_err());
    }
}
