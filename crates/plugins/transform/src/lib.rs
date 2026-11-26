//! Move, rotate and scale: gizmo tools and a panel for numeric input.
//!
//! Both work on world-space deltas. The app previews a delta while it is being
//! edited and applies it as one undoable command when the edit ends, to the
//! selection, or to the whole cloud if nothing is selected.

use glam::{EulerRot, Mat4, Quat, Vec3};
use gw_core::Trs;
use gw_core::scene_setup::{SceneMove, SetLayerTransforms, flat_normal};
use gw_plugin_api::egui::{self, DragValue};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    EditorContext, Panel, PanelCategory, SharedOptions, Tool, ToolContext, ToolGroup, ToolKey,
    TransformTarget, glam, gw_core, icons,
};
use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::widgets;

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
        registry.register_panel(TransformPanel::default());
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
             is selected{extra} · Transform panel: exact values"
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

/// The smallest scale the Transform panel's fields go down to.
const MIN_FIELD_SCALE: f32 = 1e-4;

/// Translation, rotation (Euler XYZ, degrees) and scale as edited in the UI.
#[derive(Clone, Copy, PartialEq)]
struct TrsFields {
    translation: Vec3,
    rotation_deg: Vec3,
    scale: Vec3,
}

impl TrsFields {
    const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation_deg: Vec3::ZERO,
        scale: Vec3::ONE,
    };

    fn from_trs(t: Trs) -> Self {
        let (x, y, z) = t.rotation.to_euler(EulerRot::XYZ);
        Self {
            translation: t.translation,
            // `+ 0.0` turns -0.0 into 0.0, which would otherwise show as "-0.0°".
            rotation_deg: Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI) + Vec3::ZERO,
            scale: t.scale,
        }
    }

    fn rotation(&self) -> Quat {
        let r = self.rotation_deg * (std::f32::consts::PI / 180.0);
        Quat::from_euler(EulerRot::XYZ, r.x, r.y, r.z)
    }

    fn to_trs(self) -> Trs {
        Trs {
            translation: self.translation,
            rotation: self.rotation(),
            scale: self.scale,
        }
    }

    /// The fields as a relative transform around `pivot` (scale, then rotate,
    /// then move), measured along the axes of `axes`.
    fn delta_around(&self, pivot: Vec3, axes: Quat) -> Mat4 {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        frame * self.to_trs().matrix() * frame.inverse()
    }
}

/// Size of one X, Y or Z field in the transform grid.
const FIELD_SIZE: [f32; 2] = [54.0, 18.0];

/// Shows editable XYZ fields. Returns (changed, still being edited).
fn vec3_row(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut Vec3,
    speed: f64,
    suffix: &str,
) -> (bool, bool) {
    let mut changed = false;
    let mut active = false;
    ui.label(label);
    for (axis, value) in [&mut v.x, &mut v.y, &mut v.z].into_iter().enumerate() {
        let r = ui.add_sized(
            FIELD_SIZE,
            DragValue::new(value)
                .speed(speed)
                .suffix(suffix)
                .max_decimals(4),
        );
        gw_plugin_kit::widgets::axis_stripe(ui, &r, axis);
        changed |= r.changed();
        active |= r.dragged() || r.has_focus();
    }
    ui.end_row();
    (changed, active)
}

/// Numeric transform input, linked to the gizmo tools.
///
/// With nothing selected it edits the active layer's transform directly. With a
/// selection it builds a relative transform (around the selection's center)
/// that is previewed live and applied with a button. While a gizmo is being
/// dragged, the fields show its transform live.
pub struct TransformPanel {
    /// Cloud transform being edited: the value when editing started, and now.
    cloud_edit: Option<(Trs, TrsFields)>,
    /// Pending relative transform for the selection.
    relative: TrsFields,
    /// Level Scene also puts the selected floor at height 0.
    floor_at_zero: bool,
    /// What Level Scene did, for the selection of this many splats.
    level_note: Option<(usize, String)>,
}

impl Default for TransformPanel {
    fn default() -> Self {
        Self {
            cloud_edit: None,
            relative: TrsFields::IDENTITY,
            floor_at_zero: false,
            level_note: None,
        }
    }
}

impl TrsFields {
    /// Splits a transform around `pivot` back into fields, the inverse of
    /// [`TrsFields::delta_around`].
    fn around(delta: Mat4, pivot: Vec3, axes: Quat) -> Self {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        Self::from_trs(Trs::from_matrix(frame.inverse() * delta * frame))
    }
}

/// Edits all three rows; returns (changed, still being edited). `uniform`
/// is the shared uniform-scale setting.
fn trs_fields(ui: &mut egui::Ui, fields: &mut TrsFields, uniform: &mut bool) -> (bool, bool) {
    let before_scale = fields.scale;
    let mut changed = false;
    let mut active = false;
    egui::Grid::new("transform fields")
        .num_columns(4)
        .spacing([6.0, 4.0])
        .show(ui, |ui| {
            ui.label("");
            // Each header is centred in a cell as wide as the fields below
            // it. (Not `vertical_centered`: a Grid gives its last column
            // everything up to the panel's right edge, so "Z" would be
            // centred in that instead of over its column.)
            for axis in ["X", "Y", "Z"] {
                ui.add_sized(
                    [FIELD_SIZE[0], 0.0],
                    egui::Label::new(egui::RichText::new(axis).weak()),
                );
            }
            ui.end_row();
            for (c, a) in [
                vec3_row(ui, "Position", &mut fields.translation, 0.01, ""),
                vec3_row(ui, "Rotation", &mut fields.rotation_deg, 0.5, "°"),
                vec3_row(ui, "Scale", &mut fields.scale, 0.005, ""),
            ] {
                changed |= c;
                active |= a;
            }
        });
    if *uniform && fields.scale != before_scale {
        // Apply the edited component's ratio to all three.
        let ratio = (fields.scale / before_scale).to_array();
        let r = ratio
            .into_iter()
            .find(|r| r.is_finite() && (*r - 1.0).abs() > 1e-7)
            .unwrap_or(1.0);
        fields.scale = before_scale * r;
    }
    if fields.scale != before_scale {
        fields.scale = keep_off_zero(fields.scale, before_scale);
    }
    ui.checkbox(uniform, "Uniform scale").on_hover_text(
        "Editing one scale field changes all three. (On the scale gizmo, use the \
             center dot or the outer ring to scale uniformly.)",
    );
    (changed, active)
}

/// `scale` after an edit from `before`, with each factor kept at least
/// [`MIN_FIELD_SCALE`] from zero and on its old side of it: a flattened
/// transform can't be undone, and inverting it to edit it further gives
/// infinities. (A NaN has no sign that matches, so it ends up clamped too.)
fn keep_off_zero(scale: Vec3, before: Vec3) -> Vec3 {
    let keep = |s: f32, before: f32| {
        if s.abs() < MIN_FIELD_SCALE || s.signum() != before.signum() {
            MIN_FIELD_SCALE.copysign(before)
        } else {
            s
        }
    };
    Vec3::new(
        keep(scale.x, before.x),
        keep(scale.y, before.y),
        keep(scale.z, before.z),
    )
}

/// Shows fields a gizmo drag is driving: read-only until the drag ends.
fn gizmo_fields(ui: &mut egui::Ui, mut fields: TrsFields, mut uniform: bool) {
    ui.add_enabled_ui(false, |ui| trs_fields(ui, &mut fields, &mut uniform));
    ui.label(egui::RichText::new("Gizmo in use…").small().weak());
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
        if let Some((count, note)) = &self.level_note
            && *count == selected
        {
            ui.label(egui::RichText::new(note).small().weak());
        }
    }

    /// Levels the scene to the selection; returns what happened.
    fn level(&self, ctx: &mut EditorContext<'_>) -> String {
        let Some(stats) = ctx.document().selection_stats() else {
            return "Nothing selected".into();
        };
        let Some(normal) = flat_normal(stats.covariance) else {
            return "The selection isn't flat: select a patch of floor".into();
        };
        let up = ctx.camera().up_frame * Vec3::Y;
        let levelling = SceneMove::level(normal, stats.mean, up, self.floor_at_zero);
        let angle = levelling.angle_degrees();
        if angle < 1e-3 && levelling.translation.length() < 1e-6 {
            return "Already level".into();
        }
        ctx.execute(SetLayerTransforms::moving(
            ctx.document(),
            &levelling,
            "Level Scene",
        ));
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
        "Transform"
    }

    fn icon(&self) -> &str {
        icons::ARROWS_OUT_CARDINAL
    }

    fn hint(&self) -> Option<&str> {
        Some("Exact position, rotation and scale of the selection or layer")
    }

    fn keywords(&self) -> &[&str] {
        &[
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

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let target = ctx.target();
        if !target.is_selection() {
            let layer = &ctx.document().layers()[ctx.document().active_layer()].name;
            ui.label(egui::RichText::new(format!("Layer: {layer}")).strong());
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The X, Y and Z headers sit over their columns, Z (the grid's last
    /// column) too, in a panel much wider than the grid.
    #[test]
    fn axis_headers_are_centred_over_their_fields() {
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 400.0),
            )),
            ..Default::default()
        };
        let mut output = None;
        // A Grid sizes its columns from the previous pass: run it twice.
        for _ in 0..2 {
            let mut out = ctx.run_ui(input(), |ui| {
                let mut fields = TrsFields::IDENTITY;
                trs_fields(ui, &mut fields, &mut false);
            });
            // No renderer takes the font atlas: dropping it unhandled panics.
            out.textures_delta.clear();
            output = Some(out);
        }
        // The centre x of each painted text, by its text.
        let centres = |text: &str| -> Vec<f32> {
            let mut xs: Vec<(f32, f32)> = output
                .as_ref()
                .unwrap()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        let rect = t.visual_bounding_rect();
                        Some((rect.center().y, rect.center().x))
                    }
                    _ => None,
                })
                .collect();
            xs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            xs.into_iter().map(|(_, x)| x).collect()
        };
        let headers = [centres("X"), centres("Y"), centres("Z")].map(|c| c[0]);
        // The Position row is the first row of zeros.
        let fields = &centres("0.00")[..3];
        for (header, field) in headers.iter().zip(fields) {
            assert!(
                (header - field).abs() < 2.0,
                "header at x {header}, its field at x {field}"
            );
        }
    }

    #[test]
    fn scale_fields_stop_short_of_zero() {
        let before = Vec3::new(0.5, -2.0, 1.0);
        let after = keep_off_zero(Vec3::new(0.0, 0.3, f32::NAN), before);
        assert_eq!(
            after,
            Vec3::new(MIN_FIELD_SCALE, -MIN_FIELD_SCALE, MIN_FIELD_SCALE)
        );
        // Ordinary edits, mirrored ones included, pass unchanged.
        let edit = Vec3::new(0.25, -3.0, 1e-3);
        assert_eq!(keep_off_zero(edit, before), edit);
    }

    #[test]
    fn relative_fields_round_trip() {
        let fields = TrsFields {
            translation: Vec3::new(1.0, -2.0, 0.5),
            rotation_deg: Vec3::new(10.0, 20.0, -30.0),
            scale: Vec3::splat(1.5),
        };
        let pivot = Vec3::new(3.0, 4.0, 5.0);
        let axes = Quat::from_euler(EulerRot::XYZ, 0.3, -0.2, 0.9);
        let back = TrsFields::around(fields.delta_around(pivot, axes), pivot, axes);
        assert!((back.translation - fields.translation).length() < 1e-4);
        assert!((back.rotation_deg - fields.rotation_deg).length() < 1e-2);
        assert!((back.scale - fields.scale).length() < 1e-4);
    }
}
