//! Move, rotate and scale: gizmo tools and a panel for numeric input, for
//! the selection, the active layer or the active node of a mesh layer
//! (with the Transform Nodes tool, `node_tool.rs`).

//!
//! Both work on world-space deltas. The app previews a delta while it is being
//! edited and applies it as one undoable edit when the edit ends, to the
//! selection, or to the whole cloud if nothing is selected.

mod node;
mod node_tool;
mod trs;

use std::rc::Rc;

use glam::{Mat4, Vec3};
use gw_core::scene_setup::{SceneMove, flat_normal, floor_up};
use gw_core::{Edit, Layer, LayerChange, Trs};
use gw_plugin_api::egui;
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    AppliesTo, EditorContext, Panel, PanelCategory, Section, SectionGroup, SharedOptions, Tool,
    ToolContext, ToolGroup, ToolKey, TransformTarget, glam, gw_core, icons,
};
use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::{Flip, widgets};
use trs::{TrsFields, gizmo_fields, trs_fields};

/// The Transform plugin.
pub struct TransformPlugin;

impl gw_plugin_api::Plugin for TransformPlugin {
    fn name(&self) -> &str {
        "Transform"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(TransformTool::new(TransformKind::Move));
        registry.register_tool(TransformTool::new(TransformKind::Rotate));
        registry.register_tool(TransformTool::new(TransformKind::Scale));
        let dragged = node::Dragged::default();
        registry.register_tool(node_tool::NodeTool::new(Rc::clone(&dragged)));
        registry.register_panel(TransformPanel::new(dragged));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformKind {
    Move,
    Rotate,
    Scale,
}

/// A gizmo tool for one kind of transform.
pub struct TransformTool {
    kind: TransformKind,
    gizmo: Gizmo,
    /// The gizmo transform at the start of the drag in progress, and now.
    drag: Option<(Transform, Transform)>,
    /// Scale tool only: where a drag of the center dot (uniform scale) started.
    uniform_drag: Option<egui::Pos2>,
}

impl TransformTool {
    pub fn new(kind: TransformKind) -> Self {
        Self {
            kind,
            gizmo: Gizmo::default(),
            drag: None,
            uniform_drag: None,
        }
    }

    /// Scale tool: the dot at the gizmo's center scales all axes together.
    /// Returns true while it owns the mouse (so the gizmo must not react).
    fn uniform_dot(&mut self, ctx: &mut ToolContext<'_>, center: egui::Pos2) -> bool {
        const RADIUS: f32 = 6.0;
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let hovered = pointer.is_some_and(|p| p.distance(center) <= RADIUS + 4.0);
        let in_viewport = ctx.response().hovered();
        if self.uniform_drag.is_none() && pressed && hovered && in_viewport {
            self.uniform_drag = pointer;
        }
        let active = self.uniform_drag.is_some();
        let color = if active || hovered {
            egui::Color32::from_rgb(255, 210, 60)
        } else {
            egui::Color32::from_gray(235)
        };
        ctx.painter().circle(
            center,
            RADIUS,
            color,
            egui::Stroke::new(1.0, egui::Color32::BLACK),
        );

        let Some(start) = self.uniform_drag else {
            return false;
        };
        // Right or up grows, left or down shrinks: doubling per 100 points.
        let moved = pointer.unwrap_or(start) - start;
        let factor = 2f32.powf((moved.x - moved.y) / 100.0);
        let pivot = ctx.target().pivot;
        let delta = Mat4::from_translation(pivot)
            * Mat4::from_scale(Vec3::splat(factor))
            * Mat4::from_translation(-pivot);
        if down {
            ctx.preview_transform(delta);
        } else {
            ctx.commit_transform(delta, "Scale");
            self.uniform_drag = None;
        }
        true
    }
}

/// Where world point `p` appears in the viewport.
fn project(ctx: &ToolContext<'_>, p: Vec3) -> egui::Pos2 {
    let ndc = (ctx.view().proj * ctx.view().view).project_point3(p);
    let rect = ctx.response().rect;
    egui::pos2(
        rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
        rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
    )
}

impl Tool for TransformTool {
    fn name(&self) -> &str {
        match self.kind {
            TransformKind::Move => "Move",
            TransformKind::Rotate => "Rotate",
            TransformKind::Scale => "Scale",
        }
    }

    fn keywords(&self) -> &[&str] {
        match self.kind {
            TransformKind::Move => &["translate", "grab", "position", "gizmo"],
            TransformKind::Rotate => &["turn", "orient", "spin", "gizmo"],
            TransformKind::Scale => &["resize", "size", "gizmo"],
        }
    }

    fn shared_options(&self) -> SharedOptions {
        SharedOptions::TRANSFORM
    }

    /// W/E/R, as in Maya, 3ds Max, Unity and Unreal.
    fn shortcut(&self) -> Option<egui::Key> {
        Some(match self.kind {
            TransformKind::Move => egui::Key::W,
            TransformKind::Rotate => egui::Key::E,
            TransformKind::Scale => egui::Key::R,
        })
    }

    fn icon(&self) -> &str {
        match self.kind {
            TransformKind::Move => icons::ARROWS_OUT_CARDINAL,
            TransformKind::Rotate => icons::ARROW_CLOCKWISE,
            TransformKind::Scale => icons::ARROWS_OUT,
        }
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Transform
    }

    fn description(&self) -> Option<&str> {
        Some(match self.kind {
            TransformKind::Move => "Moves the selection, or the active layer, with a gizmo.",
            TransformKind::Rotate => "Turns the selection, or the active layer, with a gizmo.",
            TransformKind::Scale => "Scales the selection, or the active layer, with a gizmo.",
        })
    }

    fn hint(&self) -> Option<String> {
        let extra = match self.kind {
            TransformKind::Scale => " · Center dot: scale evenly",
            _ => "",
        };
        Some(format!(
            "Drag the gizmo: acts on the selection, or on the active layer if nothing \
             is selected{extra} · Placement: exact values"
        ))
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![
            ToolKey::new(egui::Key::OpenBracket, "soft selection's radius")
                .or(egui::Key::CloseBracket),
        ]
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        // Soft selection's radius, as the brush's.
        let (smaller, larger) = ctx.ui().input(|i| {
            (
                i.key_pressed(egui::Key::OpenBracket),
                i.key_pressed(egui::Key::CloseBracket),
            )
        });
        if ctx.transform().soft && (smaller || larger) {
            let factor = if larger { 1.25 } else { 1.0 / 1.25 };
            ctx.transform_mut().soft_radius = (ctx.transform().soft_radius * factor).max(1e-4);
        }
        let kind = match self.kind {
            TransformKind::Move => GizmoModeKind::Translate,
            TransformKind::Rotate => GizmoModeKind::Rotate,
            TransformKind::Scale => GizmoModeKind::Scale,
        };
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view().view),
            projection_matrix: row_matrix(ctx.view().proj),
            viewport: ctx.response().rect,
            modes: GizmoMode::all_from_kind(kind),
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui().ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 90.0,
                ..Default::default()
            },
            ..Default::default()
        });

        let target = ctx.target();
        // A layer's transform can't hold the shear that scaling it along
        // other axes than its own would need, so a layer always scales locally.
        let axes = if self.kind == TransformKind::Scale && !target.is_selection() {
            target.orientation
        } else {
            ctx.transform().axes(&target)
        };
        let current = self
            .drag
            .map_or_else(|| gizmo_transform(target.pivot, axes), |(_, now)| now);
        let delta = |(start, now): (Transform, Transform)| matrix(&now) * matrix(&start).inverse();
        let dragging = ctx.ui().input(|i| i.pointer.primary_down());

        // The center dot takes priority over the gizmo's own handles, which
        // can overlap it (e.g. the axis pointing at the camera).
        if self.kind == TransformKind::Scale
            && self.drag.is_none()
            && self.uniform_dot(ctx, project(ctx, target.pivot))
        {
            return;
        }

        match gw_plugin_kit::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                // Axis and plane handles always scale just their axes; the
                // center dot and the outer ring scale uniformly.
                let now = new[0];
                let start = self.drag.map_or(current, |(start, _)| start);
                self.drag = Some((start, now));
                ctx.preview_transform(delta((start, now)));
            }
            None if dragging => {
                // Still holding the button without new gizmo input: keep previewing.
                if let Some(drag) = self.drag {
                    ctx.preview_transform(delta(drag));
                }
            }
            None => {
                if let Some(drag) = self.drag.take() {
                    let name = self.name().to_owned();
                    ctx.commit_transform(delta(drag), name);
                }
            }
        }
    }

    fn deactivate(&mut self) {
        self.drag = None;
        self.uniform_drag = None;
    }

    fn cancel_drag(&mut self, _ctx: &mut ToolContext<'_>) {
        self.deactivate();
        // Forget the handle it had, so it doesn't drag again on its own.
        self.gizmo = Gizmo::default();
    }
}

/// Numeric transform input, linked to the gizmo tools.
///
/// With nothing selected it edits the active layer's transform directly. With a
/// selection it builds a relative transform (around the selection's center)
/// that is previewed live and applied with a button. With a node of a mesh
/// layer active, it edits that node's transform relative to its parent.
/// While a gizmo is being dragged, the fields show its transform live.
pub struct TransformPanel {
    /// The active node's transform while Transform Nodes drags it.
    dragged: node::Dragged,
    /// The active node's transform being edited in the fields: previewed
    /// until the edit ends, then one undo step.
    node_edit: Option<(node::NodeRef, TrsFields)>,
    /// Cloud transform being edited: the value when editing started, and now.
    cloud_edit: Option<(Trs, TrsFields)>,
    /// Pending relative transform for the selection.
    relative: TrsFields,
    /// Level Scene also puts the selected floor at height 0.
    floor_at_zero: bool,
    /// What Level Scene did, for the selection of this many splats.
    level_note: Option<(usize, String)>,
    /// The last Level Scene, which Flip can turn over.
    flip: Option<Flip>,
}

impl TransformPanel {
    fn new(dragged: node::Dragged) -> Self {
        Self {
            dragged,
            node_edit: None,
            cloud_edit: None,
            relative: TrsFields::IDENTITY,
            floor_at_zero: false,
            level_note: None,
            flip: None,
        }
    }
}

impl TransformPanel {
    fn cloud_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let current = ctx.document().layers()[ctx.document().active_layer()].transform;
        if let (Some(delta), None) = (ctx.tool_preview(), self.cloud_edit) {
            let live = Trs::from_matrix(delta * current.matrix());
            gizmo_fields(ui, TrsFields::from_trs(live), ctx.transform().uniform_scale);
            return;
        }
        let mut fields = self
            .cloud_edit
            .map_or_else(|| TrsFields::from_trs(current), |(_, f)| f);
        let (changed, active) = trs_fields(ui, &mut fields, &mut ctx.transform_mut().uniform_scale);
        if changed {
            let start = self.cloud_edit.map_or(current, |(start, _)| start);
            self.cloud_edit = Some((start, fields));
        }
        if let Some((start, fields)) = self.cloud_edit {
            let delta = fields.to_trs().matrix() * start.matrix().inverse();
            if active {
                ctx.preview_transform(delta);
            } else {
                ctx.commit_transform(delta, "Transform");
                self.cloud_edit = None;
            }
        }
        if ui.button("Reset transform").clicked() && current != Trs::IDENTITY {
            ctx.commit_transform(current.matrix().inverse(), "Reset Transform");
        }
    }

    fn selection_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        target: TransformTarget,
    ) {
        if let Some(delta) = ctx.tool_preview()
            && self.relative == TrsFields::IDENTITY
        {
            let live = TrsFields::around(delta, target.pivot, ctx.transform().axes(&target));
            gizmo_fields(ui, live, ctx.transform().uniform_scale);
            return;
        }
        let mut fields = self.relative;
        trs_fields(ui, &mut fields, &mut ctx.transform_mut().uniform_scale);
        self.relative = fields;
        let delta = fields.delta_around(target.pivot, ctx.transform().axes(&target));
        let pending = fields != TrsFields::IDENTITY;
        if pending {
            ctx.preview_transform(delta);
        }
        ui.horizontal(|ui| {
            let unchanged = (!pending).then_some("Change the values above first.");
            if widgets::add_unless(ui, unchanged, egui::Button::new("Apply"))
                .on_hover_text("Move, turn and scale the selection by the values above")
                .clicked()
            {
                ctx.commit_transform(delta, "Transform Selection");
                self.relative = TrsFields::IDENTITY;
            }
            if widgets::add_unless(ui, unchanged, egui::Button::new("Clear"))
                .on_hover_text("Set the values back to no change")
                .clicked()
            {
                self.relative = TrsFields::IDENTITY;
            }
        });
    }

    /// Level Scene: turns every layer so the selection (a patch of floor)
    /// lies square to the scene's up axis.
    fn level_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, selected: usize) {
        ui.separator();
        ui.horizontal(|ui| {
            let clicked = ui
                .button("Level Scene")
                .on_hover_text(
                    "Turn every layer so the selected flat patch (e.g. a floor) is level",
                )
                .clicked();
            ui.checkbox(&mut self.floor_at_zero, "Floor at height 0")
                .on_hover_text("Also move the scene so the selection is at height 0");
            if clicked {
                let note = self.level(ctx);
                self.level_note = Some((selected, note));
            }
        });
        if let Some((count, note)) = &mut self.level_note
            && *count == selected
        {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(note.as_str()).small().weak());
                if let Some(flip) = &mut self.flip
                    && flip.ui(ui, ctx)
                {
                    *note = "Turned over".into();
                }
            });
        }
    }

    /// The active node's transform relative to its parent: fields that the
    /// Transform Nodes tool's gizmo drives while it drags.
    fn node_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, active: node::NodeRef) {
        let Some(layer) = active.layer(ctx.document()).cloned() else {
            return;
        };
        let Some(scene) = layer.mesh_scene() else {
            return;
        };
        let local = scene.nodes[active.node].local;
        if let Some(local) = self.dragged.get() {
            self.node_edit = None;
            let uniform = ctx.transform().uniform_scale;
            gizmo_fields(ui, TrsFields::from_trs(Trs::from_matrix(local)), uniform);
        } else {
            self.node_fields(ui, ctx, active, &layer, local);
        }
        // No Reset: an imported node's transform is where its file put it
        // (a wheel on its axle), not the identity, and undo puts it back.
        if ui
            .button("Gizmo")
            .on_hover_text("Move, rotate or scale it in the viewport (Transform Nodes tool)")
            .clicked()
        {
            ctx.set_tool(Some("Transform Nodes"));
        }
    }

    /// The fields of node `active` of `layer`, whose transform is `local`:
    /// its edits are previewed while a field is dragged or typed in, then
    /// made one undo step.
    fn node_fields(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        active: node::NodeRef,
        layer: &Layer,
        local: Mat4,
    ) {
        let mut fields = self
            .node_edit
            .filter(|(n, _)| *n == active)
            .map_or_else(|| TrsFields::from_trs(Trs::from_matrix(local)), |(_, f)| f);
        let (changed, editing) =
            trs_fields(ui, &mut fields, &mut ctx.transform_mut().uniform_scale);
        if changed {
            self.node_edit = Some((active, fields));
        }
        if let Some((n, fields)) = self.node_edit.filter(|(n, _)| *n == active) {
            let local = fields.to_trs().matrix();
            if editing {
                ctx.preview_layer(n.layer, node::with_local(layer, n.node, local));
            } else {
                self.node_edit = None;
                let change = LayerChange::NodeTransform {
                    node: n.node,
                    local,
                };
                ctx.edit(
                    "Transform Node",
                    Edit::ChangeLayer {
                        layer: n.layer,
                        change,
                    },
                );
            }
        }
    }

    /// Levels the scene to the selection; returns what happened.
    fn level(&mut self, ctx: &mut EditorContext<'_>) -> String {
        let Some(stats) = ctx.document().selection_stats() else {
            return "Nothing selected".into();
        };
        let Some(normal) = flat_normal(stats.covariance) else {
            return "The selection isn't flat: select a patch of floor".into();
        };
        let camera = ctx.camera();
        let up = camera.up_frame * Vec3::Y;
        let normal = floor_up(normal, stats.mean, camera.eye, up);
        let levelling = SceneMove::level(normal, stats.mean, up, self.floor_at_zero);
        let angle = levelling.angle_degrees();
        if angle < 1e-3 && levelling.translation.length() < 1e-6 {
            return "Already level".into();
        }
        let scene_move = levelling;
        ctx.edit("Level Scene", Edit::MoveScene { scene_move });
        self.flip = Some(Flip::after(&scene_move, stats.mean, up, ctx.document()));
        format!("Turned by {angle:.2}°")
    }
}

/// The active layer's own transform, read only: with splats selected the
/// fields are relative to the selection, and edits of the whole scene (Level
/// Scene, Set length) change the layers' transforms.
fn layer_summary(ui: &mut egui::Ui, doc: &gw_core::Document) {
    let layer = &doc.layers()[doc.active_layer()];
    let f = TrsFields::from_trs(layer.transform);
    let (t, r, s) = (f.translation, f.rotation_deg, f.scale);
    let scale = if s.x == s.y && s.y == s.z {
        format!("{:.3}", s.x)
    } else {
        format!("{:.3}, {:.3}, {:.3}", s.x, s.y, s.z)
    };
    ui.label(
        egui::RichText::new(format!(
            "Layer “{}”: position {:.3}, {:.3}, {:.3} · rotation {:.1}°, {:.1}°, {:.1}° · \
             scale {scale}",
            layer.name, t.x, t.y, t.z, r.x, r.y, r.z
        ))
        .small()
        .weak(),
    );
}

impl Panel for TransformPanel {
    fn title(&self) -> &str {
        "Placement"
    }

    fn icon(&self) -> &str {
        icons::ARROWS_OUT_CARDINAL
    }

    fn hint(&self) -> Option<&str> {
        Some("Exact position, rotation and scale of the selection or layer")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "transform",
            "numbers",
            "position",
            "rotation",
            "scale",
            "pivot",
            "level scene",
        ]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Edit
    }

    fn in_properties(&self) -> bool {
        true
    }

    fn section(&self) -> Section {
        Section {
            applies_to: AppliesTo {
                mesh_nodes: true,
                ..AppliesTo::LAYERS
            },
            ..Section::new(SectionGroup::Placement)
        }
    }

    /// With a selection, that it moves the selection rather than the
    /// layer. How much is selected is the selection bar's to say.
    fn summary(&self, ctx: &EditorContext<'_>) -> Option<String> {
        let layer = node::NodeRef::active(ctx.active_object()).is_none();
        (layer && ctx.target().is_selection()).then(|| "The selection".into())
    }

    /// With a selection, a change waiting for Apply; else the active layer
    /// moved, turned or scaled. A node's transform is where its file put
    /// it, which isn't a default.
    fn edited(&self, ctx: &EditorContext<'_>) -> bool {
        if node::NodeRef::active(ctx.active_object()).is_some() {
            return false;
        }
        if ctx.target().is_selection() {
            return self.relative != TrsFields::IDENTITY;
        }
        let doc = ctx.document();
        doc.layers()
            .get(doc.active_layer())
            .is_some_and(|layer| layer.transform != Trs::IDENTITY)
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(active) = node::NodeRef::active(ctx.active_object()) {
            self.node_ui(ui, ctx, active);
            return;
        }
        self.node_edit = None;
        let target = ctx.target();
        if !target.is_selection() {
            self.relative = TrsFields::IDENTITY;
            self.cloud_ui(ui, ctx);
        } else {
            ui.label(egui::RichText::new(format!("{} selected", target.describe())).strong());
            ui.label(
                egui::RichText::new("Relative to the selection's center; preview, then Apply.")
                    .small()
                    .weak(),
            );
            self.cloud_edit = None;
            if widgets::orientation_row(ui, ctx.transform_mut(), true) {
                ctx.set_local_axes(None);
            }
            self.selection_ui(ui, ctx, target);
            layer_summary(ui, ctx.document());
            self.level_ui(ui, ctx, target.selected);
        }
        let p = target.pivot;
        ui.label(
            egui::RichText::new(format!("Pivot: {:.3}, {:.3}, {:.3}", p.x, p.y, p.z))
                .small()
                .weak(),
        );
    }
}
