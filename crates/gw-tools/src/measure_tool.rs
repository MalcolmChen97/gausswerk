//! Measuring distances on the surface, and giving the scene its real-world
//! scale from one (Set length). See `docs/design/scene-setup.md`.

use glam::{Mat4, Vec3};
use gw_core::scene_setup::{SceneMove, SetLength, set_length};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::{PickHandle, Tool, ToolContext, icons, widgets};

use crate::overlay::to_screen;

const LINE: Color32 = Color32::from_rgb(255, 210, 60);
const LABEL_BG: Color32 = Color32::from_black_alpha(170);

/// Click two points to measure between them; Shift+click goes on to a
/// chain of segments. Set length scales the scene so the measurement is as
/// long as typed.
pub struct MeasureTool {
    /// The measured points, in world space.
    points: Vec<Vec3>,
    /// The surface under the cursor, and the pick finding it now.
    hover: Option<Vec3>,
    hover_pick: Option<PickHandle>,
    /// Where the cursor was, and the camera's view, at the last hover pick.
    hover_at: Option<(Pos2, Mat4)>,
    /// A click's pick, and whether it extends the chain (Shift).
    click_pick: Option<(PickHandle, bool)>,
    /// The last click hit nothing solid.
    missed: bool,
    /// The real length typed in for Set length, in meters.
    meters: f32,
    /// Set length only records the scale; nothing moves.
    units_only: bool,
    /// Set length was pressed (in `options_ui`, which can't edit): done in
    /// the next `update`.
    apply: bool,
    /// What Set length did.
    note: Option<String>,
}

impl Default for MeasureTool {
    fn default() -> Self {
        Self {
            points: Vec::new(),
            hover: None,
            hover_pick: None,
            hover_at: None,
            click_pick: None,
            missed: false,
            meters: 1.0,
            units_only: false,
            apply: false,
            note: None,
        }
    }
}

impl MeasureTool {
    /// The measured length: the chain's total, in world units.
    fn length(&self) -> f32 {
        self.points.windows(2).map(|w| w[0].distance(w[1])).sum()
    }

    /// Gives the scene its scale from the measurement (Set length).
    fn set_length(&mut self, ctx: &mut ToolContext<'_>) {
        if self.points.len() < 2 {
            return;
        }
        let center = self.points.iter().sum::<Vec3>() / self.points.len() as f32;
        let how = if self.units_only {
            SetLength::UnitsOnly
        } else {
            SetLength::Rescale
        };
        let Some((edit, factor)) =
            set_length(ctx.document, self.length(), self.meters, center, how)
        else {
            self.note = Some("Can't scale by that much".into());
            return;
        };
        ctx.execute(edit);
        // The measurement moves with the scene.
        let scene_move = SceneMove::scale_about(center, factor);
        for p in &mut self.points {
            *p = scene_move.point(*p);
        }
        // The scene moved under the cursor.
        self.hover = None;
        self.hover_at = None;
        self.note = Some(match how {
            SetLength::Rescale => format!("Scaled the scene by {factor:.4}"),
            SetLength::UnitsOnly => "Scale recorded; nothing moved".into(),
        });
    }

    /// Starts or reads back the pick under the cursor, so the tool shows
    /// where a click would land. One at a time, each asked once the last has
    /// answered: the app runs one pick at a time and a newer request replaces
    /// a waiting one, which then never answers, so asking on every move would
    /// get no answers until the cursor stops. Also waits while a click's pick
    /// is out, so as not to replace it.
    fn track_hover(&mut self, ctx: &mut ToolContext<'_>, pointer: Option<Pos2>) {
        if let Some(handle) = &self.hover_pick
            && let Some(point) = handle.result()
        {
            self.hover = point;
            self.hover_pick = None;
        }
        let Some(pos) = pointer.filter(|p| ctx.response.rect.contains(*p)) else {
            self.hover = None;
            self.hover_at = None;
            return;
        };
        // Picked again only when the cursor or the camera moves.
        let view = ctx.view.view;
        let stale = self
            .hover_at
            .is_none_or(|(at, v)| at.distance(pos) > 0.5 || v != view);
        if self.click_pick.is_none() && self.hover_pick.is_none() && stale {
            let px = ctx.to_viewport_px(pos);
            self.hover_pick = Some(ctx.pick(px));
            self.hover_at = Some((pos, view));
        }
    }

    fn draw(&self, ctx: &ToolContext<'_>, pointer: Option<Pos2>, chaining: bool) {
        let screen = |p: Vec3| to_screen(&ctx.view, ctx.response.rect, p);
        let units = ctx.document.units_per_meter;
        for w in self.points.windows(2) {
            if let (Some(a), Some(b)) = (screen(w[0]), screen(w[1])) {
                ctx.painter.line_segment([a, b], Stroke::new(2.0, LINE));
                label(
                    ctx,
                    a.lerp(b, 0.5),
                    &format_length(w[0].distance(w[1]), units),
                );
            }
        }
        for p in self.points.iter().filter_map(|p| screen(*p)) {
            ctx.painter.circle_filled(p, 4.0, LINE);
        }
        // The segment a click would add.
        let open = self.points.len() == 1 || (chaining && !self.points.is_empty());
        if let (true, Some(last), Some(hover)) = (open, self.points.last(), self.hover)
            && let (Some(a), Some(b)) = (screen(*last), screen(hover))
        {
            ctx.painter
                .line_segment([a, b], Stroke::new(1.5, LINE.gamma_multiply(0.6)));
            label(
                ctx,
                a.lerp(b, 0.5),
                &format_length(last.distance(hover), units),
            );
        }
        if self.points.len() > 2
            && let Some(end) = self.points.last().and_then(|p| screen(*p))
        {
            let total = format!("Total {}", format_length(self.length(), units));
            label(ctx, end + egui::vec2(0.0, -18.0), &total);
        }
        if let Some(dot) = self.hover.and_then(screen) {
            ctx.painter.circle_stroke(dot, 5.0, Stroke::new(1.5, LINE));
        }
        if self.missed
            && let Some(pos) = pointer
        {
            label(ctx, pos + egui::vec2(0.0, 20.0), "Nothing solid there");
        }
    }
}

/// `text` on a dark backing at `pos`.
fn label(ctx: &ToolContext<'_>, pos: Pos2, text: &str) {
    let galley = ctx.painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
    let rect = egui::Align2::CENTER_CENTER.anchor_size(pos, galley.size());
    ctx.painter.rect_filled(rect.expand(3.0), 3.0, LABEL_BG);
    ctx.painter.galley(rect.min, galley, Color32::WHITE);
}

/// A length in world units, in meters (or centimeters) when the scene's
/// scale is known.
fn format_length(length: f32, units_per_meter: Option<f32>) -> String {
    match units_per_meter {
        Some(u) => {
            let meters = length / u;
            if meters < 1.0 {
                format!("{:.1} cm", meters * 100.0)
            } else {
                format!("{meters:.3} m")
            }
        }
        None => format!("{length:.4} units"),
    }
}

impl Tool for MeasureTool {
    fn name(&self) -> &str {
        "Measure"
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::U)
    }

    fn icon(&self) -> &str {
        icons::RULER
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Click two points to measure · Shift+click: chain · Set length scales the scene · \
             Esc: clear"
                .into(),
        )
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        let measured = self.points.len() >= 2;
        ui.add(
            egui::DragValue::new(&mut self.meters)
                .range(1e-4..=1e5)
                .speed(0.01)
                .max_decimals(4)
                .prefix("Real length ")
                .suffix(" m"),
        )
        .on_hover_text("How long the measurement really is");
        if ui
            .add_enabled(measured, egui::Button::new("Set length"))
            .on_hover_text("Scale the scene so the measurement is as long as typed")
            .on_disabled_hover_text("Measure something first")
            .clicked()
        {
            self.apply = true;
        }
        if let Some(note) = &self.note {
            ui.label(egui::RichText::new(note).small().weak());
        }
        widgets::more_options(ui, |ui| {
            ui.checkbox(&mut self.units_only, "Units only")
                .on_hover_text(
                    "Set length records the scene's units per meter without scaling it, \
                     to keep its coordinates (e.g. to stay aligned with another model)",
                );
        });
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, modifiers) = ctx.ui.input(|i| (i.pointer.latest_pos(), i.modifiers));
        if std::mem::take(&mut self.apply) {
            self.set_length(ctx);
        }

        // A click's point came back.
        if let Some((handle, extend)) = &self.click_pick
            && let Some(point) = handle.result()
        {
            self.missed = point.is_none();
            if let Some(point) = point {
                if !extend && self.points.len() >= 2 {
                    self.points.clear();
                }
                self.points.push(point);
                self.note = None;
            }
            self.click_pick = None;
        }

        if ctx.response.clicked()
            && !modifiers.alt
            && self.click_pick.is_none()
            && let Some(pos) = ctx.response.interact_pointer_pos()
        {
            let px = ctx.to_viewport_px(pos);
            let handle = ctx.pick(px);
            self.click_pick = Some((handle, modifiers.shift));
            self.hover_pick = None;
            self.hover_at = None;
        } else {
            self.track_hover(ctx, pointer);
        }
        self.draw(ctx, pointer, modifiers.shift);
    }

    fn deactivate(&mut self) {
        self.hover = None;
        self.hover_pick = None;
        self.hover_at = None;
        self.click_pick = None;
        self.missed = false;
    }

    fn cancel(&mut self) -> bool {
        let had = !self.points.is_empty();
        self.points.clear();
        self.missed = false;
        self.note = None;
        had
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_show_in_meters_once_the_scale_is_known() {
        assert_eq!(format_length(2.5, None), "2.5000 units");
        assert_eq!(format_length(5.0, Some(2.0)), "2.500 m");
        assert_eq!(format_length(0.5, Some(2.0)), "25.0 cm");
    }
}
