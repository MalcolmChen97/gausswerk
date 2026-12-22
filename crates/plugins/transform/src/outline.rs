//! The boxes that show in the viewport where the active object is, with its
//! name: a mesh layer's node as long as it's active, a layer for a moment
//! when it becomes active. A layer is nearly always active, and a scan's is
//! most of what's in view, so a box that stayed would be round the scene
//! all the time.

use std::time::Duration;

use gw_plugin_api::egui::{self, Color32, Rect, Stroke};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::Document;
use gw_plugin_api::gw_core::bounds::{box_corners, bulk_box};
use gw_plugin_api::gw_core::mesh::Id;
use gw_plugin_api::{ActiveObject, ToolContext};
use gw_plugin_kit::overlay;

/// The selection's orange.
const OUTLINE: Color32 = Color32::from_rgb(255, 160, 40);

/// How long a layer's outline shows, in seconds, before it fades.
const HOLD: f64 = 0.8;

/// How long it takes to fade, in seconds.
const FADE: f64 = 0.4;

/// How far a name stays from the viewport's edges, where the rails and
/// bars float.
const MARGIN: f32 = 56.0;

/// Outlines a layer when it becomes active, if others show that it could
/// be mistaken for.
#[derive(Default)]
pub(crate) struct LayerOutline {
    /// The document last frame, and its active layer (`None` while one of
    /// its nodes was the active object).
    last: Option<(Id, Option<usize>)>,
    shown: Option<Shown>,
}

/// The layer outlined.
struct Shown {
    layer: usize,
    /// Its box, in its own space, so it follows the layer's transform.
    /// Worked out once, as it takes a pass over every splat.
    bounds: (Vec3, Vec3),
    /// When it became active (`egui::InputState::time`).
    since: f64,
}

impl LayerOutline {
    /// Draws the outline, if there's one now: called every frame a layer or
    /// a node is the active object. `moving`: the layer is being moved,
    /// which ends the outline, as what moves shows where it is.
    pub(crate) fn update(&mut self, ctx: &ToolContext<'_>, moving: bool) {
        let doc = ctx.document();
        let now = ctx.ui().input(|i| i.time);
        let active = match ctx.active_object() {
            ActiveObject::Layer(layer) => Some(layer),
            _ => None,
        };
        let last = self.last.replace((doc.id(), active));
        if last != self.last {
            // A document just opened has the layer it was left with: none
            // became active.
            let same_document = last.is_some_and(|(id, _)| id == doc.id());
            self.shown = active
                .filter(|&layer| same_document && among_others(doc, layer))
                .and_then(|layer| {
                    Some(Shown {
                        layer,
                        bounds: layer_box(doc, layer)?,
                        since: now,
                    })
                });
        }
        let Some(shown) = &self.shown else {
            return;
        };
        let left = shown.since + HOLD + FADE - now;
        if moving || left <= 0.0 || !among_others(doc, shown.layer) {
            self.shown = None;
            return;
        }
        let layer = &doc.layers()[shown.layer];
        draw_box(
            ctx,
            shown.bounds,
            layer.transform.matrix(),
            &layer.name,
            (left / FADE).min(1.0) as f32,
        );
        // Wakes up for the fade, and every frame while it lasts.
        let wait = Duration::from_secs_f64((left - FADE).max(0.0));
        ctx.ui().ctx().request_repaint_after(wait);
    }
}

/// Whether layer `layer` shows, and another one with it.
fn among_others(doc: &Document, layer: usize) -> bool {
    let layers = doc.layers();
    layers.get(layer).is_some_and(|l| l.is_shown())
        && layers.iter().filter(|l| l.is_shown()).count() > 1
}

/// The box, in layer `layer`'s space, around its meshes or the bulk of its
/// splats that show; `None` if nothing does.
fn layer_box(doc: &Document, layer: usize) -> Option<(Vec3, Vec3)> {
    let l = &doc.layers()[layer];
    if let Some(scene) = l.mesh_scene() {
        return scene.bounds(Mat4::IDENTITY);
    }
    let points: Vec<Vec3> = doc
        .layer_indices(layer)
        .into_iter()
        .filter(|&i| !doc.states()[i as usize].is_hidden())
        .map(|i| Vec3::from(doc.splats().positions[i as usize]))
        .filter(|&p| l.keeps(p))
        .collect();
    bulk_box(&points)
}

/// Draws the box `lo`..`hi` placed by `model`, with `name` over its top, at
/// `opacity` (1: opaque).
pub(crate) fn draw_box(
    ctx: &ToolContext<'_>,
    (lo, hi): (Vec3, Vec3),
    model: Mat4,
    name: &str,
    opacity: f32,
) {
    let view = ctx.view();
    let rect = ctx.response().rect;
    let near = ctx.camera().pose().distance() * 1e-3;
    let corners = box_corners(lo, hi).map(|c| model.transform_point3(c));
    let mut painter = ctx.painter().clone();
    painter.multiply_opacity(opacity);
    // What's drawn of it, on screen.
    let mut drawn = Rect::NOTHING;
    // The 12 edges: corners that differ in one bit.
    for a in 0..8 {
        for bit in [1, 2, 4] {
            let b = a | bit;
            if a == b {
                continue;
            }
            let ends = overlay::segment_to_screen(&view, rect, near, corners[a], corners[b]);
            if let Some([p, q]) = ends {
                painter.line_segment([p, q], Stroke::new(1.5, OUTLINE));
                drawn.extend_with(p);
                drawn.extend_with(q);
            }
        }
    }
    if let Some(at) = name_at(rect, drawn) {
        overlay::label(&painter, at, name);
    }
}

/// Where the name of a box that covers `drawn` on screen goes in the
/// viewport `rect`: over the middle of what's in view of it, or inside the
/// viewport's edge if it goes past that. `None` with none of it in view.
fn name_at(rect: Rect, drawn: Rect) -> Option<egui::Pos2> {
    if !drawn.intersects(rect) {
        return None;
    }
    let top = drawn.intersect(rect).center_top() - egui::vec2(0.0, 12.0);
    let inside = rect.shrink2(egui::Vec2::splat(MARGIN).min(rect.size() * 0.5));
    Some(inside.clamp(top))
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::egui::pos2;

    use super::*;

    #[test]
    fn a_name_stays_in_view() {
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 800.0));
        let small = Rect::from_min_max(pos2(400.0, 300.0), pos2(600.0, 500.0));
        assert_eq!(name_at(rect, small), Some(pos2(500.0, 288.0)));
        // From inside the box, its edges go past the viewport's.
        let around = rect.expand(5000.0);
        assert_eq!(name_at(rect, around), Some(pos2(500.0, MARGIN)));
        let beside = small.translate(egui::vec2(2000.0, 0.0));
        assert_eq!(name_at(rect, beside), None);
        assert_eq!(name_at(rect, Rect::NOTHING), None);
    }
}
