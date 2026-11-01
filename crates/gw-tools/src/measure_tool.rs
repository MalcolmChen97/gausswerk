//! Measuring distances on the surface, and giving the scene its real-world
//! scale from one (Set length). See `docs/design/scene-setup.md`.

use glam::Vec3;
use gw_core::scene_setup::{SceneMove, SetLength, set_length};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::{Tool, ToolContext, icons, widgets};

use gw_plugin_api::SurfacePicker;
use gw_plugin_api::overlay::{label, to_screen};

const LINE: Color32 = Color32::from_rgb(255, 210, 60);

/// Click two points to measure between them; Shift+click goes on to a
/// chain of segments. Set length scales the scene so the measurement is as
/// long as typed.
pub struct MeasureTool {
    /// The measured points, in world space.
    points: Vec<Vec3>,
    picker: SurfacePicker,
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
            picker: SurfacePicker::default(),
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
        self.picker.moved();
        self.note = Some(match how {
            SetLength::Rescale => format!("Scaled the scene by {factor:.4}"),
            SetLength::UnitsOnly => "Scale recorded; nothing moved".into(),
        });
    }

    fn draw(&self, ctx: &ToolContext<'_>, chaining: bool) {
        let screen = |p: Vec3| to_screen(&ctx.view, ctx.response.rect, p);
        let units = ctx.document.units_per_meter;
        for w in self.points.windows(2) {
            if let (Some(a), Some(b)) = (screen(w[0]), screen(w[1])) {
                ctx.painter.line_segment([a, b], Stroke::new(2.0, LINE));
                label(
                    ctx.painter,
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
        if let (true, Some(last), Some(hover)) = (open, self.points.last(), self.picker.hover())
            && let (Some(a), Some(b)) = (screen(*last), screen(hover))
        {
            ctx.painter
                .line_segment([a, b], Stroke::new(1.5, LINE.gamma_multiply(0.6)));
            label(
                ctx.painter,
                a.lerp(b, 0.5),
                &format_length(last.distance(hover), units),
            );
        }
        if self.points.len() > 2
            && let Some(end) = self.points.last().and_then(|p| screen(*p))
        {
            let total = format!("Total {}", format_length(self.length(), units));
            label(ctx.painter, end + egui::vec2(0.0, -18.0), &total);
        }
        self.picker.draw(ctx, LINE);
    }
}

/// A length in world units, in meters (or centimeters) when the scene's
/// scale is known.
pub(crate) fn format_length(length: f32, units_per_meter: Option<f32>) -> String {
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

    fn keywords(&self) -> &[&str] {
        &["distance", "ruler", "length", "units", "scale"]
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::U)
    }

    fn icon(&self) -> &str {
        icons::RULER
    }

    fn description(&self) -> Option<&str> {
        Some("Measures distances, and scales the scene to a known length.")
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Click two points to measure · Shift+click: chain · Set length scales the scene · \
             Esc: cancel"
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
        if std::mem::take(&mut self.apply) {
            self.set_length(ctx);
        }
        if let Some((point, keys)) = self.picker.update(ctx) {
            if !keys.shift && self.points.len() >= 2 {
                self.points.clear();
            }
            self.points.push(point);
            self.note = None;
        }
        let chaining = ctx.ui.input(|i| i.modifiers.shift);
        self.draw(ctx, chaining);
    }

    fn deactivate(&mut self) {
        self.picker.reset();
    }

    fn cancel(&mut self) -> bool {
        let had = !self.points.is_empty();
        self.points.clear();
        self.picker.reset();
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
