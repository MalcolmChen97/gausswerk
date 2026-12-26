//! Move, rotate and scale: gizmo tools and the Placement section for
//! numeric input. They act on the selection if there is one, otherwise on
//! the active object: a layer, a node of a mesh layer (`node.rs`) or a crop
//! volume (`object.rs`). The section outlines the active node, and a layer
//! that becomes active (`outline.rs`).
//!
//! Both work on world-space deltas, previewed while edited and made one
//! undoable edit when the edit ends.

mod node;
mod object;
mod outline;
mod trs;

use std::cell::Cell;
use std::rc::Rc;

use glam::{Mat4, Quat, Vec3};
use gw_core::{Edit, LayerChange, Trs};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    ActiveObject, AppliesTo, EditorContext, Panel, PanelAbout, PanelKind, Role, Section,
    SectionGroup, SectionRow, SharedOptions, Tool, ToolAbout, ToolContext, ToolKey,
    TransformTarget, egui, glam, gw_core, icons,
};
use gw_plugin_kit::form::{self, Draft, Form};
use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::overlay::{HANDLE_REACH, to_screen};

use self::trs::{TrsFields, dragged_lines, trs_lines};

/// The Transform plugin.
pub struct TransformPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    TransformPlugin
}

impl gw_plugin_api::Plugin for TransformPlugin {
    fn id(&self) -> &str {
        "gausswerk.transform"
    }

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
            None if done => ctx.commit_transform(delta, self.about().name),
            None => {
                let moved = ctx.target().moved(delta);
                ctx.preview(moved);
            }
            Some(o) => {
                let edit = o.edit(ctx.document(), delta);
                self.shared.dragged.set(match &edit {
                    Edit::ChangeLayer {
                        change: LayerChange::NodeTransform { local, .. },
                        ..
                    } if !done => Some(*local),
                    _ => None,
                });
                if done {
                    ctx.edit(o.edit_name(self.kind), edit);
                } else {
                    ctx.preview(edit);
                }
            }
        }
    }
}

impl Tool for TransformTool {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            // W/E/R, as in Maya, 3ds Max, Unity and Unreal.
            shortcut: Some(match self.kind {
                TransformKind::Move => egui::Key::W,
                TransformKind::Rotate => egui::Key::E,
                TransformKind::Scale => egui::Key::R,
            }),
            icon: match self.kind {
                TransformKind::Move => icons::ARROWS_OUT_CARDINAL,
                TransformKind::Rotate => icons::ARROW_CLOCKWISE,
                TransformKind::Scale => icons::ARROWS_OUT,
            },
            role: Role::Transform,
            description: match self.kind {
                TransformKind::Move => "Moves the selection, or the active object, with a gizmo.",
                TransformKind::Rotate => "Turns the selection, or the active object, with a gizmo.",
                TransformKind::Scale => "Scales the selection, or the active object, with a gizmo.",
            },
            help: match self.kind {
                TransformKind::Move => {
                    "Drag the gizmo to move the selection, or the active layer or object when \
                     nothing is selected. Hold D to change the gizmo's own axes. The Placement \
                     section takes exact numbers."
                }
                TransformKind::Rotate | TransformKind::Scale => "",
            },
            keywords: match self.kind {
                TransformKind::Move => &["translate", "grab", "position", "gizmo"],
                TransformKind::Rotate => &["turn", "orient", "spin", "gizmo"],
                TransformKind::Scale => &["resize", "size", "gizmo"],
            },
            shared_options: SharedOptions::TRANSFORM,
            order: match self.kind {
                TransformKind::Move => 0,
                TransformKind::Rotate => 10,
                TransformKind::Scale => 20,
            },
            ..match self.kind {
                TransformKind::Move => ToolAbout::new("move", "Move"),
                TransformKind::Rotate => ToolAbout::new("rotate", "Rotate"),
                TransformKind::Scale => ToolAbout::new("scale", "Scale"),
            }
        }
    }

    fn instructions(&self) -> Option<String> {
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
/// It has the active layer's transform, or that of an active mesh node
/// relative to its parent. With a selection, it has a move of that around its
/// center, which starts over from none after each edit. What's dragged or
/// typed is previewed, and one undo step once the field is let go. While a
/// gizmo is being dragged, the fields show its transform live.
pub struct TransformPanel {
    /// The active node's transform while a gizmo drags it, and the node
    /// pivot, shared with the gizmo tools.
    shared: Shared,
    /// The fields as the user has them while they're at one, and of what.
    held: Option<(ActiveObject, TrsFields)>,
    /// The outline of a layer that becomes active.
    outline: outline::LayerOutline,
}

impl TransformPanel {
    fn new(shared: Shared) -> Self {
        Self {
            shared,
            held: None,
            outline: outline::LayerOutline::default(),
        }
    }

    /// The active node's transform as it shows now, while it's dragged by a
    /// gizmo or a field.
    fn shown_node(&self, active: ActiveObject) -> Option<Mat4> {
        let held = self.held.filter(|(object, _)| *object == active);
        let held = held.map(|(_, fields)| fields.to_trs().matrix());
        self.shared.dragged.get().or(held)
    }
}

/// The active layer's transform. `gizmo` is what a gizmo previews on it.
/// Returns what the user holds a field at.
fn layer_lines(
    form: &mut Form,
    ctx: &mut EditorContext<'_>,
    gizmo: Option<Mat4>,
) -> Option<TrsFields> {
    let current = ctx.document().layers()[ctx.document().active_layer()].transform;
    if let Some(delta) = gizmo {
        let live = Trs::from_matrix_like(delta * current.matrix(), &current);
        dragged_lines(
            form,
            TrsFields::from_trs(live),
            ctx.transform().uniform_scale,
        );
        return None;
    }
    let fields = (&TrsFields::from_trs(current), Some(TrsFields::IDENTITY));
    let held = match trs_lines(form, fields, &mut ctx.transform_mut().uniform_scale) {
        Draft::Same => None,
        Draft::Held(fields) => {
            let delta = fields.to_trs().matrix() * current.matrix().inverse();
            ctx.preview(ctx.target().moved(delta));
            Some(fields)
        }
        // The layer's transform as the fields have it, not a move by their
        // difference: see `TrsFields::onto`.
        Draft::Made(fields) => {
            set_layer_transform(ctx, "Transform", fields.onto(current));
            None
        }
    };
    if let Some(axis) = mirror_line(form, "the layer along its own") {
        let mirrored = mirrored_layer(current, axis, ctx.target().pivot);
        set_layer_transform(ctx, "Mirror Layer", mirrored);
    }
    held
}

/// A move of the selection, `target`, as [`layer_lines`] has the layer's
/// transform. An edit is made as a field is let go, rather than by a button:
/// values left waiting for one are easy to take for an edit made.
fn selection_lines(
    form: &mut Form,
    ctx: &mut EditorContext<'_>,
    target: TransformTarget,
    gizmo: Option<Mat4>,
) -> Option<TrsFields> {
    if form.orientation(ctx.transform_mut(), true) {
        ctx.set_local_axes(None);
    }
    let axes = ctx.transform().axes(&target);
    if let Some(delta) = gizmo {
        let live = TrsFields::around(delta, target.pivot, axes);
        dragged_lines(form, live, ctx.transform().uniform_scale);
        return None;
    }
    let none = TrsFields::IDENTITY;
    let uniform = &mut ctx.transform_mut().uniform_scale;
    let held = match trs_lines(form, (&none, Some(none)), uniform) {
        Draft::Same => None,
        Draft::Held(fields) => {
            ctx.preview(target.moved(fields.delta_around(target.pivot, axes)));
            Some(fields)
        }
        Draft::Made(fields) => {
            let delta = fields.delta_around(target.pivot, axes);
            ctx.commit_transform(delta, "Transform Selection");
            None
        }
    };
    if let Some(axis) = mirror_line(form, "the selection along the") {
        let mirror = mirror_around(axis, target.pivot, axes);
        ctx.commit_transform(mirror, "Mirror Selection");
    }
    held
}

/// The transform of the active node, `node`, relative to its parent, as
/// [`layer_lines`] has the layer's; and where the gizmo sits on it.
fn node_lines(
    form: &mut Form,
    ctx: &mut EditorContext<'_>,
    node: node::NodeRef,
    shared: &Shared,
) -> Option<TrsFields> {
    let scene = node.layer(ctx.document())?.mesh_scene()?;
    let local = Trs::from_matrix(scene.nodes[node.node].local);
    let held = if let Some(local) = shared.dragged.get() {
        let live = TrsFields::from_trs(Trs::from_matrix(local));
        dragged_lines(form, live, ctx.transform().uniform_scale);
        None
    } else {
        // No default: an imported node's transform is where its file put it (a
        // wheel on its axle), not the identity, and undo puts it back.
        let fields = (&TrsFields::from_trs(local), None);
        let draft = trs_lines(form, fields, &mut ctx.transform_mut().uniform_scale);
        let edit = |fields: TrsFields| Edit::ChangeLayer {
            layer: node.layer,
            change: LayerChange::NodeTransform {
                node: node.node,
                local: fields.to_trs().matrix(),
            },
        };
        match draft {
            Draft::Same => None,
            Draft::Held(fields) => {
                ctx.preview(edit(fields));
                Some(fields)
            }
            Draft::Made(fields) => {
                ctx.edit("Transform Node", edit(fields));
                None
            }
        }
    };
    let mut pivot = shared.pivot.get();
    let options = [
        (
            node::Pivot::Center,
            "Center",
            "The gizmo at the middle of the node and the nodes under it.",
        ),
        (
            node::Pivot::Origin,
            "Origin",
            "The gizmo at the node's origin, which its file turns and scales it around",
        ),
    ];
    form.choice("Pivot", &mut pivot, options);
    shared.pivot.set(pivot);
    held
}

/// X, Y and Z buttons that mirror `what` ("the selection along the") along an
/// axis, through its center. Returns the axis clicked.
fn mirror_line(form: &mut Form, what: &str) -> Option<usize> {
    let hints = ["X", "Y", "Z"].map(|a| format!("Mirror {what} {a} axis, through its center"));
    form.xyz_buttons("Mirror", hints)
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

impl Panel for TransformPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::LAYERS | AppliesTo::MESH_NODES,
                ..Section::new(SectionGroup::Placement)
            }),
            icon: icons::ARROWS_OUT_CARDINAL,
            description: "Exact position, rotation and scale of the selection or layer.",
            keywords: &[
                "transform",
                "numbers",
                "position",
                "rotation",
                "scale",
                "pivot",
            ],
            order: 0,
            ..PanelAbout::new("placement", "Placement")
        }
    }

    fn save_settings(&self) -> Option<String> {
        Some(self.shared.pivot.get().key().into())
    }

    fn load_settings(&mut self, saved: &str) {
        if let Some(pivot) = node::Pivot::from_key(saved) {
            self.shared.pivot.set(pivot);
        }
    }

    /// The outline of an object without handles: the active node's box, as
    /// it's dragged or typed in, and a layer's when it becomes active.
    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let moving = self.held.is_some() || ctx.tool_preview().is_some();
        self.outline.update(ctx, moving);
        let Some(active) = node::NodeRef::active(ctx.active_object()) else {
            return false;
        };
        let Some(layer) = active.layer(ctx.document()) else {
            return false;
        };
        let layer = match self.shown_node(ctx.active_object()) {
            Some(local) => node::with_local(layer, active.node, local),
            None => layer.clone(),
        };
        if let Some(scene) = layer.mesh_scene()
            && let Some(bounds) = node::subtree_bounds(&layer, scene, active.node)
        {
            let name = &scene.nodes[active.node].name;
            outline::draw_box(ctx, bounds, Mat4::IDENTITY, name, 1.0);
        }
        false
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let node = node::NodeRef::active(ctx.active_object()).is_some();
        let selection = ctx.target().is_selection();
        // The active layer moved, turned or scaled. A selection has no transform
        // of its own, and a node's is where its file put it, which isn't a
        // default.
        let doc = ctx.document();
        let layer = doc.layers().get(doc.active_layer());
        let moved = layer.is_some_and(|layer| layer.transform != Trs::IDENTITY);
        let edited = moved && !node && !selection;
        SectionRow {
            // With a selection, that it moves the selection rather than the
            // layer. How much is selected is the selection bar's to say.
            summary: (!node && selection).then(|| "The selection".into()),
            edited,
            resettable: true,
        }
    }

    /// The active layer back where it was loaded. (Never asked for a selection
    /// or a node, which aren't edited.)
    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        set_layer_transform(ctx, "Reset Placement", Trs::IDENTITY);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let active = ctx.active_object();
        let target = ctx.target();
        // Not while a field is held: what's previewed is the field's then.
        let gizmo = ctx.tool_preview().filter(|_| self.held.is_none());
        let mut held = None;
        form::show(ui, |form| {
            held = if let Some(node) = node::NodeRef::active(active) {
                let name = format!("node {}/{}", node.layer, node.node);
                form.scope(name, |form| node_lines(form, ctx, node, &self.shared))
            } else if target.is_selection() {
                form.scope("selection", |form| {
                    selection_lines(form, ctx, target, gizmo)
                })
            } else {
                let layer = ctx.document().active_layer();
                form.scope(layer, |form| layer_lines(form, ctx, gizmo))
            };
        });
        self.held = held.map(|fields| (active, fields));
    }
}
