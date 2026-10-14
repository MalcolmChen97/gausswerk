//! Move, rotate and scale: gizmo tools and a panel for numeric input.
//!
//! Both work on world-space deltas. The app previews a delta while it is being
//! edited and applies it as one undoable command when the edit ends, to the
//! selection, or to the whole cloud if nothing is selected.

use glam::{EulerRot, Mat4, Quat, Vec3};
use gw_core::Trs;
use gw_plugin_api::egui::{self, DragValue};
use gw_plugin_api::{EditorContext, Panel, Tool, ToolContext, TransformTarget};
use transform_gizmo_egui::config::GizmoModeKind;
use transform_gizmo_egui::math::Transform;
use transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoExt as _, GizmoMode, GizmoOrientation, GizmoVisuals,
};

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
}

impl TransformTool {
    pub fn new(kind: TransformKind) -> Self {
        Self {
            kind,
            gizmo: Gizmo::default(),
            drag: None,
        }
    }
}

/// glam (column-major, f32) to the gizmo's row-major f64 matrices.
fn row_matrix(m: Mat4) -> mint::RowMatrix4<f64> {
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

fn gizmo_transform(translation: Vec3, rotation: Quat) -> Transform {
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

fn matrix(t: &Transform) -> Mat4 {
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

impl Tool for TransformTool {
    fn name(&self) -> &str {
        match self.kind {
            TransformKind::Move => "Move",
            TransformKind::Rotate => "Rotate",
            TransformKind::Scale => "Scale",
        }
    }

    /// W/E/R, as in Maya, 3ds Max, Unity and Unreal.
    fn shortcut(&self) -> Option<egui::Key> {
        Some(match self.kind {
            TransformKind::Move => egui::Key::W,
            TransformKind::Rotate => egui::Key::E,
            TransformKind::Scale => egui::Key::R,
        })
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new(
                "Drag the gizmo. Acts on the selection, or on the whole cloud if nothing \
                 is selected. Use the Transform panel for exact values.",
            )
            .small()
            .weak(),
        );
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let kind = match self.kind {
            TransformKind::Move => GizmoModeKind::Translate,
            TransformKind::Rotate => GizmoModeKind::Rotate,
            TransformKind::Scale => GizmoModeKind::Scale,
        };
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view.view),
            projection_matrix: row_matrix(ctx.view.proj),
            viewport: ctx.response.rect,
            modes: GizmoMode::all_from_kind(kind),
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui.ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 90.0,
                ..Default::default()
            },
            ..Default::default()
        });

        let target = ctx.target;
        let current = self.drag.map_or_else(
            || gizmo_transform(target.pivot, target.orientation),
            |(_, now)| now,
        );
        let delta = |(start, now): (Transform, Transform)| matrix(&now) * matrix(&start).inverse();
        let dragging = ctx.ui.input(|i| i.pointer.primary_down());

        match self.gizmo.interact(ctx.ui, &[current]) {
            Some((_, new)) => {
                let start = self.drag.map_or(current, |(start, _)| start);
                self.drag = Some((start, new[0]));
                ctx.preview_transform(delta((start, new[0])));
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
    }
}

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
    /// then move).
    fn delta_around(&self, pivot: Vec3) -> Mat4 {
        Mat4::from_translation(self.translation + pivot)
            * Mat4::from_quat(self.rotation())
            * Mat4::from_scale(self.scale)
            * Mat4::from_translation(-pivot)
    }
}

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
    for value in [&mut v.x, &mut v.y, &mut v.z] {
        let r = ui.add_sized(
            [54.0, 18.0],
            DragValue::new(value)
                .speed(speed)
                .suffix(suffix)
                .max_decimals(4),
        );
        changed |= r.changed();
        active |= r.dragged() || r.has_focus();
    }
    ui.end_row();
    (changed, active)
}

/// Numeric transform input.
///
/// With nothing selected it edits the cloud's transform directly. With a
/// selection it builds a relative transform (around the selection's center)
/// that is previewed live and applied with a button.
pub struct TransformPanel {
    /// Cloud transform being edited: the value when editing started, and now.
    cloud_edit: Option<(Trs, TrsFields)>,
    /// Pending relative transform for the selection.
    relative: TrsFields,
    uniform_scale: bool,
}

impl Default for TransformPanel {
    fn default() -> Self {
        Self {
            cloud_edit: None,
            relative: TrsFields::IDENTITY,
            uniform_scale: true,
        }
    }
}

impl TransformPanel {
    /// Edits all three fields; returns (changed, still being edited).
    fn fields(&mut self, ui: &mut egui::Ui, fields: &mut TrsFields) -> (bool, bool) {
        let before_scale = fields.scale;
        let mut changed = false;
        let mut active = false;
        egui::Grid::new("transform fields")
            .num_columns(4)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                for axis in ["X", "Y", "Z"] {
                    ui.vertical_centered(|ui| ui.label(egui::RichText::new(axis).weak()));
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
        if self.uniform_scale && fields.scale != before_scale {
            // Apply the edited component's ratio to all three.
            let ratio = (fields.scale / before_scale).to_array();
            let r = ratio
                .into_iter()
                .find(|r| r.is_finite() && (*r - 1.0).abs() > 1e-7)
                .unwrap_or(1.0);
            fields.scale = before_scale * r;
        }
        ui.checkbox(&mut self.uniform_scale, "Uniform scale");
        (changed, active)
    }

    fn cloud_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let current = ctx.document.transform;
        let mut fields = self
            .cloud_edit
            .map_or_else(|| TrsFields::from_trs(current), |(_, f)| f);
        let (changed, active) = self.fields(ui, &mut fields);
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
        let mut fields = self.relative;
        self.fields(ui, &mut fields);
        self.relative = fields;
        let delta = fields.delta_around(target.pivot);
        let pending = fields != TrsFields::IDENTITY;
        if pending {
            ctx.preview_transform(delta);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(pending, egui::Button::new("Apply"))
                .clicked()
            {
                ctx.commit_transform(delta, "Transform Selection");
                self.relative = TrsFields::IDENTITY;
            }
            if ui
                .add_enabled(pending, egui::Button::new("Clear"))
                .clicked()
            {
                self.relative = TrsFields::IDENTITY;
            }
        });
    }
}

impl Panel for TransformPanel {
    fn title(&self) -> &str {
        "Transform"
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let target = ctx.target;
        if target.selected == 0 {
            ui.label(egui::RichText::new("Whole cloud").strong());
            self.relative = TrsFields::IDENTITY;
            self.cloud_ui(ui, ctx);
        } else {
            ui.label(egui::RichText::new(format!("{} selected splats", target.selected)).strong());
            ui.label(
                egui::RichText::new("Relative to the selection's center; preview, then Apply.")
                    .small()
                    .weak(),
            );
            self.cloud_edit = None;
            self.selection_ui(ui, ctx, target);
        }
        let p = target.pivot;
        ui.label(
            egui::RichText::new(format!("Pivot: {:.3}, {:.3}, {:.3}", p.x, p.y, p.z))
                .small()
                .weak(),
        );
    }
}
