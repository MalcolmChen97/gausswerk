//! Camera lenses as COLMAP models them: a pinhole with focal lengths and a
//! principal point, plus optional distortion. Everything else works on rays,
//! so a lens only has to map camera-space points to pixels ([`Lens::project`])
//! and pixels back to rays ([`Lens::ray`]).
//!
//! Pixel coordinates are COLMAP's: continuous, with the top-left corner of the
//! image at (0, 0), so pixel `(i, j)`'s center is at `(i + 0.5, j + 0.5)`.
//! Camera space is OpenCV's: x right, y down, z forward.

use glam::{DVec2, DVec3};

/// The COLMAP camera models a [`Lens`] can be, named as COLMAP names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LensModel {
    SimplePinhole,
    Pinhole,
    SimpleRadial,
    Radial,
    OpenCv,
    FullOpenCv,
}

impl LensModel {
    pub fn name(self) -> &'static str {
        match self {
            Self::SimplePinhole => "SIMPLE_PINHOLE",
            Self::Pinhole => "PINHOLE",
            Self::SimpleRadial => "SIMPLE_RADIAL",
            Self::Radial => "RADIAL",
            Self::OpenCv => "OPENCV",
            Self::FullOpenCv => "FULL_OPENCV",
        }
    }
}

/// Lens distortion as OpenCV's rational model: a radial factor
/// `(1 + k1 r² + k2 r⁴ + k3 r⁶) / (1 + k4 r² + k5 r⁴ + k6 r⁶)` and tangential
/// terms `p1`, `p2`. It covers SIMPLE_RADIAL, RADIAL, OPENCV and FULL_OPENCV:
/// the coefficients a model doesn't have are 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Distortion {
    /// k1, k2, k3.
    pub radial: [f64; 3],
    /// k4, k5, k6.
    pub rational: [f64; 3],
    /// p1, p2.
    pub tangential: [f64; 2],
}

impl Distortion {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// Distorted normalized image coordinates (`x / z`, `y / z`) of
    /// undistorted ones.
    pub fn apply(&self, p: DVec2) -> DVec2 {
        let r2 = p.length_squared();
        let f = self.radial_factor(r2);
        let [p1, p2] = self.tangential;
        let xy = p.x * p.y;
        DVec2::new(
            p.x * f + 2.0 * p1 * xy + p2 * (r2 + 2.0 * p.x * p.x),
            p.y * f + p1 * (r2 + 2.0 * p.y * p.y) + 2.0 * p2 * xy,
        )
    }

    fn radial_factor(&self, r2: f64) -> f64 {
        let [k1, k2, k3] = self.radial;
        let [k4, k5, k6] = self.rational;
        let num = 1.0 + r2 * (k1 + r2 * (k2 + r2 * k3));
        let den = 1.0 + r2 * (k4 + r2 * (k5 + r2 * k6));
        num / den
    }

    /// The undistorted coordinates that [`Self::apply`] maps to `d`, by
    /// Newton's method. `None` if it doesn't converge.
    pub fn invert(&self, d: DVec2) -> Option<DVec2> {
        if self.is_none() {
            return Some(d);
        }
        // Distortion is small next to the identity, so `d` is a good start.
        let mut p = d;
        const H: f64 = 1e-7;
        for _ in 0..20 {
            let err = self.apply(p) - d;
            if err.length_squared() < 1e-24 {
                return Some(p);
            }
            // The Jacobian by central differences: f64 leaves plenty of
            // precision, and it saves deriving the rational model by hand.
            let jx = (self.apply(p + DVec2::X * H) - self.apply(p - DVec2::X * H)) / (2.0 * H);
            let jy = (self.apply(p + DVec2::Y * H) - self.apply(p - DVec2::Y * H)) / (2.0 * H);
            let det = jx.x * jy.y - jy.x * jx.y;
            if det.abs() < 1e-12 {
                return None;
            }
            // Solve J · step = err (Cramer's rule for 2 × 2).
            let step = DVec2::new(
                (err.x * jy.y - jy.x * err.y) / det,
                (jx.x * err.y - err.x * jx.y) / det,
            );
            p -= step;
            if !p.is_finite() {
                return None;
            }
        }
        ((self.apply(p) - d).length_squared() < 1e-16).then_some(p)
    }
}

/// A camera's lens: image size, intrinsics and distortion.
#[derive(Clone, Debug, PartialEq)]
pub struct Lens {
    pub model: LensModel,
    pub width: u32,
    pub height: u32,
    /// fx, fy in pixels.
    pub focal: DVec2,
    /// cx, cy in pixels.
    pub center: DVec2,
    pub distortion: Distortion,
    /// Undistorted points further out than this (r² in normalized
    /// coordinates) aren't imaged: past it, the distortion polynomial folds
    /// back, and points far outside the view would land inside the image.
    max_r2: f64,
}

impl Lens {
    pub fn new(
        model: LensModel,
        width: u32,
        height: u32,
        focal: DVec2,
        center: DVec2,
        distortion: Distortion,
    ) -> Self {
        let mut lens = Self {
            model,
            width,
            height,
            focal,
            center,
            distortion,
            max_r2: f64::INFINITY,
        };
        lens.max_r2 = lens.fold_radius2();
        lens
    }

    /// An undistorted pinhole lens.
    pub fn pinhole(width: u32, height: u32, focal: DVec2, center: DVec2) -> Self {
        Self::new(
            LensModel::Pinhole,
            width,
            height,
            focal,
            center,
            Distortion::default(),
        )
    }

    pub fn is_pinhole(&self) -> bool {
        self.distortion.is_none()
    }

    /// Where the radial mapping stops growing, as r² (in normalized
    /// coordinates), searched out to 3 × the image corners' radius; beyond
    /// that, nothing is imaged anyway.
    fn fold_radius2(&self) -> f64 {
        let corner = (DVec2::new(self.width as f64, self.height as f64) - self.center)
            .abs()
            .max(self.center.abs())
            / self.focal;
        let limit = 3.0 * corner.length();
        if self.distortion.is_none() {
            return limit * limit;
        }
        const STEPS: usize = 2000;
        let mut last = 0.0;
        for i in 1..=STEPS {
            let r = limit * i as f64 / STEPS as f64;
            let imaged = r * self.distortion.radial_factor(r * r);
            if imaged <= last {
                let r = limit * (i - 1) as f64 / STEPS as f64;
                return r * r;
            }
            last = imaged;
        }
        limit * limit
    }

    /// The pixel a camera-space point is imaged at, or `None` if it's behind
    /// the camera or outside what the lens images. The pixel may still be
    /// outside the image ([`Self::contains`]).
    pub fn project(&self, p: DVec3) -> Option<DVec2> {
        if p.z <= 1e-9 {
            return None;
        }
        let n = p.truncate() / p.z;
        if n.length_squared() > self.max_r2 {
            return None;
        }
        Some(self.distortion.apply(n) * self.focal + self.center)
    }

    /// The unit camera-space ray through a pixel, or `None` where the lens
    /// images nothing.
    pub fn ray(&self, pixel: DVec2) -> Option<DVec3> {
        let d = (pixel - self.center) / self.focal;
        let n = self.distortion.invert(d)?;
        (n.length_squared() <= self.max_r2).then(|| n.extend(1.0).normalize())
    }

    /// Whether a pixel position lies in the image.
    pub fn contains(&self, pixel: DVec2) -> bool {
        pixel.x >= 0.0
            && pixel.y >= 0.0
            && pixel.x < self.width as f64
            && pixel.y < self.height as f64
    }

    /// The same lens for an image scaled to `width` × `height` (e.g. a depth
    /// map stored smaller than the photo).
    pub fn scaled(&self, width: u32, height: u32) -> Self {
        let s = DVec2::new(
            width as f64 / self.width as f64,
            height as f64 / self.height as f64,
        );
        Self::new(
            self.model,
            width,
            height,
            self.focal * s,
            self.center * s,
            self.distortion,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opencv() -> Lens {
        Lens::new(
            LensModel::OpenCv,
            1920,
            1280,
            DVec2::new(1500.0, 1490.0),
            DVec2::new(955.0, 645.0),
            Distortion {
                radial: [-0.12, 0.05, 0.0],
                tangential: [0.001, -0.0007],
                ..Default::default()
            },
        )
    }

    #[test]
    fn pinhole_projects_through_the_principal_point() {
        let lens = Lens::pinhole(100, 80, DVec2::splat(50.0), DVec2::new(50.0, 40.0));
        let pixel = lens.project(DVec3::new(1.0, -0.4, 2.0)).unwrap();
        assert!((pixel - DVec2::new(75.0, 30.0)).length() < 1e-12);
        assert!(lens.project(DVec3::new(0.0, 0.0, -1.0)).is_none());
        let ray = lens.ray(pixel).unwrap();
        assert!((ray - DVec3::new(1.0, -0.4, 2.0).normalize()).length() < 1e-12);
    }

    #[test]
    fn distorted_rays_round_trip_over_the_whole_image() {
        for lens in [
            opencv(),
            Lens::new(
                LensModel::FullOpenCv,
                1920,
                1280,
                DVec2::splat(1200.0),
                DVec2::new(960.0, 640.0),
                Distortion {
                    radial: [0.3, -0.05, 0.01],
                    rational: [0.25, -0.04, 0.008],
                    tangential: [0.0005, 0.0003],
                },
            ),
        ] {
            for j in 0..=16 {
                for i in 0..=16 {
                    let pixel = DVec2::new(
                        i as f64 / 16.0 * lens.width as f64,
                        j as f64 / 16.0 * lens.height as f64,
                    );
                    let ray = lens.ray(pixel).expect("every pixel has a ray");
                    let back = lens.project(ray * 3.0).unwrap();
                    assert!((back - pixel).length() < 1e-6, "{pixel} -> {back}");
                }
            }
        }
    }

    #[test]
    fn points_past_the_fold_arent_imaged() {
        // Strong barrel distortion: r (1 − 0.3 r²) peaks at r ≈ 1.05, then
        // turns back towards the image center.
        let lens = Lens::new(
            LensModel::SimpleRadial,
            1000,
            1000,
            DVec2::splat(500.0),
            DVec2::splat(500.0),
            Distortion {
                radial: [-0.3, 0.0, 0.0],
                ..Default::default()
            },
        );
        assert!(lens.project(DVec3::new(1.0, 0.0, 1.0)).is_some());
        // Undistorted r = 2 would image at r = 2 · (1 − 1.2) < 0: folded.
        assert!(lens.project(DVec3::new(2.0, 0.0, 1.0)).is_none());
    }

    #[test]
    fn scaled_lenses_project_to_scaled_pixels() {
        let lens = opencv();
        let half = lens.scaled(960, 640);
        let p = DVec3::new(0.3, 0.2, 1.5);
        let full = lens.project(p).unwrap();
        let small = half.project(p).unwrap();
        assert!((small * 2.0 - full).length() < 1e-9);
    }
}
