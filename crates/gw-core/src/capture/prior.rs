//! Depth priors for meshing: a
//! view's prior where its splats show no surface, so meshing can fill spots
//! the splats left thin. And normal priors, which weigh the views'
//! rays and sharpen the mesh ([`ViewMap::add_normals`]).
//!
//! A prior anchored to the sparse points is a few percent off, and not
//! evenly: MoGe bends depth (nearer than the splats close up, further in the
//! distance). So each view's prior is refit to the splats' own depth where
//! the view has both: an affine map of depth (robust, as anchors are), then a
//! smooth correction over the image, the median ratio left per region.
//! Views whose prior still disagrees are dropped.

use glam::{DVec3, Vec3};

use super::anchor::{self, AnchorSample, DepthReading, Distance, PriorSpace};
use super::depth::{EDGE_STEP, MIN_FACING, NO_NORMAL, PriorPixel, ViewMap, pack_normal};

/// Refit priors further off the splats' depth than this (median relative
/// error) are dropped.
pub const MAX_ERROR: f32 = 0.05;
/// Pixels with both the splats' and the prior's depth needed to refit.
const MIN_SAMPLES: usize = 200;
/// At most this many of them are used for the affine fit.
const FIT_SAMPLES: usize = 20_000;
/// Regions of the correction along the image's longer side.
const REGIONS: u32 = 8;
/// A region's correction needs this many samples; others take their
/// neighbours'.
const MIN_REGION_SAMPLES: usize = 8;
/// The correction changes depth by at most this share.
const MAX_CORRECTION: f32 = 0.15;

impl ViewMap {
    /// Adds the view's depth prior (`prior`: anchored camera z per map
    /// pixel, NaN for none) where the splats are faint (the map's NaN
    /// pixels), refit to the map's depth. Prior pixels at the prior's own edges (MoGe smooths a step into
    /// "flying pixels" between its sides) and grazing ones are left out.
    /// Returns `false`, adding nothing, if the prior can't be refit or still
    /// disagrees with the splats.
    pub fn add_prior(&mut self, prior: &[f32]) -> bool {
        let (w, h) = (self.lens.width, self.lens.height);
        let n = (w * h) as usize;
        if prior.len() != n || self.depth.len() != n {
            return false;
        }
        let both: Vec<u32> = (0..n as u32)
            .filter(|&i| {
                let (s, p) = (self.depth[i as usize], prior[i as usize]);
                s.is_finite() && s > 0.0 && p.is_finite() && p > 0.0
            })
            .collect();
        if both.len() < MIN_SAMPLES {
            return false;
        }

        // Affine in depth. The prior is scaled to about 1 first, as the
        // anchor fit expects values of that order.
        let mut sorted: Vec<f32> = both.iter().map(|&i| prior[i as usize]).collect();
        let mid = sorted.len() / 2;
        let typical = *sorted.select_nth_unstable_by(mid, f32::total_cmp).1;
        let stride = (both.len() / FIT_SAMPLES).max(1);
        let samples: Vec<AnchorSample> = both
            .iter()
            .step_by(stride)
            .map(|&i| {
                let s = self.depth[i as usize];
                AnchorSample {
                    value: prior[i as usize] / typical,
                    z: s,
                    ray: s,
                }
            })
            .collect();
        let reading = DepthReading::new(PriorSpace::Depth, Distance::Z);
        let Some(affine) = anchor::fit(&samples, reading) else {
            return false;
        };
        let fitted = |p: f32| {
            if p.is_finite() {
                affine.depth(p / typical)
            } else {
                None
            }
        };

        // What's left, per region.
        let correction = Correction::fit(
            w,
            h,
            both.iter().filter_map(|&i| {
                let f = fitted(prior[i as usize])?;
                Some((i, self.depth[i as usize] / f))
            }),
        );
        let refit: Vec<f32> = (0..n as u32)
            .map(|i| match fitted(prior[i as usize]) {
                Some(f) => f * correction.at(i % w, i / w),
                None => f32::NAN,
            })
            .collect();
        let mut errors: Vec<f32> = both
            .iter()
            .map(|&i| {
                let s = self.depth[i as usize];
                let r = refit[i as usize];
                if r.is_finite() {
                    (r - s).abs() / s
                } else {
                    1.0
                }
            })
            .collect();
        let mid = errors.len() / 2;
        let error = *errors.select_nth_unstable_by(mid, f32::total_cmp).1;
        if error > MAX_ERROR {
            return false;
        }

        // The prior's surface where the splats show none.
        let point = |x: u32, y: u32| -> Option<DVec3> {
            let z = refit[(y * w + x) as usize];
            z.is_finite().then_some(())?;
            Some(self.ray(x, y)? * z as f64)
        };
        let mut pixels = Vec::new();
        for y in 1..h.saturating_sub(1) {
            for x in 1..w.saturating_sub(1) {
                let i = y * w + x;
                // Only where the splats are faint (NaN), not at their
                // surface or edges.
                if !self.depth[i as usize].is_nan() {
                    continue;
                }
                let d = refit[i as usize];
                if !d.is_finite() {
                    continue;
                }
                let smooth = [i - 1, i + 1, i - w, i + w].into_iter().all(|k| {
                    let e = refit[k as usize];
                    e.is_finite() && (e - d).abs() <= EDGE_STEP * d
                });
                if !smooth {
                    continue;
                }
                let (Some(p), Some(right), Some(down)) =
                    (point(x, y), point(x + 1, y), point(x, y + 1))
                else {
                    continue;
                };
                let mut normal = (right - p).cross(down - p).normalize_or_zero();
                if normal.dot(p) > 0.0 {
                    normal = -normal;
                }
                let facing = -normal.dot(p.normalize_or_zero()) as f32;
                if facing >= MIN_FACING {
                    pixels.push(PriorPixel {
                        index: i,
                        depth: d,
                        facing,
                        normal: normal.as_vec3(),
                    });
                }
            }
        }
        self.prior = pixels;
        self.prior_error = error;
        true
    }

    /// Adds the view's normal prior (`normals`: camera space per map pixel,
    /// OpenCV axes, zero for none) at the pixels with a surface: the
    /// splats' and, after [`ViewMap::add_prior`], the depth prior's, whose
    /// normals it replaces (MoGe's normals are its own estimate, sharper
    /// than its depth's differences). Prior pixels it shows grazing are
    /// dropped. Returns `false`, adding nothing, if the normals disagree
    /// with the splats' depth (median cosine to its normals under
    /// [`MIN_NORMAL_AGREEMENT`]) or there's too little of it to tell.
    pub fn add_normals(&mut self, normals: &[Vec3]) -> bool {
        let (w, h) = (self.lens.width, self.lens.height);
        let n = (w * h) as usize;
        if normals.len() != n || self.depth.len() != n {
            return false;
        }
        let rays: Vec<Option<DVec3>> = (0..n as u32).map(|i| self.ray(i % w, i / w)).collect();
        // Turned to the camera.
        let normal_at = |i: usize| -> Option<Vec3> {
            let v = normals[i];
            let ray = rays[i]?.as_vec3();
            (v.length_squared() > 0.25).then(|| {
                let v = v.normalize();
                if v.dot(ray) > 0.0 { -v } else { v }
            })
        };

        // Agreement with the normals of the splats' depth, from each solid
        // pixel and its right and lower neighbours.
        let point = |i: usize| -> Option<DVec3> {
            let z = self.depth[i];
            z.is_finite().then_some(())?;
            Some(rays[i]? * z as f64)
        };
        let mut cosines = Vec::new();
        for y in 0..h.saturating_sub(1) {
            for x in 0..w.saturating_sub(1) {
                let i = (y * w + x) as usize;
                let (Some(p), Some(right), Some(down), Some(prior)) =
                    (point(i), point(i + 1), point(i + w as usize), normal_at(i))
                else {
                    continue;
                };
                let d = (right - p).cross(down - p).normalize_or_zero().as_vec3();
                if d.dot(p.normalize_or_zero().as_vec3()).abs() < MIN_FACING {
                    continue;
                }
                cosines.push(prior.dot(d).abs());
            }
        }
        if cosines.len() < MIN_SAMPLES {
            return false;
        }
        let mid = cosines.len() / 2;
        if *cosines.select_nth_unstable_by(mid, f32::total_cmp).1 < MIN_NORMAL_AGREEMENT {
            return false;
        }

        let mut packed = vec![NO_NORMAL; n];
        for (i, out) in packed.iter_mut().enumerate() {
            if self.depth[i].is_finite()
                && let Some(v) = normal_at(i)
            {
                *out = pack_normal(v);
            }
        }
        self.prior.retain_mut(|p| {
            let i = p.index as usize;
            let (Some(v), Some(ray)) = (normal_at(i), rays[i]) else {
                // Keeps the depth's normal.
                return true;
            };
            let facing = -v.dot(ray.normalize().as_vec3());
            packed[i] = pack_normal(v);
            p.normal = v;
            p.facing = facing;
            facing >= MIN_FACING
        });
        self.normals = packed;
        true
    }
}

/// A view's normal prior is dropped if the median cosine of its normals to
/// those of the splats' depth is lower than this. (On the house, MoGe's
/// normals have a mean cosine of 0.89 to those of its own depth.)
pub const MIN_NORMAL_AGREEMENT: f32 = 0.7;

/// A smooth factor over an image: per region the median ratio of the
/// splats' depth to the fitted prior, regions without enough samples filled
/// from their neighbours, bilinear between region centers.
struct Correction {
    /// Region size in pixels.
    size: u32,
    n: [u32; 2],
    factors: Vec<f32>,
}

impl Correction {
    fn fit(w: u32, h: u32, ratios: impl Iterator<Item = (u32, f32)>) -> Self {
        let size = w.max(h).div_ceil(REGIONS).max(1);
        let n = [w.div_ceil(size), h.div_ceil(size)];
        let mut per: Vec<Vec<f32>> = vec![Vec::new(); (n[0] * n[1]) as usize];
        for (i, r) in ratios {
            if r.is_finite() {
                let (x, y) = (i % w / size, i / w / size);
                per[(y * n[0] + x) as usize].push(r);
            }
        }
        let limit = |r: f32| r.clamp(1.0 - MAX_CORRECTION, 1.0 + MAX_CORRECTION);
        let mut factors: Vec<Option<f32>> = per
            .into_iter()
            .map(|mut r| {
                (r.len() >= MIN_REGION_SAMPLES).then(|| {
                    let mid = r.len() / 2;
                    limit(*r.select_nth_unstable_by(mid, f32::total_cmp).1)
                })
            })
            .collect();
        fill_from_neighbours(&mut factors, n);
        Self {
            size,
            n,
            factors: factors.into_iter().map(|f| f.unwrap_or(1.0)).collect(),
        }
    }

    /// The factor at pixel `(x, y)`.
    fn at(&self, x: u32, y: u32) -> f32 {
        let s = self.size as f32;
        let u = ((x as f32 + 0.5) / s - 0.5).clamp(0.0, (self.n[0] - 1) as f32);
        let v = ((y as f32 + 0.5) / s - 0.5).clamp(0.0, (self.n[1] - 1) as f32);
        let (x0, y0) = (u.floor() as u32, v.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.n[0] - 1), (y0 + 1).min(self.n[1] - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let f = |x: u32, y: u32| self.factors[(y * self.n[0] + x) as usize];
        (f(x0, y0) * (1.0 - fx) + f(x1, y0) * fx) * (1.0 - fy)
            + (f(x0, y1) * (1.0 - fx) + f(x1, y1) * fx) * fy
    }
}

/// Fills the regions of `factors` (`n` across, row by row) that have none
/// with the mean of their known neighbours, ring by ring, until every one
/// has a factor or none is known.
fn fill_from_neighbours(factors: &mut [Option<f32>], n: [u32; 2]) {
    loop {
        let before = factors.to_vec();
        let mut filled = false;
        for y in 0..n[1] {
            for x in 0..n[0] {
                let i = (y * n[0] + x) as usize;
                if before[i].is_none()
                    && let Some(mean) = neighbour_mean(&before, n, x, y)
                {
                    factors[i] = Some(mean);
                    filled = true;
                }
            }
        }
        if !filled {
            break;
        }
    }
}

/// The mean of the known factors in the 3 × 3 regions around `(x, y)`.
fn neighbour_mean(factors: &[Option<f32>], n: [u32; 2], x: u32, y: u32) -> Option<f32> {
    let (mut sum, mut count) = (0.0, 0);
    for ny in y.saturating_sub(1)..(y + 2).min(n[1]) {
        for nx in x.saturating_sub(1)..(x + 2).min(n[0]) {
            if let Some(f) = factors[(ny * n[0] + nx) as usize] {
                sum += f;
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum / count as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{Lens, Pose};
    use glam::{DQuat, DVec2};

    const W: u32 = 160;
    const H: u32 = 120;

    /// A wall tilted away to the right: camera z 3 at the left, 5 at the
    /// right edge.
    fn truth(x: u32, _y: u32) -> f32 {
        3.0 + 2.0 * (x as f32 + 0.5) / W as f32
    }

    /// A map of the wall with a hole in the splats (a patch they left thin),
    /// whose left column is an edge (covered, but not surface).
    fn holed_map() -> ViewMap {
        let lens = Lens::pinhole(W, H, DVec2::splat(150.0), DVec2::new(80.0, 60.0));
        let pose = Pose {
            rotation: DQuat::IDENTITY,
            translation: DVec3::ZERO,
        };
        let depth = (0..W * H)
            .map(|i| {
                let (x, y) = (i % W, i / W);
                let hole = (60..100).contains(&x) && (40..80).contains(&y);
                match (hole, x == 60) {
                    (true, true) => f32::INFINITY,
                    (true, false) => f32::NAN,
                    _ => truth(x, y),
                }
            })
            .collect();
        ViewMap::from_depth(pose, lens, depth)
    }

    #[test]
    fn corrections_fill_regions_without_samples_from_their_neighbours() {
        // 8 × 8 regions of 10 pixels; samples only in the top left one and
        // the bottom right one.
        let w = REGIONS * 10;
        let samples = |x: u32, y: u32, r: f32| (0..10).map(move |k| ((y * w + x + k), r));
        let ratios = samples(0, 0, 1.1).chain(samples(w - 10, w - 1, 0.9));
        let c = Correction::fit(w, w, ratios);
        let f = |x: usize, y: usize| c.factors[y * REGIONS as usize + x];
        assert_eq!((f(0, 0), f(7, 7)), (1.1, 0.9));
        // Filled ring by ring from the nearer one; the middle from both.
        assert_eq!((f(1, 0), f(2, 2)), (1.1, 1.1));
        assert_eq!((f(6, 7), f(5, 5)), (0.9, 0.9));
        assert!((f(3, 4) - 1.0).abs() < 0.1, "{}", f(3, 4));
        // With no samples at all, no correction.
        let none = Correction::fit(w, w, std::iter::empty());
        assert!(none.factors.iter().all(|&f| f == 1.0));
    }

    #[test]
    fn priors_refit_to_the_splats_fill_their_holes() {
        let mut map = holed_map();
        // An anchored prior: off by an affine map and bent by a smooth
        // factor over the image (up to ±6 %), as MoGe's are.
        let prior: Vec<f32> = (0..W * H)
            .map(|i| {
                let (x, y) = (i % W, i / W);
                let bend = 1.0 + 0.06 * ((x as f32 / W as f32) * 2.0 - 1.0) * (y as f32 / H as f32);
                (truth(x, y) * bend) * 0.8 + 0.4
            })
            .collect();
        assert!(map.add_prior(&prior));
        assert!(map.prior_error < 0.01, "{}", map.prior_error);
        // Only the hole's faint pixels get prior pixels, all of them at the
        // wall.
        assert!(map.prior.len() > 35 * 35, "{}", map.prior.len());
        for p in &map.prior {
            let (x, y) = (p.index % W, p.index / W);
            assert!(
                (61..100).contains(&x) && (40..80).contains(&y),
                "({x}, {y})"
            );
            let want = truth(x, y);
            assert!(
                (p.depth - want).abs() < 0.01 * want,
                "({x}, {y}): {} vs {want}",
                p.depth
            );
            assert!(p.facing > 0.5);
        }
    }

    /// The wall's normal at pixel `(x, y)`, camera space, facing the camera
    /// (from its points there and a pixel to the right and below).
    fn wall_normal(x: u32, y: u32) -> Vec3 {
        let point = |x: u32, y: u32| {
            let r = Vec3::new(
                (x as f32 + 0.5 - 80.0) / 150.0,
                (y as f32 + 0.5 - 60.0) / 150.0,
                1.0,
            );
            r * truth(x, y)
        };
        let p = point(x, y);
        let n = (point(x + 1, y) - p).cross(point(x, y + 1) - p).normalize();
        if n.dot(p) > 0.0 { -n } else { n }
    }

    #[test]
    fn normal_priors_that_agree_with_the_splats_are_added() {
        let mut map = holed_map();
        let depth_prior: Vec<f32> = (0..W * H).map(|i| truth(i % W, i / W)).collect();
        assert!(map.add_prior(&depth_prior));
        let before = map.prior.len();
        // Stored facing away from the camera, as some tools do: turned.
        let normals: Vec<Vec3> = (0..W * H).map(|i| -wall_normal(i % W, i / W)).collect();
        assert!(map.add_normals(&normals));
        // At the splats' surface and the prior's pixels, not at edges.
        for i in 0..(W * H) as usize {
            let has = map.normal(i).is_some();
            let prior = map.prior.iter().any(|p| p.index as usize == i);
            assert_eq!(has, map.depth[i].is_finite() || prior, "pixel {i}");
        }
        let i = (30 * W + 20) as usize;
        let want = wall_normal(20, 30);
        assert!(map.normal(i).unwrap().angle_between(want) < 1e-3);
        // The prior pixels take the normal prior's normal.
        assert_eq!(map.prior.len(), before);
        for p in &map.prior {
            let packed = map.normal(p.index as usize).unwrap();
            assert!(p.normal.angle_between(packed) < 1e-3);
        }
    }

    #[test]
    fn normal_priors_that_disagree_with_the_splats_are_dropped() {
        let mut map = holed_map();
        // Normals of some other view, scattered every which way.
        let normals: Vec<Vec3> = (0..W * H)
            .map(|i| {
                let f = |k: f32| (i as f32 * k).fract() * 2.0 - 1.0;
                Vec3::new(f(0.618), f(0.414), f(0.271))
            })
            .collect();
        assert!(!map.add_normals(&normals));
        assert!(map.normals.is_empty());
    }

    #[test]
    fn priors_that_disagree_with_the_splats_are_dropped() {
        let mut map = holed_map();
        // The prior of some other view.
        let prior: Vec<f32> = (0..W * H)
            .map(|i| 2.0 + ((i as f32 * 0.618).fract() * 7.0).floor())
            .collect();
        assert!(!map.add_prior(&prior));
        assert!(map.prior.is_empty());
    }
}
