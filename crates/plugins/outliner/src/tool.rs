//! Transform Nodes: a click picks the node of a mesh layer seen there,
//! and a gizmo moves, turns or scales it (and the nodes under it).

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::faces::FaceHits;
use gw_plugin_api::gw_core::{Command, Document, Edit, LayerChange, SelectionShape};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    AppEvent, EditorContext, SelectionStep, StrokeUse, Tool, ToolContext, ToolGroup, icons,
};
use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::overlay;

use crate::node::{self, NodeRef, Pivot, Shared};

/// A press that moves less than this (in points) before it's released is a
/// click, not a drag (as the selection tools have it).
const CLICK_SLOP: f32 = 4.0;

/// The box around the picked node: the selection's orange.
const PICKED: Color32 = Color32::from_rgb(255, 160, 40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Move,
    Rotate,
    Scale,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Rotate => "Rotate",
            Self::Scale => "Scale",
        }
    }

    /// The undo label of an edit the gizmo makes.
    fn edit_name(self) -> &'static str {
        match self {
            Self::Move => "Move Node",
            Self::Rotate => "Rotate Node",
            Self::Scale => "Scale Node",
        }
    }
}

pub struct NodeTool {
    picked: Shared,
    kind: Kind,
    pivot: Pivot,
    gizmo: Gizmo,
    /// The gizmo transform at the start of the drag in progress, and now.
    drag: Option<(Transform, Transform)>,
    /// Where a press that may become a click started (not on the gizmo).
    press: Option<Pos2>,
    /// The layer of a node a click just picked, to make active.
    activate: Option<usize>,
}

impl NodeTool {
    pub fn new(picked: Shared) -> Self {
        Self {
            picked,
            kind: Kind::Move,
            pivot: Pivot::default(),
            gizmo: Gizmo::default(),
            drag: None,
            press: None,
            activate: None,
        }
    }

    /// The picked node, if the document still has it.
    fn picked(&self, doc: &Document) -> Option<NodeRef> {
        self.picked.borrow().node.filter(|n| n.layer(doc).is_some())
    }

    /// Shows the gizmo on `picked` and moves the node with it: previewed
    /// while dragged, one edit when let go.
    fn gizmo(&mut self, ctx: &mut ToolContext<'_>, picked: NodeRef) {
        let layer = ctx.document().layers()[picked.layer].clone();
        let Some(scene) = layer.mesh_scene() else {
            return;
        };
        let world = node::world_matrix(&layer, scene, picked.node);
        let (_, rotation, _) = world.to_scale_rotation_translation();
        let pivot = node::pivot(&layer, scene, picked.node, self.pivot);
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view().view),
            projection_matrix: row_matrix(ctx.view().proj),
            viewport: ctx.response().rect,
            modes: GizmoMode::all_from_kind(match self.kind {
                Kind::Move => GizmoModeKind::Translate,
                Kind::Rotate => GizmoModeKind::Rotate,
                Kind::Scale => GizmoModeKind::Scale,
            }),
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui().ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 90.0,
                ..Default::default()
            },
            ..Default::default()
        });
        let current = self
            .drag
            .map_or_else(|| gizmo_transform(pivot, rotation), |(_, now)| now);
        let dragging = ctx.ui().input(|i| i.pointer.primary_down());
        let delta = |(start, now): (Transform, Transform)| matrix(&now) * matrix(&start).inverse();
        let local = |drag| node::moved_local(&layer, scene, picked.node, delta(drag));
        let shown = match gw_plugin_kit::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                let start = self.drag.map_or(current, |(start, _)| start);
                self.drag = Some((start, new[0]));
                self.drag
            }
            // Held without new gizmo input: keep previewing.
            None if dragging => self.drag,
            None => {
                if let Some(drag) = self.drag.take() {
                    let change = LayerChange::NodeTransform {
                        node: picked.node,
                        local: local(drag),
                    };
                    let edit = Edit::ChangeLayer {
                        layer: picked.layer,
                        change,
                    };
                    ctx.edit(self.kind.edit_name(), edit);
                }
                None
            }
        };
        let mut picked_state = self.picked.borrow_mut();
        picked_state.dragged = shown.map(local);
        let outline = match picked_state.dragged {
            Some(local) => {
                let moved = node::with_local(&layer, picked.node, local);
                ctx.preview_layer(picked.layer, moved.clone());
                moved
            }
            None => layer.clone(),
        };
        drop(picked_state);
        if let Some(scene) = outline.mesh_scene()
            && let Some(bounds) = node::subtree_bounds(&outline, scene, picked.node)
        {
            draw_box(ctx, bounds, &scene.nodes[picked.node].name);
        }
    }

    /// Turns a click (a press that didn't move, off the gizmo) into a pick
    /// of the face seen there, whose hits come back in [`Tool::receive_hits`].
    fn clicks(&mut self, ctx: &mut ToolContext<'_>) {
        let (pressed, released, pos, alt) = ctx.ui().input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
                i.modifiers.alt,
            )
        });
        let over_gizmo = self.gizmo.is_focused() || self.drag.is_some();
        if pressed && !alt && !over_gizmo && ctx.response().hovered() {
            self.press = pos;
        }
        if !released {
            return;
        }
        let Some(start) = self.press.take() else {
            return;
        };
        if pos.is_some_and(|p| p.distance(start) <= CLICK_SLOP) {
            let shape = SelectionShape::Click {
                at: ctx.to_viewport_px(start),
                behind: 0,
            };
            ctx.select(SelectionStep {
                purpose: StrokeUse::Tool {
                    preview: None,
                    faces: true,
                },
                ..SelectionStep::new(shape)
            });
        }
    }
}

/// Draws the box `bounds` (world space) with `name` over its top.
fn draw_box(ctx: &ToolContext<'_>, (lo, hi): (Vec3, Vec3), name: &str) {
    let view = ctx.view();
    let rect = ctx.response().rect;
    let corner = |c: usize| {
        let pick = |bit: usize, a: f32, b: f32| if c & bit == 0 { a } else { b };
        Vec3::new(
            pick(1, lo.x, hi.x),
            pick(2, lo.y, hi.y),
            pick(4, lo.z, hi.z),
        )
    };
    let stroke = Stroke::new(1.5, PICKED);
    // The 12 edges: corners that differ in one bit.
    for a in 0..8 {
        for bit in [1, 2, 4] {
            let b = a | bit;
            if a == b {
                continue;
            }
            if let (Some(p), Some(q)) = (
                overlay::to_screen(&view, rect, corner(a)),
                overlay::to_screen(&view, rect, corner(b)),
            ) {
                ctx.painter().line_segment([p, q], stroke);
            }
        }
    }
    let top = (0..8)
        .filter_map(|c| overlay::to_screen(&view, rect, corner(c)))
        .min_by(|a, b| a.y.total_cmp(&b.y));
    if let Some(top) = top {
        overlay::label(ctx.painter(), top - egui::vec2(0.0, 12.0), name);
    }
}

impl Tool for NodeTool {
    fn name(&self) -> &str {
        "Transform Nodes"
    }

    fn icon(&self) -> &str {
        icons::CUBE_FOCUS
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Transform
    }

    fn description(&self) -> Option<&str> {
        Some("Picks a part of a mesh (a node, as in a glTF file) and moves, turns or scales it.")
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Click: pick the node seen there · Drag the gizmo: move, rotate or scale it \
             (with what's under it in the Outliner)"
                .into(),
        )
    }

    fn keywords(&self) -> &[&str] {
        &[
            "node", "part", "outliner", "gltf", "move", "rotate", "scale",
        ]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        for kind in [Kind::Move, Kind::Rotate, Kind::Scale] {
            ui.selectable_value(&mut self.kind, kind, kind.label());
        }
        ui.separator();
        ui.label("Pivot");
        // Not while dragging: the drag's start would be at the other pivot.
        ui.add_enabled_ui(self.drag.is_none(), |ui| {
            ui.selectable_value(&mut self.pivot, Pivot::Center, "Center")
                .on_hover_text("The middle of the node and the nodes under it");
            ui.selectable_value(&mut self.pivot, Pivot::Origin, "Origin")
                .on_hover_text("The node's origin, which its file turns and scales it around");
        });
    }

    fn save_settings(&self) -> Option<String> {
        Some(self.pivot.key().into())
    }

    fn load_settings(&mut self, saved: &str) {
        if let Some(pivot) = Pivot::from_key(saved) {
            self.pivot = pivot;
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some(layer) = self.activate.take()
            && ctx.document().active_layer() != layer
        {
            ctx.set_active_layer(layer);
        }
        match self.picked(ctx.document()) {
            Some(picked) => self.gizmo(ctx, picked),
            None => self.drag = None,
        }
        self.clicks(ctx);
    }

    fn receive_hits(
        &mut self,
        _hits: &[u32],
        faces: &FaceHits,
        _doc: &Document,
    ) -> Option<Box<dyn Command>> {
        // A click hits the one face seen at its pixel.
        let hit = faces
            .iter()
            .filter(|(_, bits)| bits.iter().any(|w| *w != 0))
            .map(|(p, _)| NodeRef {
                layer: p.layer,
                node: p.node,
            })
            .min_by_key(|n| (n.layer, n.node));
        let mut picked = self.picked.borrow_mut();
        picked.node = hit;
        picked.reveal = hit.is_some();
        self.activate = hit.map(|n| n.layer);
        None
    }

    fn deactivate(&mut self) {
        self.drag = None;
        self.press = None;
        self.picked.borrow_mut().dragged = None;
    }

    fn cancel_drag(&mut self, _ctx: &mut ToolContext<'_>) {
        self.deactivate();
        // Forget the handle it had, so it doesn't drag again on its own.
        self.gizmo = Gizmo::default();
    }

    fn on_events(&mut self, events: &[AppEvent]) {
        if events.iter().any(AppEvent::replaces_document) {
            *self.picked.borrow_mut() = node::Picked::default();
            self.activate = None;
        }
    }
}
