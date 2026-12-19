//! Measurements kept in the scene, as plugins read and write them
//! (`document.measurements`, `editing.add-measurement` and its kin): a
//! record whose kind is a name and whose points mean what the kind says,
//! so that a kind can be added without a new record.

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::measure::{MeasureKind, Measurement};

use crate::bindings::gausswerk::plugin::host::Measurement as WitMeasurement;

fn point(p: Vec3) -> (f32, f32, f32) {
    p.into()
}

/// `measurement` as the WIT has it.
pub(crate) fn to_wit(measurement: &Measurement) -> WitMeasurement {
    let (kind, points) = match &measurement.kind {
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
    };
    WitMeasurement {
        name: measurement.name.clone(),
        visible: measurement.visible,
        kind: kind.into(),
        points: points.into_iter().map(point).collect(),
    }
}

/// The measurement `wit` describes, or why there's none: a kind the app
/// doesn't have, too few points, or points that aren't finite. A plane's
/// direction is made of unit length.
pub(crate) fn from_wit(wit: WitMeasurement) -> Result<Measurement, String> {
    let points: Vec<Vec3> = wit.points.into_iter().map(Vec3::from).collect();
    let (kind, needs) = match wit.kind.as_str() {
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
    let measurement = kind.map(|kind| Measurement {
        name: wit.name,
        visible: wit.visible,
        kind,
    });
    measurement
        .filter(Measurement::is_valid)
        .ok_or_else(|| needs.into())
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

/// Measurements cross to a plugin's worker apart (`lane.rs`) as bytes:
/// as the WIT has them.
#[cfg(wire)]
pub(crate) fn put(out: &mut crate::wire::Out, measurement: &Measurement) {
    let wit = to_wit(measurement);
    out.str(&wit.name);
    out.bool(wit.visible);
    out.str(&wit.kind);
    let points: Vec<[f32; 3]> = wit.points.iter().map(|&(x, y, z)| [x, y, z]).collect();
    out.pod(&points);
}

#[cfg(wire)]
pub(crate) fn get(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Measurement> {
    let name = input.str()?;
    let visible = input.bool()?;
    let kind = input.str()?;
    let points: Vec<[f32; 3]> = input.pod()?;
    from_wit(WitMeasurement {
        name,
        visible,
        kind,
        points: points.into_iter().map(|[x, y, z]| (x, y, z)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wit(kind: &str, points: &[(f32, f32, f32)]) -> WitMeasurement {
        WitMeasurement {
            name: "m".into(),
            visible: true,
            kind: kind.into(),
            points: points.to_vec(),
        }
    }

    #[test]
    fn a_measurement_goes_to_the_wit_and_back() {
        let kept = [
            Measurement {
                name: "tape".into(),
                visible: false,
                kind: MeasureKind::Distance {
                    points: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
                },
            },
            Measurement {
                name: "height".into(),
                visible: true,
                kind: MeasureKind::FromPlane {
                    point: Vec3::ZERO,
                    normal: Vec3::Y,
                    targets: vec![Vec3::new(1.0, 2.0, 3.0)],
                },
            },
        ];
        for m in kept {
            assert_eq!(from_wit(to_wit(&m)), Ok(m));
        }
    }

    #[test]
    fn the_kinds_are_names_txt_s() {
        let points = [(0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (1.0, 1.0, 1.0)];
        let listed = crate::names::set("measurement");
        for kind in &listed {
            assert!(from_wit(wit(kind, &points)).is_ok(), "{kind}");
        }
        let given: std::collections::BTreeSet<String> = [
            MeasureKind::Distance {
                points: vec![Vec3::ZERO, Vec3::X],
            },
            MeasureKind::FromPlane {
                point: Vec3::ZERO,
                normal: Vec3::Y,
                targets: vec![Vec3::X],
            },
        ]
        .into_iter()
        .map(|kind| {
            let m = Measurement {
                name: String::new(),
                visible: true,
                kind,
            };
            to_wit(&m).kind
        })
        .collect();
        assert!(
            given.iter().all(|kind| listed.contains(kind.as_str())),
            "{given:?}"
        );
    }

    #[test]
    fn a_plane_s_direction_is_made_unit_length() {
        let m = from_wit(wit(
            "from-plane",
            &[(0.0, 0.0, 0.0), (0.0, 5.0, 0.0), (1.0, 1.0, 1.0)],
        ));
        let Ok(Measurement {
            kind: MeasureKind::FromPlane { normal, .. },
            ..
        }) = m
        else {
            panic!("a plane, not {m:?}");
        };
        assert_eq!(normal, Vec3::Y);
    }

    #[test]
    fn a_measurement_the_app_can_t_keep_is_refused() {
        let error = |m| from_wit(m).unwrap_err();
        assert_eq!(error(wit("angle", &[])), "no measurement kind angle");
        assert!(error(wit("distance", &[(0.0, 0.0, 0.0)])).starts_with("a distance needs"));
        let nan = (f32::NAN, 0.0, 0.0);
        assert!(error(wit("distance", &[(0.0, 0.0, 0.0), nan])).starts_with("a distance"));
        let flat = [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (1.0, 1.0, 1.0)];
        assert!(error(wit("from-plane", &flat)).starts_with("a from-plane"));
        assert!(error(wit("from-plane", &flat[..2])).starts_with("a from-plane"));
    }
}
