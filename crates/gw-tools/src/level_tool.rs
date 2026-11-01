//! Levelling the scene from points clicked on the floor (three or more):
//! every layer turns so the plane through them lies square to the up axis.
//! See `docs/design/scene-setup.md`; Level Scene in the Transform panel does
//! the same from a selected patch.

use glam::Vec3;
use gw_core::scene_setup::{SceneMove, SetLayerTransforms, plane_through};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::{Tool, ToolContext, icons};

use gw_plugin_api::SurfacePicker;
use gw_plugin_api::overlay::{label, to_screen};

const LINE: Color32 = Color32::from_rgb(120, 220, 255);

#[derive(Default)]
pub struct LevelTool {
    /// The clicked floor points, in world space.
    points: Vec<Vec3>,
    picker: SurfacePicker,
    /// Also move the scene so the floor is at height 0.
    floor_at_zero: bool,
    /// Level was pressed (in `options_ui`, which can't edit): done in the
    /// next `update`.
    apply: bool,
    /// What the last Level did.
    note: Option<String>,
}

impl LevelTool {
    /// The plane through the points, and how far it is tilted from level
    /// (degrees), once there are enough points.
    fn plane(&self, up: Vec3) -> Option<(Vec3, Vec3, f32)> {
        let (center, normal) = plane_through(&self.points)?;
        let tilt = normal.dot(up).abs().min(1.0).acos().to_degrees();
        Some((center, normal, tilt))
    }

    fn level(&mut self, ctx: &mut ToolContext<'_>) {
        let up = ctx.camera.up_frame * Vec3::Y;
        let Some((center, normal, _)) = self.plane(up) else {
            return;
        };
        let scene_move = SceneMove::level(normal, center, up, self.floor_at_zero);
        let edit = SetLayerTransforms::moving(ctx.document, &scene_move, "Level Scene");
        ctx.execute(edit);
        // Done with them; undo then undoes the levelling, not a point.
        self.points.clear();
        self.picker.moved();
        self.note = Some(format!("Turned by {:.2}°", scene_move.angle_degrees()));
    }

    fn draw(&self, ctx: &ToolContext<'_>, up: Vec3) {
        let screen = |p: Vec3| to_screen(&ctx.view, ctx.response.rect, p);
        let shown: Vec<_> = self.points.iter().filter_map(|p| screen(*p)).collect();
        if shown.len() == self.points.len() && shown.len() >= 2 {
            let mut outline = shown.clone();
            if shown.len() >= 3 {
                outline.push(shown[0]);
            }
            ctx.painter
                .add(egui::Shape::line(outline, Stroke::new(1.5, LINE)));
        }
        for p in &shown {
            ctx.painter.circle_filled(*p, 4.0, LINE);
        }
        if let Some((center, _, tilt)) = self.plane(up)
            && let Some(c) = screen(center)
        {
            label(ctx.painter, c, &format!("Tilted {tilt:.2}°"));
        } else if self.points.len() >= 3
            && let Some(last) = shown.last()
        {
            label(
                ctx.painter,
                *last + egui::vec2(0.0, -18.0),
                "Spread the points out",
            );
        }
        self.picker.draw(ctx, LINE);
    }
}

impl Tool for LevelTool {
    fn name(&self) -> &str {
        "Level"
    }

    fn keywords(&self) -> &[&str] {
        &["floor", "ground", "horizon", "straighten", "up axis"]
    }

    fn icon(&self) -> &str {
        icons::ANGLE
    }

    fn description(&self) -> Option<&str> {
        Some("Turns the scene so the floor is level, from points clicked on it.")
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Click three or more points on the floor, then Level (Enter) · Ctrl+Z: last point · \
             Esc: cancel"
                .into(),
        )
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        let ready = self.points.len() >= 3;
        if ui
            .add_enabled(ready, egui::Button::new("Level"))
            .on_hover_text("Turn every layer so the plane through the points is level")
            .on_disabled_hover_text("Click three or more points on the floor first")
            .clicked()
        {
            self.apply = true;
        }
        ui.checkbox(&mut self.floor_at_zero, "Floor at height 0")
            .on_hover_text("Also move the scene so the points are at height 0");
        if let Some(note) = &self.note {
            ui.label(egui::RichText::new(note).small().weak());
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        // Not while typing into a field elsewhere.
        let enter = !ctx.ui.ctx().egui_wants_keyboard_input()
            && ctx.ui.input(|i| i.key_pressed(egui::Key::Enter));
        if std::mem::take(&mut self.apply) || enter {
            self.level(ctx);
        }
        if let Some((point, _)) = self.picker.update(ctx) {
            self.points.push(point);
            self.note = None;
        }
        self.draw(ctx, ctx.camera.up_frame * Vec3::Y);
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

    /// Undo takes back the last point while there are any.
    fn undo(&mut self) -> bool {
        self.points.pop().is_some()
    }
}
