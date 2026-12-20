//! Clicked points and the planes they make, for the tool and the kept
//! measurements alike: the plane through clicked points or the one a
//! click's fit found, and lengths with their sign.

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::{Plane, format_length};
use gausswerk_plugin::prelude::Point;
use gausswerk_plugin::tool_control::SurfacePick;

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
            Plane::through(&at).ok_or_else(|| "Spread the points out".into())
        }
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
