//! Three numbers on one line: X, Y and Z.

use gw_plugin_api::egui::{self, Response, Ui};

use super::draw::draw_number;
use super::{Decimals, Number, Scales, Value, Xyz};
use crate::widgets::{XYZ_DECIMALS, mark_axis, xyz_button, xyz_header, xyz_line_of};

/// How close to zero a scale gets.
const MIN_SCALE: f32 = 1e-4;

impl Xyz {
    /// Of `values`, without limits, for places and sizes in the scene until its
    /// fields say otherwise.
    pub fn new(values: [f32; 3]) -> Self {
        Self {
            fields: values.map(|value| Number {
                value: value.into(),
                min: None,
                max: None,
                speed: 0.01,
                step: None,
                decimals: Some(Decimals::AtMost(XYZ_DECIMALS as u32)),
                suffix: String::new(),
            }),
            headed: false,
            resets: true,
            scales: None,
        }
    }

    fn values(&self) -> [f32; 3] {
        self.fields.each_ref().map(|field| field.value as f32)
    }

    /// Draws the field of `axis`. What's done to it is sent as the three values.
    fn draw_field(
        &mut self,
        ui: &mut Ui,
        axis: usize,
        send: &mut impl FnMut(Value, bool),
    ) -> Response {
        let mut did = None;
        let before = self.values();
        let field = &mut self.fields[axis];
        let response = draw_number(ui, "", field, &mut |_, done| did = Some(done));
        if let Some(done) = did {
            let after = self.values();
            if let Some(scales) = self.scales
                && after != before
            {
                let scaled = scaled(before, (axis, after[axis]), scales);
                for (field, scale) in self.fields.iter_mut().zip(scaled) {
                    field.value = scale.into();
                }
            }
            send(Value::Xyz(self.values()), done);
        }
        response
    }
}

/// The scales `before` once the user made the one along `axis` `to`.
fn scaled(before: [f32; 3], (axis, to): (usize, f32), scales: Scales) -> [f32; 3] {
    let mut after = before;
    match scales {
        Scales::Apart => after[axis] = to,
        Scales::Together => {
            let ratio = to / before[axis];
            if ratio.is_finite() {
                after = before.map(|scale| scale * ratio);
            }
        }
    }
    std::array::from_fn(|k| keep_off_zero(after[k], before[k]))
}

/// `scale`, at least [`MIN_SCALE`] from zero. Taken past zero it mirrors; one that
/// lands near zero (or isn't a number) stays on the side `before` was on.
fn keep_off_zero(scale: f32, before: f32) -> f32 {
    if scale.is_finite() && scale.abs() >= MIN_SCALE {
        scale
    } else {
        MIN_SCALE.copysign(before)
    }
}

/// Draws `xyz`, named `label`, in a panel: laid out as the built-in ones'
/// [lines](crate::widgets::xyz_line) are, with a ↺ while there's a `reset`, the
/// default as text. `scope` is what its fields are drawn in. Returns whether the
/// ↺ was clicked, too.
pub(super) fn draw_xyz_line(
    ui: &mut Ui,
    (label, reset): (&str, Option<&str>),
    xyz: &mut Xyz,
    scope: impl Fn(usize) -> egui::UiBuilder,
    send: &mut impl FnMut(Value, bool),
) -> (Response, bool) {
    if xyz.headed {
        xyz_header(ui, xyz.resets);
    }
    let resets = xyz.resets;
    xyz_line_of(ui, (label, resets), reset, |ui, axis| {
        ui.scope_builder(scope(axis), |ui| xyz.draw_field(ui, axis, send))
            .inner
    })
}

/// Draws `xyz`'s fields, named `label`, in a row.
pub(super) fn draw_xyz(
    ui: &mut Ui,
    label: &str,
    xyz: &mut Xyz,
    send: &mut impl FnMut(Value, bool),
) -> Response {
    let [x, y, z] = std::array::from_fn(|axis| {
        let field = xyz.draw_field(ui, axis, send);
        mark_axis(ui, &field, label, axis);
        field
    });
    x | y | z
}

/// Draws a button for each axis, named `label`, in a row. Returns the axis clicked
/// (0 for X), too.
pub(super) fn draw_xyz_buttons(
    ui: &mut Ui,
    label: &str,
    hints: &[String; 3],
) -> (Response, Option<usize>) {
    let mut clicked = None;
    let [x, y, z] = std::array::from_fn(|axis| {
        let button = xyz_button(ui, (label, axis), None, &hints[axis]);
        if button.clicked() {
            clicked = Some(axis);
        }
        button
    });
    (x | y | z, clicked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_stop_short_of_zero() {
        let before = [0.5, -2.0, 1.0];
        let one = |axis, to| scaled(before, (axis, to), Scales::Apart);
        assert_eq!(one(0, 0.0), [MIN_SCALE, -2.0, 1.0]);
        assert_eq!(one(1, -1e-5), [0.5, -MIN_SCALE, 1.0]);
        assert_eq!(one(2, f32::NAN), [0.5, -2.0, MIN_SCALE]);
        // Others pass unchanged, mirroring ones included.
        assert_eq!(one(0, -0.25), [-0.25, -2.0, 1.0]);
        assert_eq!(one(2, 1e-3), [0.5, -2.0, 1e-3]);
    }

    #[test]
    fn scales_change_together_by_the_ratio_of_one() {
        let before = [0.5, -2.0, 1.0];
        let all = |axis, to| scaled(before, (axis, to), Scales::Together);
        assert_eq!(all(0, 1.0), [1.0, -4.0, 2.0]);
        assert_eq!(all(1, 1.0), [-0.25, 1.0, -0.5]);
        assert_eq!(all(2, 0.0), [MIN_SCALE, -MIN_SCALE, MIN_SCALE]);
    }
}
