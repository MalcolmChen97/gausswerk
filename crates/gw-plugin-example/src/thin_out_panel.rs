//! A command panel: keeps a random share of the selected splats selected,
//! e.g. to delete those and thin out an area that has far more splats than
//! it needs.
//!
//! A panel draws itself with egui every frame it's shown and gets an
//! [`EditorContext`]: the document (read-only) and ways to ask the app for
//! things. Edits are [`gw_core::Edit`]s handed over with `ctx.edit`, so
//! they land in the undo history like every built-in edit.

use gw_plugin_api::egui;
use gw_plugin_api::gw_core::{Document, Edit, SelectionMode, Splats};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{DialogAction, EditorContext, Panel, Role, icons, serde_json};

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

    /// Listed with the operations that process splats (Decimate) in the
    /// Splats menu.
    fn role(&self) -> Role {
        Role::CleanUp
    }

    fn icon(&self) -> &str {
        icons::MAGIC_WAND
    }

    /// Set up and run now and then: a command (Splats → Thin Out…) opened
    /// in place of the sections, rather than a page of its own.
    fn is_dialog(&self) -> bool {
        true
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
        ui.label(
            "Keeps a random share of the selected splats selected and deselects \
             the rest. Delete what's left selected to thin out the area.",
        );
        let mut percent = self.keep * 100.0;
        if ui
            .add(
                egui::Slider::new(&mut percent, 1.0..=99.0)
                    .suffix(" %")
                    .text("Keep selected"),
            )
            .changed()
        {
            self.keep = percent / 100.0;
        }
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.seed).prefix("Seed "));
            if ui.button("New seed").clicked() {
                self.seed = self.seed.wrapping_add(1);
            }
        });
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<DialogAction> {
        // Edits wait while a selection is being read back from the GPU or a
        // background job runs (the app would drop them).
        let why_not = ctx
            .why_no_edit()
            .or((ctx.target().selected == 0).then(|| "Select some splats first.".into()));
        Some(DialogAction {
            why_not,
            ..DialogAction::new("Thin out selection")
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
