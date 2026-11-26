//! Driving `transform-gizmo` gizmos from a tool. The gizmo crate is
//! re-exported as [`gw_plugin_api::transform_gizmo_egui`], so plugins use the same
//! version as the app.

use glam::{Mat4, Quat, Vec3};
use transform_gizmo_egui::math::Transform;
use transform_gizmo_egui::{Gizmo, GizmoConfig, GizmoInteraction, GizmoResult};

use gw_plugin_api::ToolContext;
use gw_plugin_api::egui::{Mesh, Pos2, Rgba, epaint::Vertex};

/// Feeds the pointer to `gizmo` and draws it, like `GizmoExt::interact`. The
/// result is `Some` while a handle is dragged, with the new `targets`.
///
/// `GizmoExt::interact` puts a 1 × 1 point widget under the cursor every
/// frame. That widget lies on top of the viewport, so when a button went down
/// without the mouse having moved, egui gave the drag to it rather than to
/// the viewport: middle-drag orbiting, Alt + left orbiting and right-drag flying
/// were swallowed. Here the viewport's own response says whether the gizmo is
/// hovered, and Alt + left is left to the camera rather than grabbing a handle.
pub fn interact(
    gizmo: &mut Gizmo,
    ctx: &ToolContext<'_>,
    targets: &[Transform],
) -> Option<(GizmoResult, Vec<Transform>)> {
    let result = update(gizmo, ctx, targets);
    draw(gizmo, ctx);
    result
}

/// [`interact`] without drawing, for a tool that draws the gizmo later in
/// the frame (over what it draws itself) with [`draw`].
pub fn update(
    gizmo: &mut Gizmo,
    ctx: &ToolContext<'_>,
    targets: &[Transform],
) -> Option<(GizmoResult, Vec<Transform>)> {
    let (cursor, drag_started, dragging) = ctx.ui().input(|i| {
        (
            i.pointer.hover_pos().unwrap_or_default(),
            i.pointer.primary_pressed() && !i.modifiers.alt,
            i.pointer.primary_down(),
        )
    });
    gizmo.update_config(GizmoConfig {
        pixels_per_point: ctx.ui().ctx().pixels_per_point(),
        ..*gizmo.config()
    });
    gizmo.update(
        GizmoInteraction {
            cursor_pos: (cursor.x, cursor.y),
            hovered: ctx.response().hovered(),
            drag_started,
            dragging,
        },
        targets,
    )
}

/// Draws `gizmo` as its last update left it.
pub fn draw(gizmo: &Gizmo, ctx: &ToolContext<'_>) {
    let draw = gizmo.draw();
    ctx.painter().add(Mesh {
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
}

/// glam (column-major, f32) to the gizmo's row-major f64 matrices, e.g. for
/// `GizmoConfig::view_matrix`.
pub fn row_matrix(m: Mat4) -> mint::RowMatrix4<f64> {
    let row = |i| {
        let r = m.row(i).as_dvec4();
        mint::Vector4 {
            x: r.x,
            y: r.y,
            z: r.z,
            w: r.w,
        }
    };
    mint::RowMatrix4 {
        x: row(0),
        y: row(1),
        z: row(2),
        w: row(3),
    }
}

/// A gizmo target at `translation`, turned by `rotation`, unscaled.
pub fn gizmo_transform(translation: Vec3, rotation: Quat) -> Transform {
    let t = translation.as_dvec3();
    let r = rotation.as_dquat();
    Transform {
        scale: mint::Vector3 {
            x: 1.0,
            y: 1.0,
            z: 1.0,
        },
        rotation: mint::Quaternion {
            v: mint::Vector3 {
                x: r.x,
                y: r.y,
                z: r.z,
            },
            s: r.w,
        },
        translation: mint::Vector3 {
            x: t.x,
            y: t.y,
            z: t.z,
        },
    }
}

/// A gizmo target as a glam matrix.
pub fn matrix(t: &Transform) -> Mat4 {
    let s = Vec3::new(t.scale.x as f32, t.scale.y as f32, t.scale.z as f32);
    let r = Quat::from_xyzw(
        t.rotation.v.x as f32,
        t.rotation.v.y as f32,
        t.rotation.v.z as f32,
        t.rotation.s as f32,
    );
    let p = Vec3::new(
        t.translation.x as f32,
        t.translation.y as f32,
        t.translation.z as f32,
    );
    Mat4::from_scale_rotation_translation(s, r.normalize(), p)
}
