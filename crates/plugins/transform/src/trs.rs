//! Position, rotation and scale fields: the X, Y and Z rows the Placement
//! section edits, with the transform they stand for.

use gw_plugin_api::glam::{Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::Trs;
use gw_plugin_kit::form::{Draft, Field, Form};
use gw_plugin_kit::widgets;

/// Translation, rotation (Euler XYZ, degrees) and scale as edited in the UI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrsFields {
    pub translation: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl TrsFields {
    pub(crate) const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation_deg: Vec3::ZERO,
        scale: Vec3::ONE,
    };

    pub(crate) fn from_trs(t: Trs) -> Self {
        Self {
            translation: t.translation,
            rotation_deg: widgets::euler_degrees(t.rotation),
            scale: t.scale,
        }
    }

    pub(crate) fn rotation(&self) -> Quat {
        widgets::from_euler_degrees(self.rotation_deg)
    }

    /// The transform the fields stand for, edited from `base`: a part
    /// they leave as `base` shows it stays exactly `base`'s, and a part
    /// changed in them is taken as given. Going through a matrix instead
    /// (`to_trs` times `base` inverted, applied to `base`) gives every part
    /// back a few ulps off, so a reset wouldn't land on its default, and a
    /// turn read back from degrees comes out a hair off.
    pub(crate) fn onto(self, base: Trs) -> Trs {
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

    pub(crate) fn to_trs(self) -> Trs {
        Trs {
            translation: self.translation,
            rotation: self.rotation(),
            scale: self.scale,
        }
    }

    /// The fields as a relative transform around `pivot` (scale, then rotate,
    /// then move), measured along the axes of `axes`.
    pub(crate) fn delta_around(&self, pivot: Vec3, axes: Quat) -> Mat4 {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        frame * self.to_trs().matrix() * frame.inverse()
    }
}

impl TrsFields {
    /// Splits a transform around `pivot` back into fields, the inverse of
    /// [`TrsFields::delta_around`].
    pub(crate) fn around(delta: Mat4, pivot: Vec3, axes: Quat) -> Self {
        let frame = Mat4::from_rotation_translation(axes, pivot);
        Self::from_trs(Trs::from_matrix(frame.inverse() * delta * frame))
    }
}

/// Writes the three lines for `value`, each with a ↺ while it isn't at its
/// `default`, and the switch that has a scale change all three, `uniform`
/// ([`gw_plugin_api::TransformSettings::uniform_scale`]). Says what the lines
/// made of `value`.
pub(crate) fn trs_lines(
    form: &mut Form,
    (value, default): (&TrsFields, Option<TrsFields>),
    uniform: &mut bool,
) -> Draft<TrsFields> {
    let draft = form.draft(value, |form, fields| {
        let of = |part: fn(TrsFields) -> Vec3| default.map(part);
        let position = Field::new(&mut fields.translation, of(|d| d.translation));
        form.xyz("Position", position).headed();
        let rotation = Field::new(&mut fields.rotation_deg, of(|d| d.rotation_deg));
        form.xyz("Rotation", rotation).unit("°").speed(0.5);
        let scale = Field::new(&mut fields.scale, of(|d| d.scale));
        form.xyz("Scale", scale).speed(0.005).scales(*uniform);
    });
    form.checkbox("Uniform scale", uniform).hint(
        "Editing one scale field changes all three. (On the scale gizmo, use the center dot or \
         the outer ring to scale uniformly.)",
    );
    draft
}

/// Writes `value` as a gizmo's drag has it, greyed out until that ends.
pub(crate) fn dragged_lines(form: &mut Form, value: TrsFields, uniform: bool) {
    let mut lines = [
        ("Position", value.translation, ""),
        ("Rotation", value.rotation_deg, "°"),
        ("Scale", value.scale, ""),
    ];
    for (k, (name, part, unit)) in lines.iter_mut().enumerate() {
        let line = form.xyz(name, part).unit(unit).enabled(false);
        if k == 0 {
            line.headed();
        }
    }
    form.checkbox("Uniform scale", &mut { uniform })
        .enabled(false);
    form.note("Gizmo in use…");
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::egui;
    use gw_plugin_api::glam::EulerRot;
    use gw_plugin_kit::form;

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
                form::show(ui, |form| {
                    let fields = (&TrsFields::IDENTITY, None);
                    let _ = trs_lines(form, fields, &mut false);
                });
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
