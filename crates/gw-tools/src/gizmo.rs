//! Driving `transform-gizmo` gizmos from a tool.

use gw_plugin_api::ToolContext;
use gw_plugin_api::egui::{Mesh, Pos2, Rgba, epaint::Vertex};
use transform_gizmo_egui::math::Transform;
use transform_gizmo_egui::{Gizmo, GizmoConfig, GizmoInteraction, GizmoResult};

/// Feeds the pointer to `gizmo` and draws it, like `GizmoExt::interact`. The
/// result is `Some` while a handle is dragged, with the new `targets`.
///
/// `GizmoExt::interact` puts a 1 × 1 point widget under the cursor every
/// frame. That widget lies on top of the viewport, so when a button went down
/// without the mouse having moved, egui gave the drag to it rather than to
/// the viewport: middle-drag panning, Alt + left orbiting and right-drag flying
/// were swallowed. Here the viewport's own response says whether the gizmo is
/// hovered, and Alt + left is left to the camera rather than grabbing a handle.
pub(crate) fn interact(
    gizmo: &mut Gizmo,
    ctx: &ToolContext<'_>,
    targets: &[Transform],
) -> Option<(GizmoResult, Vec<Transform>)> {
    let (cursor, drag_started, dragging) = ctx.ui.input(|i| {
        (
            i.pointer.hover_pos().unwrap_or_default(),
            i.pointer.primary_pressed() && !i.modifiers.alt,
            i.pointer.primary_down(),
        )
    });
    gizmo.update_config(GizmoConfig {
        pixels_per_point: ctx.ui.ctx().pixels_per_point(),
        ..*gizmo.config()
    });
    let result = gizmo.update(
        GizmoInteraction {
            cursor_pos: (cursor.x, cursor.y),
            hovered: ctx.response.hovered(),
            drag_started,
            dragging,
        },
        targets,
    );

    let draw = gizmo.draw();
    ctx.painter.add(Mesh {
        indices: draw.indices,
        vertices: draw
            .vertices
            .into_iter()
            .zip(draw.colors)
            .map(|(pos, [r, g, b, a])| Vertex {
                pos: pos.into(),
                uv: Pos2::default(),
                color: Rgba::from_rgba_premultiplied(r, g, b, a).into(),
            })
            .collect(),
        ..Default::default()
    });
    result
}
