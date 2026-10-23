//! Setting a scene up after import: levelling it (turning every layer so a
//! flat patch, a floor, lies square to the up axis) and giving it a real-world
//! scale from a measured length. See `docs/design/scene-setup.md`.

use glam::{Mat3, Quat, Vec3};

use crate::transform::decompose_covariance;
use crate::{Batch, Command, Document, Trs};

/// The normal of a flat point set with this `covariance` (unit length, sign
/// arbitrary), or `None` if the shape isn't clearly flat. Flat means at most
/// half as thick as it is wide, as in [`crate::bounds::principal_frame`].
pub fn flat_normal(covariance: Mat3) -> Option<Vec3> {
    let (rotation, spread) = decompose_covariance(covariance);
    let m = Mat3::from_quat(rotation);
    let mut axes = [
        (spread.x, m.x_axis),
        (spread.y, m.y_axis),
        (spread.z, m.z_axis),
    ];
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [_, (mid, _), (thin, normal)] = axes;
    (mid > thin * 2.0 + 1e-9).then(|| normal.normalize())
}

/// The plane through `points` (three or more, least squares): its centroid
/// and normal (sign arbitrary). `None` for fewer than three points, points
/// along a line (the plane would be anyone's guess), or a cloud too thick
/// to call a plane.
pub fn plane_through(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f32;
    let centroid = points.iter().sum::<Vec3>() / n;
    let mut covariance = Mat3::ZERO;
    for p in points {
        let d = *p - centroid;
        covariance += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    covariance *= 1.0 / n;
    let (_, spread) = decompose_covariance(covariance);
    let mut s = spread.to_array();
    s.sort_by(|a, b| b.total_cmp(a));
    // Wide in two directions, not a line.
    if s[1] < s[0] * 0.05 {
        return None;
    }
    Some((centroid, flat_normal(covariance)?))
}

/// A world-space move of the whole scene: `p ↦ scale · rotation · p +
/// translation`. Turning, uniform scaling and moving keep each layer's
/// transform a [`Trs`], so it is applied exactly, not through a matrix
/// (which would lose shear).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneMove {
    pub rotation: Quat,
    pub scale: f32,
    pub translation: Vec3,
}

impl SceneMove {
    /// Turns `normal` (either sign) to point along `up`, about `pivot`. With
    /// `floor_at_zero` it then also slides along `up` so the plane through
    /// `pivot` ends up at height 0.
    pub fn level(normal: Vec3, pivot: Vec3, up: Vec3, floor_at_zero: bool) -> Self {
        let up = up.normalize();
        let normal = if normal.dot(up) < 0.0 {
            -normal
        } else {
            normal
        };
        let rotation = Quat::from_rotation_arc(normal.normalize(), up);
        // p ↦ R (p − pivot) + pivot, then down by the pivot's height.
        let mut translation = pivot - rotation * pivot;
        if floor_at_zero {
            translation -= up * pivot.dot(up);
        }
        Self {
            rotation,
            scale: 1.0,
            translation,
        }
    }

    /// Scales by `factor` about `center` (which stays put).
    pub fn scale_about(center: Vec3, factor: f32) -> Self {
        Self {
            rotation: Quat::IDENTITY,
            scale: factor,
            translation: center - center * factor,
        }
    }

    /// The angle it turns by, in degrees.
    pub fn angle_degrees(&self) -> f32 {
        self.rotation.angle_between(Quat::IDENTITY).to_degrees()
    }

    /// Where it takes the world point `p`.
    pub fn point(&self, p: Vec3) -> Vec3 {
        self.scale * (self.rotation * p) + self.translation
    }

    /// The move as a matrix.
    pub fn matrix(&self) -> glam::Mat4 {
        glam::Mat4::from_scale_rotation_translation(
            Vec3::splat(self.scale),
            self.rotation,
            self.translation,
        )
    }

    /// A layer transform `trs` with this move applied after it.
    pub fn apply(&self, trs: &Trs) -> Trs {
        Trs {
            translation: self.point(trs.translation),
            rotation: (self.rotation * trs.rotation).normalize(),
            scale: trs.scale * self.scale,
        }
    }
}

/// Changes several layers' transforms as one edit. Unlike a batch of
/// [`crate::SetLayer`]s it doesn't copy the layers (mesh scenes included).
pub struct SetLayerTransforms {
    pub name: String,
    /// Layer index, old transform, new transform.
    pub changes: Vec<(usize, Trs, Trs)>,
}

impl SetLayerTransforms {
    /// Applies `scene_move` to every layer, removed ones included, so that
    /// a layer brought back by undo still fits the rest.
    pub fn moving(doc: &Document, scene_move: &SceneMove, name: impl Into<String>) -> Self {
        let changes = doc
            .layers
            .iter()
            .enumerate()
            .map(|(i, l)| (i, l.transform, scene_move.apply(&l.transform)))
            .collect();
        Self {
            name: name.into(),
            changes,
        }
    }
}

impl Command for SetLayerTransforms {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        // Nothing to mark dirty: renderers get layer settings every frame.
        for (i, _, new) in &self.changes {
            doc.layers[*i].transform = *new;
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        for (i, old, _) in &self.changes {
            doc.layers[*i].transform = *old;
        }
    }
}

/// Sets [`Document::units_per_meter`].
pub struct SetUnits {
    pub old: Option<f32>,
    pub new: Option<f32>,
}

impl Command for SetUnits {
    fn name(&self) -> &str {
        "Set Units"
    }

    fn apply(&mut self, doc: &mut Document) {
        doc.units_per_meter = self.new;
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.units_per_meter = self.old;
    }
}

/// What to do with a length the user says is `meters` long and that
/// measures `measured` world units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetLength {
    /// Scale the scene to meters (about `center`), which then has 1 unit
    /// per meter.
    Rescale,
    /// Only record the units per meter; nothing moves.
    UnitsOnly,
}

/// The edit that gives the scene its real-world scale from a measured
/// length: `measured` world units are `meters` long. `center` stays put when
/// rescaling. Returns the edit and the scale factor it applies (1 for
/// [`SetLength::UnitsOnly`]); `None` for lengths that can't be used.
pub fn set_length(
    doc: &Document,
    measured: f32,
    meters: f32,
    center: Vec3,
    how: SetLength,
) -> Option<(Batch, f32)> {
    let usable = |x: f32| x.is_finite() && x > 1e-9;
    if !usable(measured) || !usable(meters) {
        return None;
    }
    let units = SetUnits {
        old: doc.units_per_meter,
        new: Some(match how {
            SetLength::Rescale => 1.0,
            SetLength::UnitsOnly => measured / meters,
        }),
    };
    let (mut commands, factor): (Vec<Box<dyn Command>>, f32) = match how {
        SetLength::Rescale => {
            let factor = meters / measured;
            let scene_move = SceneMove::scale_about(center, factor);
            let moved = SetLayerTransforms::moving(doc, &scene_move, "");
            if moved.changes.iter().any(|(_, _, t)| !t.is_valid()) {
                return None;
            }
            (vec![Box::new(moved)], factor)
        }
        SetLength::UnitsOnly => (Vec::new(), 1.0),
    };
    commands.push(Box::new(units));
    let batch = Batch {
        name: "Set Length".into(),
        commands,
    };
    Some((batch, factor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AddLayer, Layer, SplatCloud};

    /// Covariance of an evenly spread `w` × `h` patch (thickness `t`) in
    /// the plane square to Y, turned by `rotation`.
    fn patch_covariance(w: f32, h: f32, t: f32, rotation: Quat) -> Mat3 {
        let r = Mat3::from_quat(rotation);
        r * Mat3::from_diagonal(Vec3::new(w * w, t * t, h * h)) * r.transpose()
    }

    /// Two layers, one with a turned, non-uniformly scaled transform.
    fn two_layers() -> Document {
        let mut doc = Document::new(SplatCloud::default(), "a");
        let mut b = Layer::new("b");
        b.transform = Trs {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_z(0.3),
            scale: Vec3::new(2.0, 1.0, 0.5),
        };
        AddLayer::new("b", SplatCloud::default(), b, false).apply(&mut doc);
        doc
    }

    /// Where each layer puts the local point `p`.
    fn world_points(doc: &Document, p: Vec3) -> Vec<Vec3> {
        doc.layers
            .iter()
            .map(|l| l.transform.matrix().transform_point3(p))
            .collect()
    }

    #[test]
    fn a_tilted_floor_gives_its_normal() {
        let tilt = Quat::from_euler(glam::EulerRot::XYZ, 0.2, 0.5, -0.1);
        let n = flat_normal(patch_covariance(3.0, 2.0, 0.05, tilt)).unwrap();
        assert!(n.dot(tilt * Vec3::Y).abs() > 0.9999, "{n}");
    }

    #[test]
    fn a_blob_or_a_stick_has_no_normal() {
        assert_eq!(flat_normal(Mat3::IDENTITY), None);
        assert_eq!(
            flat_normal(Mat3::from_diagonal(Vec3::new(9.0, 1.0, 1.0))),
            None
        );
    }

    #[test]
    fn three_points_or_more_give_a_plane() {
        let tilt = Quat::from_rotation_z(0.2);
        let floor = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 1.5),
            Vec3::new(2.0, 0.01, 1.5),
        ]
        .map(|p| tilt * p + Vec3::new(5.0, 1.0, 0.0));
        let (center, normal) = plane_through(&floor[..3]).unwrap();
        assert!(normal.dot(tilt * Vec3::Y).abs() > 0.9999, "{normal}");
        assert!(center.abs_diff_eq((floor[0] + floor[1] + floor[2]) / 3.0, 1e-5));
        // A fourth, slightly off the plane, is fitted too.
        let (_, normal) = plane_through(&floor).unwrap();
        assert!(normal.dot(tilt * Vec3::Y).abs() > 0.999, "{normal}");
        assert!(plane_through(&floor[..2]).is_none());
        let line = [Vec3::ZERO, Vec3::X, Vec3::X * 2.0 + Vec3::Y * 1e-3];
        assert!(plane_through(&line).is_none());
    }

    #[test]
    fn levelling_turns_the_normal_up_and_keeps_the_pivot() {
        let up = Vec3::NEG_Y;
        let normal = Vec3::new(0.1, 1.0, 0.2).normalize();
        let pivot = Vec3::new(1.0, -3.0, 2.0);
        let l = SceneMove::level(normal, pivot, up, false);
        // `normal` pointed down (against −Y up), so it was flipped first.
        assert!((l.rotation * -normal).abs_diff_eq(up, 1e-5));
        assert!(l.point(pivot).abs_diff_eq(pivot, 1e-5));
        let floored = SceneMove::level(normal, pivot, up, true);
        assert!(floored.point(pivot).dot(up).abs() < 1e-5);
        assert!((l.angle_degrees() - normal.angle_between(Vec3::Y).to_degrees()).abs() < 1e-3);
    }

    #[test]
    fn a_scene_move_moves_every_layer_and_undoes() {
        let mut doc = two_layers();
        let before: Vec<Trs> = doc.layers.iter().map(|l| l.transform).collect();
        let point = Vec3::new(0.5, -1.0, 4.0);
        let world_before = world_points(&doc, point);

        let mut m = SceneMove::level(Vec3::new(0.3, 1.0, 0.0), Vec3::ONE, Vec3::Y, true);
        m.scale = 2.5;
        let mut cmd = SetLayerTransforms::moving(&doc, &m, "Move");
        cmd.apply(&mut doc);
        for (moved, world) in world_points(&doc, point).iter().zip(&world_before) {
            let expected = m.point(*world);
            assert!(moved.abs_diff_eq(expected, 1e-4), "{moved} vs {expected}");
        }
        cmd.revert(&mut doc);
        let after: Vec<Trs> = doc.layers.iter().map(|l| l.transform).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn setting_a_length_rescales_about_its_center() {
        let mut doc = two_layers();
        let (a, b) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 4.0, 0.0));
        let center = (a + b) / 2.0;
        // 4 units are 2 m: everything halves, the center stays.
        let (mut cmd, factor) =
            set_length(&doc, a.distance(b), 2.0, center, SetLength::Rescale).unwrap();
        assert_eq!(factor, 0.5);
        let point = Vec3::new(0.5, -1.0, 4.0);
        let world_before = world_points(&doc, point);
        cmd.apply(&mut doc);
        assert_eq!(doc.units_per_meter, Some(1.0));
        for (moved, world) in world_points(&doc, point).iter().zip(&world_before) {
            let expected = center + (*world - center) * 0.5;
            assert!(moved.abs_diff_eq(expected, 1e-4), "{moved} vs {expected}");
        }
        cmd.revert(&mut doc);
        assert_eq!(doc.units_per_meter, None);
        assert_eq!(doc.layers[0].transform, Trs::IDENTITY);
    }

    #[test]
    fn setting_a_length_can_only_record_units() {
        let mut doc = two_layers();
        let (mut cmd, factor) =
            set_length(&doc, 4.0, 2.0, Vec3::ZERO, SetLength::UnitsOnly).unwrap();
        assert_eq!(factor, 1.0);
        cmd.apply(&mut doc);
        assert_eq!(doc.units_per_meter, Some(2.0));
        assert_eq!(doc.layers[0].transform, Trs::IDENTITY);
        assert!(set_length(&doc, 0.0, 2.0, Vec3::ZERO, SetLength::Rescale).is_none());
        assert!(set_length(&doc, 4.0, f32::NAN, Vec3::ZERO, SetLength::Rescale).is_none());
    }
}
