//! Points, planes and lengths, for the tool and the kept measurements
//! alike: the plane through clicked points, the plane a click's fit found,
//! and lengths in the scene's units or, once its scale is known, meters.

use gausswerk_plugin::prelude::Point;
use gausswerk_plugin::tool_control::SurfacePick;
use glam::Vec3;

pub fn vec3((x, y, z): Point) -> Vec3 {
    Vec3::new(x, y, z)
}

pub fn point(v: Vec3) -> Point {
    (v.x, v.y, v.z)
}

/// Where scaling the scene by `factor` about `center` takes `p`.
pub fn scaled(p: Vec3, center: Vec3, factor: f32) -> Vec3 {
    center + (p - center) * factor
}

/// An infinite plane: a point on it and its unit normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub point: Vec3,
    pub normal: Vec3,
}

impl Plane {
    /// The plane through `point` square to `normal` (any length but zero).
    pub fn new(point: Vec3, normal: Vec3) -> Self {
        Self {
            point,
            normal: normal.normalize(),
        }
    }

    /// How far `p` is from the plane, positive on the normal's side.
    pub fn distance(&self, p: Vec3) -> f32 {
        (p - self.point).dot(self.normal)
    }

    /// The point of the plane nearest `p` (the foot of the perpendicular).
    pub fn project(&self, p: Vec3) -> Vec3 {
        p - self.normal * self.distance(p)
    }

    /// The angle between the two planes in degrees, 0 to 90 (the normals'
    /// signs don't matter).
    pub fn angle_degrees(&self, other: &Plane) -> f32 {
        let cos = self.normal.dot(other.normal).abs().min(1.0);
        cos.acos().to_degrees()
    }

    /// How far it's tilted from level, in degrees, as `up` says.
    pub fn tilt_degrees(&self, up: Vec3) -> f32 {
        self.normal.dot(up).abs().min(1.0).acos().to_degrees()
    }

    /// The same plane with its normal on `side`'s side (unchanged if square
    /// to it).
    pub fn facing(self, side: Vec3) -> Self {
        if self.normal.dot(side) < 0.0 {
            Self {
                normal: -self.normal,
                ..self
            }
        } else {
            self
        }
    }
}

/// The plane of the surface around a click, as `surface-pick.fit` found
/// it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// Through the click moved onto the fitted surface, sign arbitrary.
    pub plane: Plane,
    /// How far around the click the surface was looked at.
    pub radius: f32,
    /// How many splats, or mesh faces, it was fitted to.
    pub samples: u32,
    /// Fitted to mesh faces rather than splats.
    pub mesh: bool,
}

/// A clicked surface point, with the plane of the surface around it.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfacePoint {
    /// Moved onto the fitted surface when there is a fit (a click on fuzzy
    /// splats lands a little in front of or behind it), else as picked.
    pub point: Vec3,
    /// The fit, or why there's none, for the user.
    pub fit: Result<Fit, String>,
    /// Where the camera was at the click, to tell a surface's front.
    pub eye: Vec3,
}

impl SurfacePoint {
    /// `pick`'s point, the surface fitted within `radius` points on screen
    /// around it.
    pub fn of(pick: &SurfacePick, at: Vec3, radius: f32) -> Self {
        let fit = pick.fit(radius).map(|f| Fit {
            plane: Plane::new(vec3(f.point()), vec3(f.normal())),
            radius: f.radius(),
            samples: f.samples(),
            mesh: f.on_mesh(),
        });
        Self {
            point: fit.as_ref().map_or(at, |f| f.plane.point),
            fit,
            eye: vec3(pick.eye()),
        }
    }

    /// The fitted plane, if any.
    pub fn plane(&self) -> Option<Plane> {
        self.fit.as_ref().ok().map(|f| f.plane)
    }

    /// Where scaling the scene by `factor` about `center` takes it.
    pub fn scaled(&self, center: Vec3, factor: f32) -> Self {
        let fit = self.fit.as_ref().map(|f| Fit {
            plane: Plane {
                point: scaled(f.plane.point, center, factor),
                ..f.plane
            },
            radius: f.radius * factor,
            ..*f
        });
        Self {
            point: scaled(self.point, center, factor),
            fit: fit.map_err(Clone::clone),
            eye: scaled(self.eye, center, factor),
        }
    }
}

/// The plane clicked `points` make: the plane fitted around the first one
/// while there are fewer than three, else the plane through them all.
/// `Err` says what's wrong, for a label.
pub fn plane_of(points: &[&SurfacePoint]) -> Result<Plane, String> {
    match points {
        [] => Err("Click a flat surface".into()),
        [first] | [first, _] => first.fit.as_ref().map(|f| f.plane).map_err(Clone::clone),
        _ => {
            let at: Vec<Vec3> = points.iter().map(|p| p.point).collect();
            let (point, normal) = plane_through(&at).ok_or("Spread the points out")?;
            Ok(Plane::new(point, normal))
        }
    }
}

/// The least-squares plane through `points`: its centroid and normal (sign
/// arbitrary). `None` for fewer than three points, points along a line, or
/// a cloud too thick to call a plane. As `gw_core::scene_setup::plane_through`,
/// which a sandboxed plugin can't link.
fn plane_through(points: &[Vec3]) -> Option<(Vec3, Vec3)> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f32;
    let centroid = points.iter().sum::<Vec3>() / n;
    let mut covariance = [[0.0f64; 3]; 3];
    for p in points {
        let d = (*p - centroid).to_array().map(f64::from);
        for (row, a) in covariance.iter_mut().zip(d) {
            for (cell, b) in row.iter_mut().zip(d) {
                *cell += a * b / f64::from(n);
            }
        }
    }
    // The spread along each axis, widest first.
    let mut axes = principal_axes(covariance);
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [(wide, _), (mid, _), (thin, normal)] = axes;
    // Wide in two directions (not a line), and thin in the third.
    (mid >= wide * 0.05 && mid > thin * 2.0 + 1e-9).then(|| (centroid, normal.normalize()))
}

/// The principal axes of a covariance matrix: the spread along each (the
/// square root of its eigenvalue) and its direction, by Jacobi rotations.
fn principal_axes(covariance: [[f64; 3]; 3]) -> [(f32, Vec3); 3] {
    let mut m = covariance;
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f64]];
    for _ in 0..20 {
        let off = m[0][1].powi(2) + m[0][2].powi(2) + m[1][2].powi(2);
        if off < 1e-30 {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if m[p][q].abs() < 1e-300 {
                continue;
            }
            // Rotate in the (p, q) plane to zero out m[p][q].
            let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            // M ← Jᵀ M J: rotate columns p and q, then rows p and q.
            for row in &mut m {
                let (mp, mq) = (row[p], row[q]);
                row[p] = c * mp - s * mq;
                row[q] = s * mp + c * mq;
            }
            let (row_p, row_q) = (m[p], m[q]);
            for k in 0..3 {
                m[p][k] = c * row_p[k] - s * row_q[k];
                m[q][k] = s * row_p[k] + c * row_q[k];
            }
            for row in &mut v {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    std::array::from_fn(|j| {
        let axis = Vec3::new(v[0][j] as f32, v[1][j] as f32, v[2][j] as f32);
        (m[j][j].max(0.0).sqrt() as f32, axis)
    })
}

/// A length in meters (or centimeters) once the scene's units per meter
/// are known, else in scene units.
pub fn format_length(length: f32, units_per_meter: Option<f32>) -> String {
    match units_per_meter {
        Some(u) => {
            let meters = length / u;
            // Where it would round to "100.0 cm", meters instead.
            if meters.abs() < 0.9995 {
                format!("{:.1} cm", meters * 100.0)
            } else {
                format!("{meters:.3} m")
            }
        }
        None => format!("{length:.4} units"),
    }
}

/// Like [`format_length`], with a minus sign when negative.
pub fn format_signed(length: f32, units_per_meter: Option<f32>) -> String {
    let sign = if length < 0.0 { "−" } else { "" };
    format!("{sign}{}", format_length(length.abs(), units_per_meter))
}

/// A vector's X, Y and Z, as lengths.
pub fn format_deltas(d: Vec3, units_per_meter: Option<f32>) -> String {
    format!(
        "ΔX {} · ΔY {} · ΔZ {}",
        format_signed(d.x, units_per_meter),
        format_signed(d.y, units_per_meter),
        format_signed(d.z, units_per_meter)
    )
}
