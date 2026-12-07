//! Position, rotation and scale fields: the X, Y and Z rows the Placement
//! section edits, with the transform they stand for.

use gw_plugin_api::egui;
use gw_plugin_api::glam::{EulerRot, Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::Trs;
use gw_plugin_kit::widgets;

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

    /// The transform the fields stand for, edited from `base`: a part
    /// they leave as `base` shows it stays exactly `base`'s, and a part
    /// changed in them is taken as given. Going through a matrix instead
    /// (`to_trs` times `base` inverted, applied to `base`) gives every part
    /// back a few ulps off, so a reset wouldn't land on its default, and a
    /// turn read back from degrees comes out a hair off.
    pub fn onto(self, base: Trs) -> Trs {
        let shown = Self::from_trs(base);
        Trs {
            translation: if self.translation == shown.translation {
                base.translation
            } else {
                self.translation
            },
            rotation: if self.rotation_deg == shown.rotation_deg {
                base.rotation
            } else {
                self.rotation()
            },
            scale: if self.scale == shown.scale {
                base.scale
            } else {
                self.scale
            },
        }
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

impl TrsFields {
    /// Splits a transform around `pivot` back into fields, the inverse of
    /// [`TrsFields::delta_around`].
    pub fn around(delta: Mat4, pivot: Vec3, axes: Quat) -> Self {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        Self::from_trs(Trs::from_matrix(frame.inverse() * delta * frame))
    }
}

/// Edits all three rows; returns (changed, still being edited). With
/// `defaults`, each row ends in a reset button while it differs from them.
/// `uniform` is the shared uniform-scale setting
/// (`gw_plugin_api::TransformSettings::uniform_scale`). Scales stay at least
/// [`MIN_SCALE`] from zero.
pub fn trs_fields(
    ui: &mut egui::Ui,
    fields: &mut TrsFields,
    defaults: Option<TrsFields>,
    uniform: &mut bool,
) -> (bool, bool) {
    let before_scale = fields.scale;
    widgets::xyz_header(ui, defaults.is_some());
    let rows = [
        widgets::xyz_line(
            ui,
            "Position",
            (&mut fields.translation, defaults.map(|d| d.translation)),
            0.01,
            "",
        ),
        widgets::xyz_line(
            ui,
            "Rotation",
            (&mut fields.rotation_deg, defaults.map(|d| d.rotation_deg)),
            0.5,
            "°",
        ),
        widgets::xyz_line(
            ui,
            "Scale",
            (&mut fields.scale, defaults.map(|d| d.scale)),
            0.005,
            "",
        ),
    ];
    let changed = rows.iter().any(|r| r.changed);
    let active = rows.iter().any(|r| r.editing);
    // A reset sets all three to the default; only a field typed or dragged
    // spreads its ratio.
    if *uniform && !rows[2].reset && fields.scale != before_scale {
        // Apply the edited component's ratio to all three.
        let ratio = (fields.scale / before_scale).to_array();
        let r = ratio
            .into_iter()
            .find(|r| r.is_finite() && (*r - 1.0).abs() > 1e-7)
            .unwrap_or(1.0);
        fields.scale = before_scale * r;
    }
    // A reset's scale is the default's, of whichever sign.
    if !rows[2].reset && fields.scale != before_scale {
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
    ui.add_enabled_ui(false, |ui| trs_fields(ui, &mut fields, None, &mut uniform));
    ui.label(egui::RichText::new("Gizmo in use…").small().weak());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The X, Y and Z headers sit over their fields, in a wide panel.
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
                trs_fields(ui, &mut fields, None, &mut false);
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

    /// A part reset to its default is exactly it; a part left alone is
    /// exactly what it was.
    #[test]
    fn fields_onto_a_transform_keep_what_they_dont_change() {
        let base = Trs {
            translation: Vec3::new(0.3, 0.1, 0.0),
            rotation: Quat::from_euler(EulerRot::XYZ, 0.2, 0.5, 0.1),
            scale: Vec3::splat(1.3),
        };
        let mut fields = TrsFields::from_trs(base);
        fields.translation = Vec3::ZERO;
        let moved = fields.onto(base);
        assert_eq!(moved.translation, Vec3::ZERO);
        assert_eq!((moved.rotation, moved.scale), (base.rotation, base.scale));
        fields.rotation_deg = Vec3::ZERO;
        assert_eq!(fields.onto(base).rotation, Quat::IDENTITY);
        assert_eq!(
            TrsFields::from_trs(fields.onto(base)).rotation_deg,
            Vec3::ZERO
        );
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
