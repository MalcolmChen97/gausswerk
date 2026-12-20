//! Drawing measurements over the viewport, the tool's and the kept ones:
//! lines and dots in the scene, labelled with scene text, which follows
//! the camera between the calls that draw.

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::format_length;
use gausswerk_plugin::prelude::*;

use crate::geometry::{format_signed, point};
use crate::measurement::{Kept, Kind};

/// The measured lines and points.
pub const LINE: Rgba = (1.0, 0.824, 0.235, 1.0);
/// Planes measured from.
pub const PLANE: Rgba = (0.471, 0.863, 1.0, 1.0);
/// The X, Y and Z axes, as the app colors them.
pub const AXIS_COLORS: [Rgba; 3] = [
    (0.929, 0.271, 0.329, 1.0),
    (0.529, 0.82, 0.18, 1.0),
    (0.239, 0.522, 0.961, 1.0),
];

/// `color` at `alpha` of its opacity.
pub fn faded((r, g, b, a): Rgba, alpha: f32) -> Rgba {
    (r, g, b, a * alpha)
}

/// Where to draw: the painter, the camera it draws for and the scene's
/// units.
pub struct Canvas<'a> {
    pub painter: &'a Painter,
    pub camera: &'a Camera,
    pub units: Option<f32>,
}

impl Canvas<'_> {
    pub fn line(&self, a: Vec3, b: Vec3, width: f32, color: Rgba) {
        let line = self.painter.scene_line(point(a), point(b));
        // Within 0 to 100: can't fail.
        let _ = line.set_width(width);
        line.set_color(color);
    }

    pub fn dot(&self, at: Vec3, radius: f32, color: Rgba) {
        self.painter
            .scene_marker(point(at), radius)
            .set_color(color);
    }

    /// A label centred `offset` points from `at` on screen.
    pub fn label(&self, at: Vec3, offset: (f32, f32), text: &str) {
        self.painter.scene_text(point(at), offset, text);
    }

    /// Labels the perpendicular from `target` to `foot`: by its middle, or
    /// above the point when it's too short to see (looking along the
    /// plane's normal).
    pub fn label_square(&self, target: Vec3, foot: Vec3, text: &str) {
        let screen = |p: Vec3| to_pixel(self.camera, point(p));
        let ppp = self.camera.pixels_per_point();
        let short = match (screen(target), screen(foot)) {
            (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1) < 30.0 * ppp,
            _ => true,
        };
        if short {
            self.label(target, (0.0, -20.0), text);
        } else {
            self.label((target + foot) * 0.5, (0.0, 0.0), text);
        }
    }

    /// The plane through `center` square to `normal`, as a circle of
    /// `radius` with a tick along the normal.
    pub fn disc(&self, center: Vec3, normal: Vec3, radius: f32, color: Rgba) {
        let (u, v) = normal.any_orthonormal_pair();
        let at = |k: usize| {
            let a = k as f32 / 48.0 * std::f32::consts::TAU;
            center + (u * a.cos() + v * a.sin()) * radius
        };
        for k in 0..48 {
            self.line(at(k), at(k + 1), 1.5, color);
        }
        self.line(center, center + normal * radius * 0.5, 1.5, color);
    }

    /// The segment `a`–`b` as legs along X, then Y, then Z, each labelled.
    pub fn legs(&self, a: Vec3, b: Vec3) {
        let d = b - a;
        let mut from = a;
        for (axis, color) in AXIS_COLORS.into_iter().enumerate() {
            let mut to = from;
            to[axis] = b[axis];
            if d[axis].abs() > d.length() * 0.01 {
                self.line(from, to, 1.5, color);
                let name = ["ΔX", "ΔY", "ΔZ"][axis];
                let length = format_length(d[axis].abs(), self.units);
                self.label((from + to) * 0.5, (0.0, 0.0), &format!("{name} {length}"));
            }
            from = to;
        }
    }

    /// Kept measurement `m`, the `k`th; the active one with bigger points
    /// and its name. Its points are handles: [`handle_id`].
    pub fn kept(&self, k: usize, m: &Kept, active: bool) {
        let alpha = if active { 1.0 } else { 0.7 };
        let line = faded(LINE, alpha);
        let dot = if active { 4.5 } else { 3.5 };
        let handle = |i: usize, at: Vec3, color: Rgba| {
            let id = handle_id(k, i);
            self.painter
                .scene_handle(id, point(at), dot)
                .set_color(color);
        };
        match &m.kind {
            Kind::Distance(points) => {
                for w in points.windows(2) {
                    self.line(w[0], w[1], 2.0, line);
                    let length = format_length(w[0].distance(w[1]), self.units);
                    self.label((w[0] + w[1]) * 0.5, (0.0, 0.0), &length);
                }
                for (i, p) in points.iter().enumerate() {
                    handle(i, *p, line);
                }
                if let [.., last] = points[..]
                    && points.len() > 2
                {
                    let total = format!("Total {}", format_length(m.length(), self.units));
                    self.label(last, (0.0, -18.0), &total);
                }
            }
            Kind::FromPlane {
                point,
                normal,
                targets,
            } => {
                let foot = |t: Vec3| t - *normal * (t - *point).dot(*normal);
                let reach = targets
                    .iter()
                    .map(|t| foot(*t).distance(*point))
                    .fold(m.length().abs() * 0.5, f32::max);
                self.disc(*point, *normal, reach.max(1e-3), faded(PLANE, alpha));
                handle(0, *point, faded(PLANE, alpha));
                for (i, t) in targets.iter().enumerate() {
                    self.line(*t, foot(*t), 2.0, line);
                    handle(i + 1, *t, line);
                    self.dot(foot(*t), 2.5, line);
                    let distance = format_signed((*t - *point).dot(*normal), self.units);
                    self.label_square(*t, foot(*t), &distance);
                }
            }
        }
        if active && let Some(first) = m.points().first() {
            self.label(*first, (0.0, 18.0), &m.name);
        }
    }
}

/// The id of point `i` of kept measurement `k`'s handle.
pub fn handle_id(k: usize, i: usize) -> u64 {
    ((k as u64) << 32) | i as u64
}

/// The kept measurement and its point a handle's id says.
pub fn handle_of(id: u64) -> (usize, usize) {
    ((id >> 32) as usize, (id & 0xffff_ffff) as usize)
}
