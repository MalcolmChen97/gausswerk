//! Measurements kept in the document: what the Measure tool measured, kept
//! as an object of the scene. Each is listed, drawn in the viewport while
//! it's visible, saved with the project and changed by edits
//! ([`crate::Edit::AddMeasurement`] and its kin), so undo takes changes
//! back. Their points are in world space, as the tool clicked them: a
//! measurement is of the scene, not of a layer, so moving a layer leaves it
//! where it is, and moving the whole scene ([`crate::Edit::MoveScene`],
//! which Set length and Level make) moves it along.

use glam::Vec3;

use crate::Command;
use crate::Document;
use crate::scene_setup::SceneMove;

/// A kept measurement.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    pub name: String,
    /// Drawn in the viewport.
    pub visible: bool,
    pub kind: MeasureKind,
}

/// What a measurement measures, in world space.
#[derive(Clone, Debug, PartialEq)]
pub enum MeasureKind {
    /// The lengths along a chain of two or more points.
    Distance { points: Vec<Vec3> },
    /// How far each of `targets` (one or more) is from the plane through
    /// `point` square to `normal` (of unit length), square to it: e.g. a
    /// height above a floor. Positive on the side `normal` points to.
    FromPlane {
        point: Vec3,
        normal: Vec3,
        targets: Vec<Vec3>,
    },
}

impl Measurement {
    /// Whether an edit can keep it: finite points, enough of them, and a
    /// plane's normal of unit length.
    pub fn is_valid(&self) -> bool {
        match &self.kind {
            MeasureKind::Distance { points } => {
                points.len() >= 2 && points.iter().all(|p| p.is_finite())
            }
            MeasureKind::FromPlane {
                point,
                normal,
                targets,
            } => {
                point.is_finite()
                    && normal.is_normalized()
                    && !targets.is_empty()
                    && targets.iter().all(|p| p.is_finite())
            }
        }
    }

    /// What it measures, in world units: the chain's whole length, or the
    /// last target's distance from the plane (negative below it).
    pub fn length(&self) -> f32 {
        match &self.kind {
            MeasureKind::Distance { points } => {
                points.windows(2).map(|w| w[0].distance(w[1])).sum()
            }
            MeasureKind::FromPlane {
                point,
                normal,
                targets,
            } => targets.last().map_or(0.0, |t| (*t - *point).dot(*normal)),
        }
    }

    /// Its points: the chain's, or the plane's point then the targets.
    pub fn points(&self) -> Vec<Vec3> {
        match &self.kind {
            MeasureKind::Distance { points } => points.clone(),
            MeasureKind::FromPlane { point, targets, .. } => std::iter::once(*point)
                .chain(targets.iter().copied())
                .collect(),
        }
    }

    /// Point `k` of [`Self::points`] moved to `to` (a plane moves along,
    /// keeping its normal).
    #[must_use]
    pub fn with_point(&self, k: usize, to: Vec3) -> Self {
        let mut out = self.clone();
        match &mut out.kind {
            MeasureKind::Distance { points } => {
                if let Some(p) = points.get_mut(k) {
                    *p = to;
                }
            }
            MeasureKind::FromPlane { point, targets, .. } => match k {
                0 => *point = to,
                k => {
                    if let Some(p) = targets.get_mut(k - 1) {
                        *p = to;
                    }
                }
            },
        }
        out
    }

    /// Where `scene_move` takes it.
    #[must_use]
    pub fn moved(&self, scene_move: &SceneMove) -> Self {
        let kind = match &self.kind {
            MeasureKind::Distance { points } => MeasureKind::Distance {
                points: points.iter().map(|p| scene_move.point(*p)).collect(),
            },
            MeasureKind::FromPlane {
                point,
                normal,
                targets,
            } => MeasureKind::FromPlane {
                point: scene_move.point(*point),
                normal: (scene_move.rotation * *normal).normalize(),
                targets: targets.iter().map(|p| scene_move.point(*p)).collect(),
            },
        };
        Self {
            kind,
            ..self.clone()
        }
    }
}

/// Sets the document's measurements: the edits that add, change and remove
/// one, and a scene's move, swap the whole list (it's small).
pub(crate) struct SetMeasurements {
    pub name: String,
    pub old: Vec<Measurement>,
    pub new: Vec<Measurement>,
}

impl Command for SetMeasurements {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        *doc.measurements_mut() = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        *doc.measurements_mut() = self.old.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn chain() -> Measurement {
        Measurement {
            name: "a".into(),
            visible: true,
            kind: MeasureKind::Distance {
                points: vec![
                    Vec3::ZERO,
                    Vec3::new(3.0, 0.0, 0.0),
                    Vec3::new(3.0, 4.0, 0.0),
                ],
            },
        }
    }

    fn height() -> Measurement {
        Measurement {
            name: "b".into(),
            visible: true,
            kind: MeasureKind::FromPlane {
                point: Vec3::new(1.0, 1.0, 0.0),
                normal: Vec3::Y,
                targets: vec![Vec3::new(0.0, 3.0, 0.0), Vec3::new(5.0, -1.0, 2.0)],
            },
        }
    }

    #[test]
    fn lengths_are_the_chains_or_the_last_targets() {
        assert_eq!(chain().length(), 7.0);
        assert_eq!(height().length(), -2.0);
        assert!(chain().is_valid() && height().is_valid());
        let short = Measurement {
            kind: MeasureKind::Distance {
                points: vec![Vec3::ZERO],
            },
            ..chain()
        };
        assert!(!short.is_valid());
    }

    #[test]
    fn a_scene_move_takes_points_and_planes_along() {
        let m = SceneMove {
            rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            scale: 2.0,
            translation: Vec3::new(1.0, 0.0, 0.0),
        };
        let moved = height().moved(&m);
        // Turned and scaled, the height doubles.
        assert!((moved.length() + 4.0).abs() < 1e-5, "{}", moved.length());
        let MeasureKind::FromPlane { normal, .. } = moved.kind else {
            unreachable!()
        };
        assert!(normal.abs_diff_eq(-Vec3::X, 1e-6), "{normal}");
        assert!((chain().moved(&m).length() - 14.0).abs() < 1e-5);
    }

    #[test]
    fn a_points_move_keeps_the_rest() {
        let moved = height().with_point(0, Vec3::new(0.0, 2.0, 0.0));
        assert_eq!(moved.length(), -3.0);
        let moved = chain().with_point(2, Vec3::new(3.0, 1.0, 0.0));
        assert_eq!(moved.length(), 4.0);
        assert_eq!(moved.points().len(), 3);
    }
}
