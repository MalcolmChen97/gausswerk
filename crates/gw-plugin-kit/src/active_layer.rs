//! The layer a command works on when nothing is selected: the active
//! object's (`docs/ux-grammar.md`, "Commands work on the selection,
//! otherwise on the active layer"). The Scene and what belongs to it
//! (measurements, views, paths) have no layer, so with one of them active
//! such a command is disabled and says to pick a layer, rather than falling back to one that isn't picked.

use gw_plugin_api::EditorContext;

/// The active object's layer (a layer, or the layer of the node or crop
/// volume that's active) if it holds splats.
pub fn active_splat_layer(ctx: &EditorContext<'_>) -> Option<usize> {
    active_layer(ctx).filter(|&layer| !ctx.document().layers()[layer].is_mesh())
}

/// The active object's layer (a layer, or the layer of the node or crop
/// volume that's active) if it's a mesh layer.
pub fn active_mesh_layer(ctx: &EditorContext<'_>) -> Option<usize> {
    active_layer(ctx).filter(|&layer| ctx.document().layers()[layer].is_mesh())
}

fn active_layer(ctx: &EditorContext<'_>) -> Option<usize> {
    let layer = ctx.active_object().layer()?;
    let removed = ctx.document().layers().get(layer)?.removed;
    (!removed).then_some(layer)
}
