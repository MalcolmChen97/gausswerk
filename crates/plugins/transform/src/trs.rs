//! Position, rotation and scale fields: the X, Y and Z rows the Transform
//! section edits, with the transform they stand for.

use gw_plugin_api::egui::{self, DragValue};
use gw_plugin_api::glam::{EulerRot, Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::Trs;

/// The smallest scale the fields go down to (see [`trs_fields`]).
pub const MIN_SCALE: f32 = 1e-4;

/// Translation, rotation (Euler XYZ, degrees) and scale as edited in the UI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrsFields {
    pub translation: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl TrsFields {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation_deg: Vec3::ZERO,
        scale: Vec3::ONE,
    };

    pub fn from_trs(t: Trs) -> Self {
        let (x, y, z) = t.rotation.to_euler(EulerRot::XYZ);
        Self {
            translation: t.translation,
            // `+ 0.0` turns -0.0 into 0.0, which would otherwise show as "-0.0°".
            rotation_deg: Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI) + Vec3::ZERO,
            scale: t.scale,
        }
    }

    pub fn rotation(&self) -> Quat {
        let r = self.rotation_deg * (std::f32::consts::PI / 180.0);
        Quat::from_euler(EulerRot::XYZ, r.x, r.y, r.z)
    }

    pub fn to_trs(self) -> Trs {
        Trs {
            translation: self.translation,
            rotation: self.rotation(),
            scale: self.scale,
        }
    }

    /// The fields as a relative transform around `pivot` (scale, then rotate,
    /// then move), measured along the axes of `axes`.
    pub fn delta_around(&self, pivot: Vec3, axes: Quat) -> Mat4 {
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
        crate::widgets::axis_stripe(ui, &r, axis);
        changed |= r.changed();
        active |= r.dragged() || r.has_focus();
    }
    ui.end_row();
    (changed, active)
}

impl TrsFields {
    /// Splits a transform around `pivot` back into fields, the inverse of
    /// [`TrsFields::delta_around`].
    pub fn around(delta: Mat4, pivot: Vec3, axes: Quat) -> Self {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        Self::from_trs(Trs::from_matrix(frame.inverse() * delta * frame))
    }
}

/// Edits all three rows; returns (changed, still being edited). `uniform`
/// is the shared uniform-scale setting
/// (`gw_plugin_api::TransformSettings::uniform_scale`). Scales stay at least
/// [`MIN_SCALE`] from zero.
pub fn trs_fields(ui: &mut egui::Ui, fields: &mut TrsFields, uniform: &mut bool) -> (bool, bool) {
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
/// [`MIN_SCALE`] from zero and on its old side of it: a flattened
/// transform can't be undone, and inverting it to edit it further gives
/// infinities. (A NaN has no sign that matches, so it ends up clamped too.)
fn keep_off_zero(scale: Vec3, before: Vec3) -> Vec3 {
    let keep = |s: f32, before: f32| {
        if s.abs() < MIN_SCALE || s.signum() != before.signum() {
            MIN_SCALE.copysign(before)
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
pub fn gizmo_fields(ui: &mut egui::Ui, mut fields: TrsFields, mut uniform: bool) {
    ui.add_enabled_ui(false, |ui| trs_fields(ui, &mut fields, &mut uniform));
    ui.label(egui::RichText::new("Gizmo in use…").small().weak());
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
        assert_eq!(after, Vec3::new(MIN_SCALE, -MIN_SCALE, MIN_SCALE));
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
