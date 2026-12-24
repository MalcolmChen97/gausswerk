//! Menu items that go by what the app says of the scene besides the
//! document: a turn around what transforms act on (Turn a Quarter), a
//! measurement to what the camera looks at (Measure from the Camera), the
//! selection's own axes stood upright (Level the Axes), and what transforms
//! act on and the camera told in the status line, with the colors shown
//! (Describe What's in View).

use gausswerk_plugin::app_control::{
    self, focus, set_local_axes, set_shared_setting, shared_setting, target,
};
use gausswerk_plugin::editing::{add_measurement, commit_transform};
use gausswerk_plugin::glam::{Mat3, Mat4, Quat, Vec3};
use gausswerk_plugin::host::{Measurement, SettingValue};
use gausswerk_plugin::names::shared_setting::ORIENTATION;
use gausswerk_plugin::names::{measurement, orientation};
use gausswerk_plugin::prelude::*;

use crate::chunks;

/// Turns the selection, or the active layer, a quarter around the scene's
/// up, about its middle.
pub(crate) fn turn_a_quarter(doc: &Document) -> Result<(), String> {
    let pivot = Vec3::from(target().ok_or("nothing to turn")?.pivot());
    let turn = Quat::from_axis_angle(doc.up().into(), std::f32::consts::FRAC_PI_2);
    let delta =
        Mat4::from_translation(pivot) * Mat4::from_quat(turn) * Mat4::from_translation(-pivot);
    commit_transform(&delta.to_cols_array(), "Turn a Quarter")
}

/// Stands the selection's own axes upright, keeping their heading, and has the
/// transform tools go by them; done already, goes back to those worked out
/// from its shape.
pub(crate) fn level_axes(doc: &Document) -> Result<(), String> {
    let (w, x, y, z) = target().ok_or("nothing to turn")?.local_axes();
    let (axes, up) = (Quat::from_xyzw(x, y, z, w), Vec3::from(doc.up()));
    let is_local = matches!(
        shared_setting(ORIENTATION),
        Some(SettingValue::Choice(axes)) if axes == orientation::LOCAL
    );
    if is_local && (axes * Vec3::Y).abs_diff_eq(up, 1e-4) {
        return set_local_axes(None);
    }
    let x = (axes * Vec3::X).reject_from_normalized(up);
    let x = x.try_normalize().unwrap_or(up.any_orthonormal_vector());
    let level = Quat::from_mat3(&Mat3::from_cols(x, up, x.cross(up)));
    set_local_axes(Some((level.w, level.x, level.y, level.z)))?;
    set_shared_setting(
        ORIENTATION,
        &SettingValue::Choice(orientation::LOCAL.into()),
    )
}

/// Keeps a measurement from the camera to what it looks at.
pub(crate) fn measure_from_camera() -> Result<(), String> {
    let focus = focus().ok_or("no camera")?;
    let line = Measurement {
        name: "From the Camera".into(),
        visible: true,
        kind: measurement::DISTANCE.into(),
        points: vec![focus.eye(), focus.target()],
    };
    add_measurement(&line, "Measure from the Camera")
}

/// Says what transforms act on, how far the camera is and how much it sees,
/// and the splats' average color and opacity as shown.
pub(crate) fn describe(doc: &Document) -> Result<(), String> {
    let (target, focus) = (target().ok_or("no target")?, focus().ok_or("no camera")?);
    let what = match (target.splats(), target.faces()) {
        (0, 0) => "the active layer".into(),
        (splats, faces) => format!("{splats} splats and {faces} faces"),
    };
    let axes = match target.axes() == target.local_axes() {
        true => "its own axes",
        false => "the scene's axes",
    };
    let soft = match target.soft_radius() {
        Some(radius) => format!(", softly to {radius}"),
        None => String::new(),
    };
    let n = doc.splat_count();
    let (mut color, mut opacity) = (Vec3::ZERO, 0.0);
    for (start, count) in chunks(n) {
        let colors = doc.shown_colors(start, count);
        color += colors
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&c| Vec3::from(c))
            .sum::<Vec3>();
        opacity += doc.shown_opacities(start, count).iter().sum::<f32>();
    }
    let (color, opacity) = (color / n.max(1) as f32, opacity / n.max(1) as f32);
    app_control::status(&format!(
        "Transforms move {what} along {axes}{soft}; the camera is {} away and sees {:.0}°; \
         on average {color:.2}, {:.0}% opaque",
        focus.distance(),
        focus.field_of_view().to_degrees(),
        opacity * 100.0,
    ))
}
