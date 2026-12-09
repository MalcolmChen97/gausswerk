//! A command panel: keeps a random share of the selected splats selected,
//! e.g. to delete those and thin out an area that has far more splats than
//! it needs.
//!
//! A panel draws itself with egui every frame it's shown and gets an
//! [`EditorContext`]: the document (read-only) and ways to ask the app for
//! things. Edits are [`gw_plugin_api::gw_core::Edit`]s handed over with `ctx.edit`, so
//! they land in the undo history like every built-in edit.
//!
//! Its settings are value lines ([`value_line`]), as the built-in
//! commands' are: a label, the field, and ↺ while the value isn't the
//! panel's `Default`, which sets it back.

use gw_plugin_api::egui;
use gw_plugin_api::gw_core::{Document, Edit, SelectionMode, Splats};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{CommandAction, EditorContext, Panel, PanelKind, Role, icons, serde_json};
use gw_plugin_kit::widgets::value_line;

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
}

impl Default for ThinOutPanel {
    fn default() -> Self {
        Self { keep: 0.5, seed: 1 }
    }
}

impl Panel for ThinOutPanel {
    fn title(&self) -> &str {
        "Thin Out"
    }

    fn icon(&self) -> &str {
        icons::MAGIC_WAND
    }

    /// Set up and run now and then: a command (Clean up ▸ Thin Out…) opened
    /// in place of the sections, rather than a page of its own.
    /// On the rail with the operations that clean splats up (Decimate).
    fn kind(&self) -> PanelKind {
        PanelKind::Command(Role::CleanUp)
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
        // background job runs (the app would drop them).
        let why_not = ctx
            .why_no_edit()
            .or((ctx.target().selected == 0).then(|| "Select some splats first.".into()));
        Some(CommandAction {
            hint: "Keeps a random share of the selected splats selected and deselects the \
                   rest: delete what's left selected to thin out the area."
                .into(),
            why_not,
            ..CommandAction::new("Thin out selection")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(edit) = thin_out(ctx.document(), self.keep, self.seed) {
            ctx.edit("Thin Out Selection", edit);
        }
    }
}

/// The edit that keeps about `keep` (0–1) of the selected splats selected,
/// chosen by `seed`: it deselects the others. `None` if it would change
/// nothing.
pub fn thin_out(doc: &Document, keep: f32, seed: u32) -> Option<Edit> {
    let threshold = (f64::from(keep.clamp(0.0, 1.0)) * f64::from(u32::MAX)) as u32;
    let dropped: Vec<u32> = doc
        .selected_indices()
        .into_iter()
        .filter(|&i| hash(i ^ seed.wrapping_mul(0x9e37_79b9)) > threshold)
        .collect();
    (!dropped.is_empty()).then_some(Edit::Select {
        splats: Splats::Indices(dropped),
        mode: SelectionMode::Subtract,
    })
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
    use super::*;
    use gw_plugin_api::gw_core::{History, Named, SplatCloud};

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

        let edit = thin_out(&doc, 0.25, 7).unwrap();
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
        assert!(thin_out(&doc, 0.5, 1).is_none());
    }
}
