//! Measurements kept in the scene, as plugins read and write them
//! (`document.measurements`, `editing.add-measurement` and its kin): copies
//! of the app's own, so that one read and handed back keeps what the contract
//! has no method for. A kind is a name, and its points mean what it says, so
//! that a kind can be added without a method of its own.

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::measure::{MeasureKind, Measurement};

use crate::bindings::gausswerk::plugin::host::HostMeasurement;
use crate::bindings::gausswerk::plugin::types::Point;
use crate::engine::{self, HostResult, Resource};
use crate::host::State;

/// The host's side of a `measurement` handle: the plugin's copy of one.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct MeasurementCopy(pub(crate) Measurement);

/// The name of `kind` and its points.
fn parts(kind: &MeasureKind) -> (&'static str, Vec<Vec3>) {
    match kind {
        MeasureKind::Distance { points } => ("distance", points.clone()),
        MeasureKind::FromPlane {
            point,
            normal,
            targets,
        } => {
            let mut points = vec![*point, *normal];
            points.extend(targets);
            ("from-plane", points)
        }
    }
}

/// `measurement` measuring `points` as `kind` says, or why it can't: a kind
/// the app doesn't have, too few points, or points that aren't finite. A
/// plane's direction is made of unit length.
fn measuring(
    measurement: Measurement,
    kind: &str,
    points: Vec<Point>,
) -> Result<Measurement, String> {
    let points: Vec<Vec3> = points.into_iter().map(Vec3::from).collect();
    let (kind, needs) = match kind {
        "distance" => (
            Some(MeasureKind::Distance { points }),
            "a distance needs two or more points, each finite",
        ),
        "from-plane" => (
            match &points[..] {
                [point, normal, targets @ ..] => Some(MeasureKind::FromPlane {
                    point: *point,
                    normal: normal.normalize_or_zero(),
                    targets: targets.to_vec(),
                }),
                _ => None,
            },
            "a from-plane measurement needs a point, a direction (not zero) and one or more \
             points, each finite",
        ),
        other => return Err(format!("no measurement kind {other}")),
    };
    kind.map(|kind| Measurement {
        kind,
        ..measurement
    })
    .filter(Measurement::is_valid)
    .ok_or_else(|| needs.into())
}

/// The measurement `make-measurement` makes, or why it can't.
pub(crate) fn make(name: String, kind: &str, points: Vec<Point>) -> Result<Measurement, String> {
    let empty = Measurement {
        name,
        visible: true,
        kind: MeasureKind::Distance { points: Vec::new() },
    };
    measuring(empty, kind, points)
}

impl State {
    fn measurement(
        &mut self,
        measurement: &Resource<MeasurementCopy>,
    ) -> engine::Result<&mut Measurement> {
        Ok(&mut self.table.get_mut(measurement)?.0)
    }
}

impl HostMeasurement for State {
    fn name(&mut self, m: Resource<MeasurementCopy>) -> engine::Result<String> {
        Ok(self.measurement(&m)?.name.clone())
    }

    fn visible(&mut self, m: Resource<MeasurementCopy>) -> engine::Result<bool> {
        Ok(self.measurement(&m)?.visible)
    }

    fn kind(&mut self, m: Resource<MeasurementCopy>) -> engine::Result<String> {
        Ok(parts(&self.measurement(&m)?.kind).0.into())
    }

    fn points(&mut self, m: Resource<MeasurementCopy>) -> engine::Result<Vec<Point>> {
        let (_, points) = parts(&self.measurement(&m)?.kind);
        Ok(points.into_iter().map(Point::from).collect())
    }

    fn set_name(&mut self, m: Resource<MeasurementCopy>, name: String) -> engine::Result<()> {
        self.measurement(&m)?.name = name;
        Ok(())
    }

    fn set_visible(&mut self, m: Resource<MeasurementCopy>, visible: bool) -> engine::Result<()> {
        self.measurement(&m)?.visible = visible;
        Ok(())
    }

    fn set_points(
        &mut self,
        m: Resource<MeasurementCopy>,
        kind: String,
        points: Vec<Point>,
    ) -> HostResult {
        let kept = self.measurement(&m)?;
        Ok(measuring(kept.clone(), &kind, points).map(|changed| *kept = changed))
    }

    fn drop(&mut self, m: Resource<MeasurementCopy>) -> engine::Result<()> {
        self.table.delete(m)?;
        Ok(())
    }
}

/// The bytes a measurement holds, as the room for a call's edits counts
/// them.
pub(crate) fn bytes(measurement: &Measurement) -> usize {
    let points = match &measurement.kind {
        MeasureKind::Distance { points } => points.len(),
        MeasureKind::FromPlane { targets, .. } => 2 + targets.len(),
    };
    measurement.name.len() + points * size_of::<Vec3>()
}

/// The kinds' names, for `wit/names.txt`'s `[measurement]` set.
#[cfg(test)]
pub(crate) fn kind_names() -> Vec<String> {
    let kinds = [
        MeasureKind::Distance {
            points: vec![Vec3::ZERO, Vec3::X],
        },
        MeasureKind::FromPlane {
            point: Vec3::ZERO,
            normal: Vec3::Y,
            targets: vec![Vec3::X],
        },
    ];
    kinds.iter().map(|kind| parts(kind).0.into()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(kind: &str, points: &[Point]) -> Result<Measurement, String> {
        make("m".into(), kind, points.to_vec())
    }

    #[test]
    fn a_kind_s_points_make_it_again() {
        let kinds = [
            MeasureKind::Distance {
                points: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            },
            MeasureKind::FromPlane {
                point: Vec3::ZERO,
                normal: Vec3::Y,
                targets: vec![Vec3::new(1.0, 2.0, 3.0)],
            },
        ];
        for kind in kinds {
            let (name, points) = parts(&kind);
            let points: Vec<Point> = points.into_iter().map(Point::from).collect();
            assert_eq!(made(name, &points).map(|m| m.kind), Ok(kind));
        }
    }

    #[test]
    fn other_points_leave_the_rest_of_a_measurement() {
        let ends = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)];
        let hidden = Measurement {
            visible: false,
            ..made("distance", &ends).unwrap()
        };
        let plane = vec![(0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (1.0, 1.0, 1.0)];
        let changed = measuring(hidden, "from-plane", plane).unwrap();
        assert_eq!((changed.name.as_str(), changed.visible), ("m", false));
        assert_eq!(parts(&changed.kind).0, "from-plane");
    }

    #[test]
    fn a_plane_s_direction_is_made_unit_length() {
        let points = [(0.0, 0.0, 0.0), (0.0, 5.0, 0.0), (1.0, 1.0, 1.0)];
        let m = made("from-plane", &points).unwrap();
        let MeasureKind::FromPlane { normal, .. } = m.kind else {
            panic!("a plane, not {m:?}");
        };
        assert_eq!(normal, Vec3::Y);
    }

    #[test]
    fn a_measurement_the_app_can_t_keep_is_refused() {
        let error = |kind, points: &[Point]| made(kind, points).unwrap_err();
        assert_eq!(error("angle", &[]), "no measurement kind angle");
        assert!(error("distance", &[(0.0, 0.0, 0.0)]).starts_with("a distance needs"));
        let nan = (f32::NAN, 0.0, 0.0);
        assert!(error("distance", &[(0.0, 0.0, 0.0), nan]).starts_with("a distance"));
        let flat = [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (1.0, 1.0, 1.0)];
        assert!(error("from-plane", &flat).starts_with("a from-plane"));
        assert!(error("from-plane", &flat[..2]).starts_with("a from-plane"));
    }
}
