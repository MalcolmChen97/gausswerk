//! Move, rotate and scale: gizmo tools and the Placement section for
//! numeric input. They act on the selection if there is one, otherwise on
//! the active object: a layer, a node of a mesh layer (`node.rs`, whose
//! box the section draws while it's active) or a crop volume (`object.rs`).
//!
//! Both work on world-space deltas, previewed while edited and made one
//! undoable edit when the edit ends.

mod node;
mod object;
mod trs;

use std::cell::Cell;
use std::rc::Rc;

use glam::{Mat4, Quat, Vec3};
use gw_core::scene_setup::{SceneMove, flat_normal, floor_up};
use gw_core::{Edit, Layer, LayerChange, Trs};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    ActiveObject, AppliesTo, EditorContext, Panel, PanelKind, Role, Section, SectionGroup,
    SharedOptions, Tool, ToolContext, ToolKey, TransformTarget, egui, glam, gw_core, icons,
};
use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::overlay::{HANDLE_REACH, to_screen};
use gw_plugin_kit::widgets;

use self::trs::{TrsFields, gizmo_fields, trs_fields};

/// The Transform plugin.
pub struct TransformPlugin;

impl gw_plugin_api::Plugin for TransformPlugin {
    fn name(&self) -> &str {
        "Transform"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        let shared = Shared::default();
        for kind in [
            TransformKind::Move,
            TransformKind::Rotate,
            TransformKind::Scale,
        ] {
            registry.register_tool(TransformTool::new(kind, shared.clone()));
        }
        registry.register_panel(TransformPanel::new(shared));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformKind {
    Move,
    Rotate,
    Scale,
}

/// What the gizmo tools and the Placement section share, each part an
/// `Rc<Cell<..>>` as [`node::Dragged`] is.
#[derive(Clone, Default)]
struct Shared {
    /// The active node's transform while a gizmo drags it.
    dragged: node::Dragged,
    /// Where the gizmo sits on a node, chosen in the node's section.
    pivot: Rc<Cell<node::Pivot>>,
}

/// A gizmo tool for one kind of transform.
pub struct TransformTool {
    kind: TransformKind,
    shared: Shared,
    gizmo: Gizmo,
    /// The gizmo transform at the start of the drag in progress, and now.
    drag: Option<(Transform, Transform)>,
    /// Scale tool only: where a drag of the center dot (uniform scale) started.
    uniform_drag: Option<egui::Pos2>,
    /// Why there's no gizmo, while the active object isn't moved by one.
    unmoved: Option<&'static str>,
}

impl TransformTool {
    fn new(kind: TransformKind, shared: Shared) -> Self {
        Self {
            kind,
            shared,
            gizmo: Gizmo::default(),
            drag: None,
            uniform_drag: None,
            unmoved: None,
        }
    }

    /// Scale tool: the dot at the gizmo's center (`pivot`) scales all axes
    /// together. While it owns the mouse (so the gizmo must not react),
    /// returns the scale it makes and whether it was let go.
    fn uniform_dot(&mut self, ctx: &mut ToolContext<'_>, pivot: Vec3) -> Option<(Mat4, bool)> {
        let center = to_screen(&ctx.view(), ctx.response().rect, pivot)?;
        const RADIUS: f32 = 6.0;
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let hovered = pointer.is_some_and(|p| p.distance(center) <= HANDLE_REACH);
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

        let start = self.uniform_drag?;
        // Right or up grows, left or down shrinks: doubling per 100 points.
        let moved = pointer.unwrap_or(start) - start;
        let factor = 2f32.powf((moved.x - moved.y) / 100.0);
        let delta = Mat4::from_translation(pivot)
            * Mat4::from_scale(Vec3::splat(factor))
            * Mat4::from_translation(-pivot);
        if !down {
            self.uniform_drag = None;
        }
        Some((delta, !down))
    }

    /// Previews `delta` (world space) on what the tool moves, the active
    /// `object` or else the selection or the active layer, or makes it one
    /// edit once `done`.
    fn apply(
        &self,
        ctx: &mut ToolContext<'_>,
        object: Option<object::Object>,
        delta: Mat4,
        done: bool,
    ) {
        match object {
            None if done => ctx.commit_transform(delta, self.name()),
            None => ctx.preview_transform(delta),
            Some(o) if done => {
                self.shared.dragged.set(None);
                let edit = o.edit(ctx.document(), delta);
                ctx.edit(o.edit_name(self.kind), edit);
            }
            Some(o) => {
                let moved = o.moved(ctx.document(), delta);
                if let object::Object::Node(n) = o {
                    let local = moved.mesh_scene().map(|s| s.nodes[n.node].local);
                    self.shared.dragged.set(local);
                }
                ctx.preview_layer(o.layer(), moved);
            }
        }
    }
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

    fn role(&self) -> Role {
        Role::Transform
    }

    fn description(&self) -> Option<&str> {
        Some(match self.kind {
            TransformKind::Move => "Moves the selection, or the active object, with a gizmo.",
            TransformKind::Rotate => "Turns the selection, or the active object, with a gizmo.",
            TransformKind::Scale => "Scales the selection, or the active object, with a gizmo.",
        })
    }

    fn hint(&self) -> Option<String> {
        if let Some(why) = self.unmoved {
            return Some(why.to_owned());
        }
        Some(
            match self.kind {
                TransformKind::Move => "Drag a handle: move the selection, or the active object",
                TransformKind::Rotate => "Drag a ring: turn the selection, or the active object",
                TransformKind::Scale => {
                    "Drag a handle: scale the selection, or the active object · Drag the center: \
                     scale evenly"
                }
            }
            .to_owned(),
        )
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
        // Nothing selected and the Scene, a measurement, a view or a path
        // active: there's nothing to move, rather than the active layer,
        // which isn't what's picked. A measurement's points are its handles;
        // a view and a path's keys are set from the viewport.
        self.unmoved = match ctx.active_object() {
            _ if target.is_selection() => None,
            ActiveObject::Scene => Some("The Scene isn't moved: select, or pick a layer."),
            ActiveObject::Measurement(_) => Some("A measurement isn't moved: drag its points."),
            ActiveObject::View(_) => {
                Some("A view isn't moved: go to it, look around, and set it from the viewport.")
            }
            ActiveObject::Path(_) => {
                Some("A camera path isn't moved: set its keys from the viewport.")
            }
            _ => None,
        };
        if self.unmoved.is_some() {
            self.deactivate();
            return;
        }
        // Nothing selected: the active object, if it's a node or a crop
        // volume (a layer is the app's target already).
        let object = (!target.is_selection())
            .then(|| object::Object::active(ctx.active_object(), ctx.document()))
            .flatten();
        let (pivot, axes) = match object {
            // Turned as the object is, which its own transform can follow.
            Some(o) => o.frame(ctx.document(), self.shared.pivot.get()),
            // A layer's transform can't hold the shear that scaling it along
            // other axes than its own would need, so a layer always scales
            // locally.
            None if self.kind == TransformKind::Scale && !target.is_selection() => {
                (target.pivot, target.orientation)
            }
            None => (target.pivot, ctx.transform().axes(&target)),
        };
        let current = self
            .drag
            .map_or_else(|| gizmo_transform(pivot, axes), |(_, now)| now);
        let delta = |(start, now): (Transform, Transform)| matrix(&now) * matrix(&start).inverse();
        let dragging = ctx.ui().input(|i| i.pointer.primary_down());

        // The center dot takes priority over the gizmo's own handles, which
        // can overlap it (e.g. the axis pointing at the camera).
        if self.kind == TransformKind::Scale
            && self.drag.is_none()
            && let Some((scale, done)) = self.uniform_dot(ctx, pivot)
        {
            self.apply(ctx, object, scale, done);
            return;
        }

        match gw_plugin_kit::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                // Axis and plane handles always scale just their axes; the
                // center dot and the outer ring scale uniformly.
                let now = new[0];
                let start = self.drag.map_or(current, |(start, _)| start);
                self.drag = Some((start, now));
                self.apply(ctx, object, delta((start, now)), false);
            }
            None if dragging => {
                // Still holding the button without new gizmo input: keep previewing.
                if let Some(drag) = self.drag {
                    self.apply(ctx, object, delta(drag), false);
                }
            }
            None => {
                if let Some(drag) = self.drag.take() {
                    self.apply(ctx, object, delta(drag), true);
                }
            }
        }
    }

    fn deactivate(&mut self) {
        self.drag = None;
        self.uniform_drag = None;
        self.shared.dragged.set(None);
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
    /// The active node's transform while a gizmo drags it, and the node
    /// pivot, shared with the gizmo tools.
    shared: Shared,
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
}

impl TransformPanel {
    fn new(shared: Shared) -> Self {
        Self {
            shared,
            node_edit: None,
            cloud_edit: None,
            relative: TrsFields::IDENTITY,
            floor_at_zero: false,
            level_note: None,
        }
    }
}

impl TransformPanel {
    fn cloud_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let current = ctx.document().layers()[ctx.document().active_layer()].transform;
        if let (Some(delta), None) = (ctx.tool_preview(), self.cloud_edit) {
            let live = Trs::from_matrix_like(delta * current.matrix(), &current);
            gizmo_fields(ui, TrsFields::from_trs(live), ctx.transform().uniform_scale);
            return;
        }
        let mut fields = self
            .cloud_edit
            .map_or_else(|| TrsFields::from_trs(current), |(_, f)| f);
        let identity = Some(TrsFields::IDENTITY);
        let uniform = &mut ctx.transform_mut().uniform_scale;
        let (changed, active) = trs_fields(ui, &mut fields, identity, uniform);
        if changed {
            let start = self.cloud_edit.map_or(current, |(start, _)| start);
            self.cloud_edit = Some((start, fields));
        }
        if let Some((start, fields)) = self.cloud_edit {
            if active {
                let delta = fields.to_trs().matrix() * start.matrix().inverse();
                ctx.preview_transform(delta);
            } else {
                // The layer's transform as the fields have it, not a move
                // by their difference: see `TrsFields::onto`.
                self.cloud_edit = None;
                let transform = fields.onto(start);
                if transform != start {
                    set_layer_transform(ctx, "Transform", transform);
                }
            }
        }
        if self.cloud_edit.is_none()
            && let Some(axis) = mirror_row(ui, "the layer along its own")
        {
            let pivot = ctx.target().pivot;
            set_layer_transform(ctx, "Mirror Layer", mirrored_layer(current, axis, pivot));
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
        // The fields hold a change while it's dragged or typed, previewed,
        // and apply it when the edit ends (one undo step, as the layer's
        // fields and the gizmo do), going back to no change: values left
        // waiting for a button were easy to take for an edit made.
        let mut fields = self.relative;
        let identity = Some(TrsFields::IDENTITY);
        let (_, editing) = trs_fields(
            ui,
            &mut fields,
            identity,
            &mut ctx.transform_mut().uniform_scale,
        );
        let axes = ctx.transform().axes(&target);
        let delta = fields.delta_around(target.pivot, axes);
        self.relative = TrsFields::IDENTITY;
        if fields != TrsFields::IDENTITY {
            if editing {
                self.relative = fields;
                ctx.preview_transform(delta);
            } else {
                ctx.commit_transform(delta, "Transform Selection");
            }
        }
        if !editing && let Some(axis) = mirror_row(ui, "the selection along the") {
            let mirror = mirror_around(axis, target.pivot, axes);
            ctx.commit_transform(mirror, "Mirror Selection");
        }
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
                .on_hover_text("Also move the scene so the selection is at height 0.");
            if clicked {
                let note = self.level(ctx);
                self.level_note = Some((selected, note));
            }
        });
        if let Some((count, note)) = &mut self.level_note
            && *count == selected
        {
            ui.label(egui::RichText::new(note.as_str()).small().weak());
        }
    }

    /// The active node's transform relative to its parent: fields that the
    /// gizmo tools drive while they drag it; and where their gizmo sits on it.
    fn node_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, active: node::NodeRef) {
        let Some(layer) = active.layer(ctx.document()).cloned() else {
            return;
        };
        let Some(scene) = layer.mesh_scene() else {
            return;
        };
        let local = scene.nodes[active.node].local;
        if let Some(local) = self.shared.dragged.get() {
            self.node_edit = None;
            let uniform = ctx.transform().uniform_scale;
            gizmo_fields(ui, TrsFields::from_trs(Trs::from_matrix(local)), uniform);
        } else {
            self.node_fields(ui, ctx, active, &layer, local);
        }
        // No Reset: an imported node's transform is where its file put it
        // (a wheel on its axle), not the identity, and undo puts it back.
        ui.horizontal(|ui| {
            ui.label("Pivot");
            let mut pivot = self.shared.pivot.get();
            ui.selectable_value(&mut pivot, node::Pivot::Center, "Center")
                .on_hover_text("The gizmo at the middle of the node and the nodes under it.");
            ui.selectable_value(&mut pivot, node::Pivot::Origin, "Origin")
                .on_hover_text(
                    "The gizmo at the node's origin, which its file turns and scales it around",
                );
            self.shared.pivot.set(pivot);
        });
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
        // No defaults: an imported node's transform is where its file put
        // it, not the identity.
        let (changed, editing) = trs_fields(
            ui,
            &mut fields,
            None,
            &mut ctx.transform_mut().uniform_scale,
        );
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
        format!("Turned by {angle:.2}°")
    }
}

/// The Mirror row: X, Y and Z buttons that mirror `what` ("the selection
/// along") along an axis, through its center. Returns the axis clicked.
fn mirror_row(ui: &mut egui::Ui, what: &str) -> Option<usize> {
    let hints = ["X", "Y", "Z"].map(|a| format!("Mirror {what} {a} axis, through its center"));
    widgets::xyz_buttons(ui, "Mirror", true, hints.each_ref().map(String::as_str))
}

/// A mirror along axis `axis` (0 for X) of `axes`, through `pivot`.
fn mirror_around(axis: usize, pivot: Vec3, axes: Quat) -> Mat4 {
    let mut flip = Vec3::ONE;
    flip[axis] = -1.0;
    let frame = Mat4::from_rotation_translation(axes, pivot);
    frame * Mat4::from_scale(flip) * frame.inverse()
}

/// `layer` mirrored along its own axis `axis` through the world point
/// `pivot`: that scale's sign flips, the rotation stays, and the layer
/// moves so `pivot` stays put. (Composing matrices and decomposing the
/// product would give the same mirror back as a negative X scale and a
/// half turn.)
fn mirrored_layer(layer: Trs, axis: usize, pivot: Vec3) -> Trs {
    let mut mirrored = layer;
    mirrored.scale[axis] = -layer.scale[axis];
    // M' p = M F p must hold at pivot's local point c, so the translation
    // moves by M c − M' c.
    let c = layer.matrix().inverse().transform_point3(pivot);
    mirrored.translation += pivot - mirrored.matrix().transform_point3(c);
    mirrored
}

/// Sets the active layer's transform to `transform`, one undo step named
/// `name`.
fn set_layer_transform(ctx: &mut EditorContext<'_>, name: &str, transform: Trs) {
    let layer = ctx.document().active_layer();
    let change = LayerChange::Transform(transform);
    ctx.edit(name, Edit::ChangeLayer { layer, change });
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
        Some("Exact position, rotation and scale of the selection or layer.")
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

    fn save_settings(&self) -> Option<String> {
        Some(self.shared.pivot.get().key().into())
    }

    fn load_settings(&mut self, saved: &str) {
        if let Some(pivot) = node::Pivot::from_key(saved) {
            self.shared.pivot.set(pivot);
        }
    }

    /// The active node's box, as it's dragged or typed in: an object
    /// without handles is outlined.
    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some(active) = node::NodeRef::active(ctx.active_object()) else {
            return false;
        };
        let Some(layer) = active.layer(ctx.document()) else {
            return false;
        };
        let edited = self
            .node_edit
            .filter(|(n, _)| *n == active)
            .map(|(_, fields)| fields.to_trs().matrix());
        let layer = match self.shared.dragged.get().or(edited) {
            Some(local) => node::with_local(layer, active.node, local),
            None => layer.clone(),
        };
        if let Some(scene) = layer.mesh_scene()
            && let Some(bounds) = node::subtree_bounds(&layer, scene, active.node)
        {
            node::draw_box(ctx, bounds, &scene.nodes[active.node].name);
        }
        false
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Section(Section {
            applies_to: AppliesTo::LAYERS | AppliesTo::MESH_NODES,
            ..Section::new(SectionGroup::Placement)
        })
    }

    /// With a selection, that it moves the selection rather than the
    /// layer. How much is selected is the selection bar's to say.
    fn summary(&self, ctx: &EditorContext<'_>) -> Option<String> {
        let layer = node::NodeRef::active(ctx.active_object()).is_none();
        (layer && ctx.target().is_selection()).then(|| "The selection".into())
    }

    /// With a selection, a field being edited; else the active layer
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

    fn can_reset(&self) -> bool {
        true
    }

    /// With a selection, the field being edited back to no change; else the active layer back
    /// where it was loaded. (Never asked for a node, which isn't
    /// [`Self::edited`].)
    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        if ctx.target().is_selection() {
            self.relative = TrsFields::IDENTITY;
            return;
        }
        set_layer_transform(ctx, "Reset Placement", Trs::IDENTITY);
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
                egui::RichText::new("Changes apply to the selection, around its center.")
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
