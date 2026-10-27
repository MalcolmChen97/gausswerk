//! Clicking points on the surface (splats or meshes), for tools like
//! Measure and Level: shows where a click lands and hands back the clicked
//! world points.

use glam::{Mat4, Vec3};

use crate::egui::{self, Color32, Modifiers, Pos2, Stroke};
use crate::overlay::{label, to_screen};
use crate::{PickHandle, ToolContext};

/// Follows the surface under the cursor and turns clicks into points.
#[derive(Default)]
pub struct SurfacePicker {
    /// The surface under the cursor, and the pick finding it now.
    hover: Option<Vec3>,
    hover_pick: Option<PickHandle>,
    /// Where the cursor was, and the camera's view, at the last hover pick.
    hover_at: Option<(Pos2, Mat4)>,
    /// A click's pick, with the keys held at the click.
    click_pick: Option<(PickHandle, Modifiers)>,
    /// The last click hit nothing solid.
    missed: bool,
}

impl SurfacePicker {
    /// Call every frame the tool is active. Returns a click's point once it
    /// has been found, with the keys held when it was made. Alt + click
    /// belongs to the camera, so it is left alone.
    pub fn update(&mut self, ctx: &mut ToolContext<'_>) -> Option<(Vec3, Modifiers)> {
        let (pointer, modifiers) = ctx.ui.input(|i| (i.pointer.latest_pos(), i.modifiers));
        let mut clicked = None;
        if let Some((handle, keys)) = &self.click_pick
            && let Some(point) = handle.result()
        {
            self.missed = point.is_none();
            clicked = point.map(|p| (p, *keys));
            self.click_pick = None;
        }
        if ctx.response.clicked()
            && !modifiers.alt
            && self.click_pick.is_none()
            && let Some(pos) = ctx.response.interact_pointer_pos()
        {
            let px = ctx.to_viewport_px(pos);
            self.click_pick = Some((ctx.pick(px), modifiers));
            self.hover_pick = None;
            self.hover_at = None;
        } else {
            self.track_hover(ctx, pointer);
        }
        clicked
    }

    /// The surface point under the cursor, if any.
    pub fn hover(&self) -> Option<Vec3> {
        self.hover
    }

    /// Whether [`Self::hover`] is up to date: no pick for a newer cursor
    /// position is still out.
    pub fn settled(&self) -> bool {
        self.hover_pick.is_none() && self.click_pick.is_none()
    }

    /// The scene moved under the cursor: find the hovered point again.
    pub fn moved(&mut self) {
        self.hover = None;
        self.hover_at = None;
    }

    /// Drops picks in progress (the tool was left).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Draws a ring on the hovered point, and a note after a click that hit
    /// nothing.
    pub fn draw(&self, ctx: &ToolContext<'_>, color: Color32) {
        if let Some(dot) = self
            .hover
            .and_then(|p| to_screen(&ctx.view, ctx.response.rect, p))
        {
            ctx.painter.circle_stroke(dot, 5.0, Stroke::new(1.5, color));
        }
        if self.missed
            && let Some(pos) = ctx.ui.input(|i| i.pointer.latest_pos())
        {
            label(
                ctx.painter,
                pos + egui::vec2(0.0, 20.0),
                "Nothing solid there",
            );
        }
    }

    /// Starts or reads back the pick under the cursor. One at a time, each
    /// asked once the last has answered: the app runs one pick at a time and
    /// a newer request replaces a waiting one, which then never answers, so
    /// asking on every move would get no answers until the cursor stops.
    /// Also waits while a click's pick is out, so as not to replace it.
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
}
