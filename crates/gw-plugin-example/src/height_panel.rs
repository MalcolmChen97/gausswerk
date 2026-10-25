//! A panel with a GPU rule: selects (or counts) the splats above a height,
//! with a few lines of WGSL run on every splat.
//!
//! A [`ShaderFilter`] is WGSL defining `fn keep(i: u32) -> bool`, given
//! helpers for splat `i` (`splat_position(i)`, `splat_color(i)`,
//! `splat_opacity(i)`, ...) and up to 16 `vec4` parameters (`param(k)`); see
//! `docs/plugins.md`. `ctx.select_by_filter` selects what it keeps, as one
//! undoable edit; `ctx.run_filter` hands back what it keeps without
//! selecting, a few frames later. A shader that doesn't compile keeps
//! nothing, and the status bar says why.

use std::sync::Arc;

use gw_plugin_api::egui;
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::{SelectionMode, ShaderFilter};
use gw_plugin_api::{EditorContext, HitsHandle, Panel, PanelCategory, widgets};

/// Keeps splats higher than param 0's `w` along its `xyz` (the scene's up).
const ABOVE: &str = "
fn keep(i: u32) -> bool {
    let up = param(0u);
    return dot(splat_position(i), up.xyz) > up.w;
}
";

pub struct HeightPanel {
    /// World units along the scene's up axis.
    height: f32,
    /// The shader, shared by every filter made from it (an `Arc`), so the
    /// app compiles it once.
    source: Arc<str>,
    /// A count on its way back from the GPU, and the last one.
    counting: Option<HitsHandle>,
    counted: Option<usize>,
}

impl Default for HeightPanel {
    fn default() -> Self {
        Self {
            height: 0.0,
            source: ABOVE.into(),
            counting: None,
            counted: None,
        }
    }
}

impl HeightPanel {
    fn filter(&self, ctx: &EditorContext<'_>) -> ShaderFilter {
        // The camera's up frame turns +Y to the scene's up axis.
        let up = ctx.camera.up_frame * Vec3::Y;
        ShaderFilter {
            source: Arc::clone(&self.source),
            params: vec![up.extend(self.height).to_array()],
        }
    }
}

impl Panel for HeightPanel {
    fn title(&self) -> &str {
        "Height Filter"
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Edit
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(hits) = self.counting.as_ref().and_then(HitsHandle::take) {
            self.counted = Some(hits.iter().map(|w| w.count_ones() as usize).sum());
            self.counting = None;
        }
        ui.label("Splats above a height, along the scene's up axis (a filter run on the GPU).");
        ui.horizontal(|ui| {
            ui.label("Height");
            ui.add(egui::DragValue::new(&mut self.height).speed(0.01));
        });
        let idle = !ctx.selection_busy && ctx.can_edit;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(idle, egui::Button::new("Select above"))
                .clicked()
            {
                let filter = self.filter(ctx);
                ctx.select_by_filter(filter, SelectionMode::Set, "Select Above Height");
            }
            if ui
                .add_enabled(
                    idle && self.counting.is_none(),
                    egui::Button::new("Count above"),
                )
                .clicked()
            {
                let filter = self.filter(ctx);
                self.counting = Some(ctx.run_filter(filter));
            }
        });
        if let Some(n) = self.counted {
            ui.label(format!("{} splats above", widgets::format_count(n)));
        }
    }
}
