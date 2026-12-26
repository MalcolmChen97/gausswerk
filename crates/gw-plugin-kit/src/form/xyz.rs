//! Three numbers on one line: X, Y and Z.

use gw_plugin_api::egui::{self, Response, Ui};

use super::draw::draw_number;
use super::{Decimals, Number, Value, Xyz};
use crate::widgets::{XYZ_DECIMALS, mark_axis, xyz_header, xyz_line_of};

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
        let field = &mut self.fields[axis];
        let response = draw_number(ui, field, &mut |_, done| did = Some(done));
        if let Some(done) = did {
            send(Value::Xyz(self.values()), done);
        }
        response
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
        xyz_header(ui, true);
    }
    xyz_line_of(ui, (label, reset), |ui, axis| {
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
