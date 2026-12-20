//! A kept measurement, as `document.measurements` lists them, in the
//! scene's space: a chain of points, or points' distances from a plane.

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::host::Measurement;
use gausswerk_plugin::names;

use crate::geometry::{point, vec3};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// The lengths along the points (two or more).
    Distance(Vec<Vec3>),
    /// How far each target is from the plane through `point` square to
    /// `normal` (unit length).
    FromPlane {
        point: Vec3,
        normal: Vec3,
        targets: Vec<Vec3>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub name: String,
    pub visible: bool,
    pub kind: Kind,
}

impl Kept {
    /// `m` as the app keeps it; `None` for a kind this plugin doesn't
    /// know, or too few points for its kind.
    pub fn from_wit(m: &Measurement) -> Option<Self> {
        let points: Vec<Vec3> = m.points.iter().copied().map(vec3).collect();
        let kind = match (m.kind.as_str(), &points[..]) {
            (names::measurement::DISTANCE, _) => Kind::Distance(points),
            (names::measurement::FROM_PLANE, [point, normal, targets @ ..]) => Kind::FromPlane {
                point: *point,
                normal: *normal,
                targets: targets.to_vec(),
            },
            _ => return None,
        };
        Some(Self {
            name: m.name.clone(),
            visible: m.visible,
            kind,
        })
    }

    pub fn to_wit(&self) -> Measurement {
        let (kind, points) = match &self.kind {
            Kind::Distance(points) => (names::measurement::DISTANCE, points.clone()),
            Kind::FromPlane {
                point,
                normal,
                targets,
            } => {
                let mut points = vec![*point, *normal];
                points.extend(targets);
                (names::measurement::FROM_PLANE, points)
            }
        };
        Measurement {
            name: self.name.clone(),
            visible: self.visible,
            kind: kind.into(),
            points: points.into_iter().map(point).collect(),
        }
    }

    /// Whether the app keeps it as it is: enough points, all finite, a
    /// unit normal.
    pub fn is_valid(&self) -> bool {
        match &self.kind {
            Kind::Distance(points) => points.len() >= 2 && points.iter().all(|p| p.is_finite()),
            Kind::FromPlane {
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

    /// What it measures, in scene units: the chain's whole length, or the
    /// last target's distance from the plane (negative below it).
    pub fn length(&self) -> f32 {
        match &self.kind {
            Kind::Distance(points) => points.windows(2).map(|w| w[0].distance(w[1])).sum(),
            Kind::FromPlane {
                point,
                normal,
                targets,
            } => targets.last().map_or(0.0, |t| (*t - *point).dot(*normal)),
        }
    }

    /// Its points: the chain's, or the plane's point then the targets.
    pub fn points(&self) -> Vec<Vec3> {
        match &self.kind {
            Kind::Distance(points) => points.clone(),
            Kind::FromPlane { point, targets, .. } => std::iter::once(*point)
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
            Kind::Distance(points) => {
                if let Some(p) = points.get_mut(k) {
                    *p = to;
                }
            }
            Kind::FromPlane { point, targets, .. } => match k {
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
}
