//! A viewport tool: shows the coordinates of the surface under the cursor,
//! and pins clicked points so their coordinates stay on screen, also after
//! switching to another tool ([`Tool::viewport_overlay`]).
//!
//! A tool owns the left mouse button while it is active (the camera keeps the
//! other buttons). Each frame the app calls [`Tool::update`] with a
//! [`ToolContext`]: the document, the viewport's input and a painter to draw
//! on. A tool never changes the document itself; it asks the app through the
//! context (`ctx.edit(name, edit)`, `ctx.select(step)`, ...), which keeps
//! every edit undoable.

use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::{
    Answer, EditorContext, OverlayContext, RequestId, Tool, ToolContext, ToolGroup, ToolKey,
    ViewInfo, icons,
};
use gw_plugin_kit::SurfacePicker;
use gw_plugin_kit::overlay::{label, to_screen};

const PIN: Color32 = Color32::from_rgb(120, 220, 255);

#[derive(Default)]
pub struct ProbeTool {
    /// Finds the surface point under the cursor (a GPU pick a few frames
    /// behind the cursor) and turns clicks into points.
    picker: SurfacePicker,
    /// Clicked points, in world space.
    pins: Vec<Vec3>,
}

impl Tool for ProbeTool {
    fn name(&self) -> &str {
        "Probe"
    }

    fn icon(&self) -> &str {
        icons::CROSSHAIR
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Other
    }

    fn description(&self) -> Option<&str> {
        Some("Shows the coordinates of the surface under the cursor.")
    }

    fn hint(&self) -> Option<String> {
        Some("Hover: the surface point's coordinates · Click: pin them".into())
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::new(egui::Key::Escape, "clear the pins")]
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some((point, _modifiers)) = self.picker.update(ctx) {
            self.pins.push(point);
        }
        let rect = ctx.response().rect;
        self.draw_pins(ctx.painter(), &ctx.view(), rect);
        if let Some(hover) = self.picker.hover()
            && let Some(pos) = to_screen(&ctx.view(), rect, hover)
        {
            label(ctx.painter(), pos + ABOVE, &coordinates(hover));
        }
        self.picker.draw(ctx, PIN);
    }

    /// The pins stay on screen while another tool is active.
    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        self.draw_pins(ctx.painter(), &ctx.view(), ctx.rect());
    }

    /// Esc first clears the pins; with none left, the app leaves the tool.
    fn cancel(&mut self) -> bool {
        !std::mem::take(&mut self.pins).is_empty()
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        // The picker's answers: it shows them on the next frame.
        self.picker.answered(id, &answer);
    }

    fn deactivate(&mut self) {
        self.picker.reset();
    }
}

/// Where labels go: just above their point.
const ABOVE: egui::Vec2 = egui::vec2(0.0, -18.0);

impl ProbeTool {
    fn draw_pins(&self, painter: &egui::Painter, view: &ViewInfo, rect: egui::Rect) {
        for pin in &self.pins {
            if let Some(pos) = to_screen(view, rect, *pin) {
                painter.circle_filled(pos, 4.0, PIN);
                label(painter, pos + ABOVE, &coordinates(*pin));
            }
        }
    }
}

fn coordinates(p: Vec3) -> String {
    format!("{:.3}, {:.3}, {:.3}", p.x, p.y, p.z)
}
