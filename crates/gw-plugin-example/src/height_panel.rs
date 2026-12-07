//! A panel with a GPU rule: selects (or counts) the splats above a height,
//! with a few lines of WGSL run on every splat.
//!
//! A [`ShaderFilter`] is WGSL defining `fn keep(i: u32) -> bool`, given
//! helpers for splat `i` (`splat_position(i)`, `splat_color(i)`,
//! `splat_opacity(i)`, ...) and up to 16 `vec4` parameters (`param(k)`); see
//! `docs/plugins.md`. `ctx.select_by_filter` selects what it keeps, as one
//! undoable edit; asked for with `ctx.ask(id, Request::Hits(filter))`, what
//! it keeps comes to [`Panel::answered`] a few frames later, unselected. A shader that doesn't compile keeps
//! nothing, and a notice says why.
//!
//! "Measure heights" works out a number per splat instead: a
//! [`ShaderValues`] defines `fn value(i: u32) -> f32` with the same helpers,
//! and `ctx.ask(id, Request::Values(shader))` brings a value per splat to
//! `answered` a few frames later
//! (NaN for splats that are hidden, locked or deleted), here summed up as
//! the lowest, median and highest height.
//!
//! "Color by height" draws them: a [`ShaderColors`] defines
//! `fn color(i: u32) -> vec4<f32>`, again with the same helpers, and
//! `ctx.set_splat_colors` draws every splat with it while the panel is open
//! (here a blue to red ramp over the heights measured).
//!
//! "Show the plane" draws the height in the 3D scene, in
//! [`Panel::viewport_overlay`] while the dialog is open
//! ([`OverlayContext::is_open`]): a see-through square with
//! `ctx.scene().mesh` and an outline with `ctx.scene().line_strip`. Unlike the
//! 2D painter's shapes, these are depth tested: the opaque outline hides
//! the splats behind it, and meshes in front hide both.
//!
//! Its settings are value lines, as the built-in commands' are:
//! [`widgets::value_line`] and [`widgets::checkbox_line`] show ↺ while a
//! setting isn't the panel's `Default`, and [`widgets::labeled_line`] lines
//! up what has no default (the buttons, the heights measured).

use std::sync::Arc;

use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::glam::{Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::bounds::robust_bounds;
use gw_plugin_api::gw_core::{SelectionMode, ShaderColors, ShaderFilter, ShaderValues};
use gw_plugin_api::overlay::GeometryMesh;
use gw_plugin_api::{
    Answer, CommandAction, EditorContext, OverlayContext, Panel, PanelKind, Request, RequestId,
    Role, icons,
};
use gw_plugin_kit::widgets;

/// Keeps splats higher than param 0's `w` along its `xyz` (the scene's up).
const ABOVE: &str = "
fn keep(i: u32) -> bool {
    let up = param(0u);
    return dot(splat_position(i), up.xyz) > up.w;
}
";

/// Each splat's height along param 0's `xyz`.
const HEIGHT: &str = "
fn value(i: u32) -> f32 {
    return dot(splat_position(i), param(0u).xyz);
}
";

/// Blue (lowest) through green to red (highest), by the height along
/// param 0's `xyz`; param 1 is the lowest and highest (`x`, `y`).
const RAMP: &str = "
fn color(i: u32) -> vec4<f32> {
    let range = param(1u);
    let height = dot(splat_position(i), param(0u).xyz);
    let t = clamp((height - range.x) / max(range.y - range.x, 1e-6), 0.0, 1.0);
    return vec4<f32>(t, 1.0 - abs(2.0 * t - 1.0), 1.0 - t, 1.0);
}
";

pub struct HeightPanel {
    /// World units along the scene's up axis.
    height: f32,
    /// The shader, shared by every filter made from it (an `Arc`), so the
    /// app compiles it once.
    source: Arc<str>,
    /// The count asked of the GPU, and the last one.
    counting: Option<RequestId>,
    counted: Option<usize>,
    /// The values shader, shared like `source`.
    heights: Arc<str>,
    /// The heights asked of the GPU, and what was made of the last ones
    /// (or why they couldn't be measured).
    measuring: Option<RequestId>,
    measured: Option<Result<String, String>>,
    /// The lowest and highest heights measured, which the ramp spans.
    extremes: Option<(f32, f32)>,
    /// The colors shader, shared like `source`.
    ramp: Arc<str>,
    /// "Color by height" is ticked.
    colored: bool,
    /// "Show the plane" is ticked.
    show_plane: bool,
    /// The square drawn for the plane: 2 across, on Y = 0. Kept, so it's
    /// uploaded to the GPU once.
    square: Arc<GeometryMesh>,
    /// Where the plane goes: the scene's up axis, and the splats' center
    /// and radius, for the document revision they were found for.
    plane: Option<PlaneFrame>,
}

#[derive(Clone, Copy)]
struct PlaneFrame {
    up: Vec3,
    center: Vec3,
    radius: f32,
    revision: u64,
}

/// The plane's color.
const AMBER: Color32 = Color32::from_rgb(255, 190, 40);

impl Default for HeightPanel {
    fn default() -> Self {
        Self {
            height: 0.0,
            source: ABOVE.into(),
            counting: None,
            counted: None,
            heights: HEIGHT.into(),
            measuring: None,
            measured: None,
            extremes: None,
            ramp: RAMP.into(),
            colored: false,
            show_plane: false,
            square: GeometryMesh::new(
                vec![
                    Vec3::new(-1.0, 0.0, -1.0),
                    Vec3::new(1.0, 0.0, -1.0),
                    Vec3::new(1.0, 0.0, 1.0),
                    Vec3::new(-1.0, 0.0, 1.0),
                ],
                vec![0, 1, 2, 0, 2, 3],
            ),
            plane: None,
        }
    }
}

impl HeightPanel {
    fn filter(&self, ctx: &EditorContext<'_>) -> ShaderFilter {
        // The camera's up frame turns +Y to the scene's up axis.
        let up = ctx.camera().up_frame * Vec3::Y;
        ShaderFilter {
            source: Arc::clone(&self.source),
            params: vec![up.extend(self.height).to_array()],
        }
    }

    fn heights(&self, ctx: &EditorContext<'_>) -> ShaderValues {
        let up = ctx.camera().up_frame * Vec3::Y;
        ShaderValues {
            source: Arc::clone(&self.heights),
            params: vec![up.extend(0.0).to_array()],
        }
    }

    /// The ramp over the heights measured; before any are, a metre either
    /// side of the panel's height.
    fn colors(&self, ctx: &EditorContext<'_>) -> ShaderColors {
        let up = ctx.camera().up_frame * Vec3::Y;
        let (low, high) = self
            .extremes
            .unwrap_or((self.height - 1.0, self.height + 1.0));
        ShaderColors {
            source: Arc::clone(&self.ramp),
            params: vec![up.extend(0.0).to_array(), [low, high, 0.0, 0.0]],
        }
    }

    /// Draws the splats with the ramp while "Color by height" is ticked.
    /// Colors are shared by all plugins, so it only takes back its own, and
    /// unticks if another's replaced them.
    fn update_colors(&mut self, ctx: &mut EditorContext<'_>) {
        let ours = ctx
            .splat_colors()
            .is_some_and(|c| Arc::ptr_eq(&c.source, &self.ramp));
        if !self.colored {
            if ours {
                ctx.set_splat_colors(None);
            }
            return;
        }
        let wanted = self.colors(ctx);
        if ctx.splat_colors() != Some(&wanted) {
            ctx.set_splat_colors(Some(wanted));
        }
    }
}

impl PlaneFrame {
    /// The plane at `height`, across the splats: the square's placement.
    fn model(&self, height: f32) -> Mat4 {
        let center = self.center + self.up * (height - self.center.dot(self.up));
        let turn = Quat::from_rotation_arc(Vec3::Y, self.up);
        Mat4::from_scale_rotation_translation(Vec3::splat(self.radius), turn, center)
    }
}

/// The lowest and highest of the heights, leaving out NaN.
fn extremes(heights: &[f32]) -> Option<(f32, f32)> {
    let mut known = heights.iter().copied().filter(|h| !h.is_nan());
    let first = known.next()?;
    Some(known.fold((first, first), |(lo, hi), h| (lo.min(h), hi.max(h))))
}

/// "Lowest, median and highest" of the heights, leaving out NaN (splats
/// that weren't asked about).
fn summarize(mut heights: Vec<f32>) -> String {
    heights.retain(|h| !h.is_nan());
    if heights.is_empty() {
        return "No splats to measure".into();
    }
    heights.sort_by(f32::total_cmp);
    let n = heights.len();
    format!(
        "{} splats: lowest {:.3}, median {:.3}, highest {:.3}",
        widgets::format_count(n),
        heights[0],
        heights[n / 2],
        heights[n - 1],
    )
}

impl Panel for HeightPanel {
    fn title(&self) -> &str {
        "Height Filter"
    }

    fn icon(&self) -> &str {
        icons::SLIDERS_HORIZONTAL
    }

    /// A selection operation: a command, on the commands rail in Select.
    fn kind(&self) -> PanelKind {
        PanelKind::Command(Role::Select)
    }

    /// Its main action, which the app draws at the command panel's bottom
    /// (beside Close, with Enter), with the last count as the result line.
    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        Some(CommandAction {
            hint: "Selects the splats above the height.".into(),
            why_not: ctx.why_no_edit(),
            outcome: self
                .counted
                .map(|n| format!("{} splats above", widgets::format_count(n)))
                .unwrap_or_default(),
            ..CommandAction::new("Select above")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        let filter = self.filter(ctx);
        ctx.select_by_filter(filter, SelectionMode::Set, "Select Above Height");
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        if self.counting == Some(id) {
            let hits = answer.into_hits().unwrap_or_default();
            self.counted = Some(hits.iter().map(|w| w.count_ones() as usize).sum());
            self.counting = None;
        } else if self.measuring == Some(id)
            && let Some(answer) = answer.into_values()
        {
            if let Ok(heights) = &answer {
                self.extremes = extremes(heights);
            }
            self.measured = Some(answer.map(summarize));
            self.measuring = None;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        // Someone else's colors replaced ours.
        let others = ctx
            .splat_colors()
            .is_some_and(|c| !Arc::ptr_eq(&c.source, &self.ramp));
        if self.colored && others {
            self.colored = false;
        }
        let d = Self::default();
        let height = widgets::value_line(
            ui,
            "Height",
            (&mut self.height, &d.height),
            &d.height.to_string(),
            |ui, height| {
                ui.add(egui::DragValue::new(height).speed(0.01))
                    .on_hover_text("Along the scene's up axis, in its units.")
            },
        );
        if height.changed() {
            // The count was for the height before.
            self.counted = None;
        }
        // No label: the buttons line up with the fields.
        widgets::labeled_line(ui, "", |ui| {
            ui.horizontal_wrapped(|ui| {
                // Counting changes nothing: the result line shows what
                // Select above would select.
                if ui
                    .add_enabled(
                        ctx.can_edit() && self.counting.is_none(),
                        egui::Button::new("Count above"),
                    )
                    .clicked()
                {
                    let id = RequestId::new();
                    ctx.ask(id, Request::Hits(self.filter(ctx)));
                    self.counting = Some(id);
                }
                // Measuring changes nothing, so it doesn't wait for
                // `can_edit`.
                if ui
                    .add_enabled(
                        self.measuring.is_none(),
                        egui::Button::new("Measure heights"),
                    )
                    .clicked()
                {
                    let id = RequestId::new();
                    ctx.ask(id, Request::Values(self.heights(ctx)));
                    self.measuring = Some(id);
                }
            });
        });
        if let Some(measured) = &self.measured {
            widgets::labeled_line(ui, "Heights", |ui| {
                // Wrapped: a line cuts what's too wide for the column.
                let text = match measured {
                    Ok(summary) => egui::RichText::new(summary),
                    Err(error) => egui::RichText::new(error).color(ui.visuals().error_fg_color),
                };
                ui.add(egui::Label::new(text).wrap())
            });
        }
        widgets::checkbox_line(ui, "Color by height", (&mut self.colored, d.colored));
        self.update_colors(ctx);
        widgets::checkbox_line(ui, "Show the plane", (&mut self.show_plane, d.show_plane));
        // The overlay can't see the camera's up axis, and finding the
        // bounds takes a while on big scenes, so it's worked out here, once
        // per edit.
        let revision = ctx.document().revision();
        let up = ctx.camera().up_frame * Vec3::Y;
        if self.show_plane
            && self
                .plane
                .is_none_or(|p| p.revision != revision || p.up != up)
        {
            self.plane =
                robust_bounds(&ctx.document().splats().positions).map(|(center, radius)| {
                    PlaneFrame {
                        up,
                        center,
                        radius,
                        revision,
                    }
                });
        }
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        // Only while the dialog is open: closed, its settings aren't in view.
        let Some(plane) = self.plane.filter(|_| self.show_plane && ctx.is_open()) else {
            return;
        };
        let model = plane.model(self.height);
        let see_through = Color32::from_rgba_unmultiplied(255, 190, 40, 60);
        ctx.scene().mesh(&self.square, model, see_through);
        let corners = self
            .square
            .positions()
            .iter()
            .map(|&p| model.transform_point3(p));
        let corners: Vec<Vec3> = corners.collect();
        ctx.scene()
            .line_strip(&corners, true, Stroke::new(2.0, AMBER));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_leave_out_splats_not_asked_about() {
        let heights = vec![2.0, f32::NAN, -1.0, 0.5, f32::NAN];
        assert_eq!(
            summarize(heights),
            "3 splats: lowest -1.000, median 0.500, highest 2.000"
        );
        assert_eq!(summarize(vec![f32::NAN]), "No splats to measure");
        assert_eq!(extremes(&[f32::NAN, 2.0, -1.0]), Some((-1.0, 2.0)));
        assert_eq!(extremes(&[f32::NAN]), None);
    }

    #[test]
    fn the_plane_goes_at_the_height_across_the_splats() {
        let plane = PlaneFrame {
            up: Vec3::NEG_Z,
            center: Vec3::new(1.0, 2.0, 3.0),
            radius: 2.0,
            revision: 0,
        };
        let model = plane.model(0.5);
        let corner = model.transform_point3(Vec3::new(1.0, 0.0, 1.0));
        assert!((corner.dot(Vec3::NEG_Z) - 0.5).abs() < 1e-5, "{corner}");
        let middle = model.transform_point3(Vec3::ZERO);
        assert!(
            middle.abs_diff_eq(Vec3::new(1.0, 2.0, -0.5), 1e-5),
            "{middle}"
        );
        assert!(((corner - middle).length() - 2.0 * 2f32.sqrt()).abs() < 1e-4);
    }
}
