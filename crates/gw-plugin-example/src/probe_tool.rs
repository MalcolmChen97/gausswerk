//! A viewport tool: shows the coordinates of the surface under the cursor,
//! and pins clicked points so their coordinates stay on screen.
//!
//! A tool owns the left mouse button while it is active (the camera keeps the
//! other buttons). Each frame the app calls [`Tool::update`] with a
//! [`ToolContext`]: the document, the viewport's input and a painter to draw
//! on. A tool never changes the document itself; it asks the app through the
//! context (`ctx.execute(command)`, `ctx.select(step)`, ...), which keeps every
//! edit undoable.

use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::overlay::{label, to_screen};
use gw_plugin_api::{SurfacePicker, Tool, ToolContext, ToolGroup, icons};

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

    fn hint(&self) -> Option<String> {
        Some(
            "Hover: the surface point's coordinates · Click: pin them · Esc: clear the pins".into(),
        )
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some((point, _modifiers)) = self.picker.update(ctx) {
            self.pins.push(point);
        }
        let rect = ctx.response.rect;
        let above = egui::vec2(0.0, -18.0);
        for pin in &self.pins {
            if let Some(pos) = to_screen(&ctx.view, rect, *pin) {
                ctx.painter.circle_filled(pos, 4.0, PIN);
                label(ctx, pos + above, &coordinates(*pin));
            }
        }
        if let Some(hover) = self.picker.hover()
            && let Some(pos) = to_screen(&ctx.view, rect, hover)
        {
            label(ctx, pos + above, &coordinates(hover));
        }
        self.picker.draw(ctx, PIN);
    }

    /// Esc first clears the pins; with none left, the app leaves the tool.
    fn cancel(&mut self) -> bool {
        !std::mem::take(&mut self.pins).is_empty()
    }

    fn deactivate(&mut self) {
        self.picker.reset();
    }
}

fn coordinates(p: Vec3) -> String {
    format!("{:.3}, {:.3}, {:.3}", p.x, p.y, p.z)
}
