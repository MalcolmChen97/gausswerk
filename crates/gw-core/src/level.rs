//! Levelling the scene: turning every layer so a flat patch (a floor) lies
//! square to the up axis. See `docs/design/scene-setup.md`.

use glam::{Mat3, Quat, Vec3};

use crate::transform::decompose_covariance;
use crate::{Command, Document, Trs};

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

/// A rigid world-space move that turns `normal` (either sign) to point along
/// `up` about `pivot`. With `floor_at_zero` it then also slides along `up` so
/// the plane through `pivot` ends up at height 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levelling {
    pub rotation: Quat,
    pub translation: Vec3,
}

impl Levelling {
    pub fn new(normal: Vec3, pivot: Vec3, up: Vec3, floor_at_zero: bool) -> Self {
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
            translation,
        }
    }

    /// The angle it turns by, in degrees.
    pub fn angle_degrees(&self) -> f32 {
        self.rotation.angle_between(Quat::IDENTITY).to_degrees()
    }

    /// `trs` with this move applied after it. Being rigid, the result is
    /// exact: no shear to lose, unlike going through a matrix.
    pub fn apply(&self, trs: &Trs) -> Trs {
        Trs {
            translation: self.rotation * trs.translation + self.translation,
            rotation: (self.rotation * trs.rotation).normalize(),
            scale: trs.scale,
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
    /// Applies `levelling` to every layer, removed ones included, so that a
    /// layer brought back by undo still fits the rest.
    pub fn levelling(doc: &Document, levelling: &Levelling, name: impl Into<String>) -> Self {
        let changes = doc
            .layers
            .iter()
            .enumerate()
            .map(|(i, l)| (i, l.transform, levelling.apply(&l.transform)))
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
    fn levelling_turns_the_normal_up_and_keeps_the_pivot() {
        let up = Vec3::NEG_Y;
        let normal = Vec3::new(0.1, 1.0, 0.2).normalize();
        let pivot = Vec3::new(1.0, -3.0, 2.0);
        let l = Levelling::new(normal, pivot, up, false);
        // `normal` pointed down (against −Y up), so it was flipped first.
        assert!((l.rotation * -normal).abs_diff_eq(up, 1e-5));
        assert!((l.rotation * pivot + l.translation).abs_diff_eq(pivot, 1e-5));
        let floored = Levelling::new(normal, pivot, up, true);
        let p = floored.rotation * pivot + floored.translation;
        assert!(p.dot(up).abs() < 1e-5, "{p}");
        assert!((l.angle_degrees() - normal.angle_between(Vec3::Y).to_degrees()).abs() < 1e-3);
    }

    #[test]
    fn levelling_moves_every_layer_and_undoes() {
        let mut doc = Document::new(SplatCloud::default(), "a");
        let mut b = Layer::new("b");
        b.transform = Trs {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_z(0.3),
            scale: Vec3::new(2.0, 1.0, 0.5),
        };
        AddLayer::new("b", SplatCloud::default(), b, false).apply(&mut doc);
        let before: Vec<Trs> = doc.layers.iter().map(|l| l.transform).collect();
        let point = Vec3::new(0.5, -1.0, 4.0);
        let world_before: Vec<Vec3> = before
            .iter()
            .map(|t| t.matrix().transform_point3(point))
            .collect();

        let l = Levelling::new(Vec3::new(0.3, 1.0, 0.0), Vec3::ONE, Vec3::Y, true);
        let mut cmd = SetLayerTransforms::levelling(&doc, &l, "Level");
        cmd.apply(&mut doc);
        for (layer, world) in doc.layers.iter().zip(&world_before) {
            let moved = layer.transform.matrix().transform_point3(point);
            let expected = l.rotation * *world + l.translation;
            assert!(moved.abs_diff_eq(expected, 1e-4), "{moved} vs {expected}");
        }
        cmd.revert(&mut doc);
        let after: Vec<Trs> = doc.layers.iter().map(|l| l.transform).collect();
        assert_eq!(before, after);
    }
}
