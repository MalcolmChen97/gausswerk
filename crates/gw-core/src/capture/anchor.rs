//! Anchoring monocular depth priors to the scene.
//!
//! A monocular estimate (MoGe, Depth Anything, …) knows the shape of what an
//! image shows but not its scale, and tools store it normalized per image
//! (LichtFeld: min–max to 0.02..1). So per image, an affine map takes the
//! stored value to depth (or to inverse depth, *disparity*, for estimators
//! that work in it), fitted to the sparse points that image sees, whose depth
//! is known. What the depth measures differs too: the distance along the
//! camera's z axis, or along the pixel's ray (LichtFeld uses z for pinhole
//! cameras and the ray for distorted ones). [`choose_reading`] tries every
//! combination on the data rather than trusting a convention.

/// What an affine map of prior values gives: depth, or its inverse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriorSpace {
    Depth,
    Disparity,
}

/// What a prior's depth measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distance {
    /// Along the camera's z axis.
    Z,
    /// Along the pixel's ray, from the camera center.
    Ray,
}

/// How a dataset's depth prior values are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthReading {
    pub space: PriorSpace,
    pub distance: Distance,
}

impl DepthReading {
    pub const ALL: [Self; 4] = [
        Self::new(PriorSpace::Depth, Distance::Z),
        Self::new(PriorSpace::Depth, Distance::Ray),
        Self::new(PriorSpace::Disparity, Distance::Z),
        Self::new(PriorSpace::Disparity, Distance::Ray),
    ];

    pub const fn new(space: PriorSpace, distance: Distance) -> Self {
        Self { space, distance }
    }
}

/// One image's map from stored prior values (0..1, 0 = no estimate) to depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthAnchor {
    pub space: PriorSpace,
    pub scale: f32,
    pub shift: f32,
    /// Median relative depth error over the samples it was fitted to.
    pub error: f32,
    pub samples: u32,
}

impl DepthAnchor {
    /// The depth a stored prior value stands for, in the reading's
    /// [`Distance`], or `None` for "no estimate" and impossible values.
    pub fn depth(&self, value: f32) -> Option<f32> {
        if value <= 0.0 {
            return None;
        }
        let t = self.scale * value + self.shift;
        let depth = match self.space {
            PriorSpace::Depth => t,
            PriorSpace::Disparity => 1.0 / t,
        };
        (depth > 0.0 && depth.is_finite()).then_some(depth)
    }
}

/// A sparse point seen in an image: the prior's value at its pixel and the
/// point's true distances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorSample {
    pub value: f32,
    pub z: f32,
    pub ray: f32,
}

impl AnchorSample {
    fn distance(&self, distance: Distance) -> f32 {
        match distance {
            Distance::Z => self.z,
            Distance::Ray => self.ray,
        }
    }
}

/// Fewer samples than this give no anchor.
pub const MIN_SAMPLES: usize = 20;

/// Fits with a larger median relative error than this aren't anchors: the
/// prior is broken for that image (or the image barely sees the points).
pub const MAX_ERROR: f32 = 0.1;

/// Fits an image's anchor: RANSAC over pairs of samples (sparse points can be
/// mismatched, and the prior is wrong at edges), then least squares on the
/// inliers, three times with a tightening threshold.
pub fn fit(samples: &[AnchorSample], reading: DepthReading) -> Option<DepthAnchor> {
    let samples: Vec<(f32, f32)> = samples
        .iter()
        .map(|s| (s.value, s.distance(reading.distance)))
        .filter(|&(v, d)| v > 0.0 && d > 0.0 && v.is_finite() && d.is_finite())
        .collect();
    if samples.len() < MIN_SAMPLES {
        return None;
    }
    let target = |d: f32| match reading.space {
        PriorSpace::Depth => d,
        PriorSpace::Disparity => 1.0 / d,
    };
    let anchor = |scale: f32, shift: f32| DepthAnchor {
        space: reading.space,
        scale,
        shift,
        error: 0.0,
        samples: samples.len() as u32,
    };
    let rel_error = |a: &DepthAnchor, (v, d): (f32, f32)| match a.depth(v) {
        Some(p) => (p - d).abs() / d,
        None => 1.0,
    };
    // Scoring every candidate on every sample is slow for big images; a
    // strided subset is plenty to rank them.
    let stride = (samples.len() / 2000).max(1);
    let median_error = |a: &DepthAnchor, stride: usize| {
        let mut e: Vec<f32> = samples
            .iter()
            .step_by(stride)
            .map(|&s| rel_error(a, s))
            .collect();
        let mid = e.len() / 2;
        *e.select_nth_unstable_by(mid, f32::total_cmp).1
    };

    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ samples.len() as u64);
    let mut best: Option<(f32, DepthAnchor)> = None;
    for _ in 0..200 {
        let (v0, d0) = samples[rng.below(samples.len())];
        let (v1, d1) = samples[rng.below(samples.len())];
        if (v1 - v0).abs() < 1e-3 {
            continue;
        }
        let scale = (target(d1) - target(d0)) / (v1 - v0);
        let shift = target(d0) - scale * v0;
        let candidate = anchor(scale, shift);
        let e = median_error(&candidate, stride);
        if best.as_ref().is_none_or(|&(b, _)| e < b) {
            best = Some((e, candidate));
        }
    }
    let (mut error, mut best) = best?;

    for _ in 0..3 {
        let limit = (2.5 * error).max(0.005);
        // Least squares of target = scale · value + shift on the inliers.
        let (mut n, mut sv, mut st, mut svv, mut svt) = (0.0f64, 0.0f64, 0.0, 0.0, 0.0);
        for &(v, d) in &samples {
            if rel_error(&best, (v, d)) < limit {
                let (v, t) = (v as f64, target(d) as f64);
                n += 1.0;
                sv += v;
                st += t;
                svv += v * v;
                svt += v * t;
            }
        }
        let det = n * svv - sv * sv;
        if n < MIN_SAMPLES as f64 || det.abs() < 1e-12 {
            break;
        }
        let scale = (n * svt - sv * st) / det;
        let shift = (st - scale * sv) / n;
        let refit = anchor(scale as f32, shift as f32);
        let e = median_error(&refit, 1);
        if e.is_nan() || e > error * 1.5 {
            break;
        }
        (error, best) = (e, refit);
    }
    best.error = median_error(&best, 1);
    (best.error <= MAX_ERROR).then_some(best)
}

/// Which reading fits a dataset best: each is fitted to every image (only
/// the ones given), and the one with the lowest median error over the images
/// wins. Returns it with that median error, or `None` if no image could be
/// fitted.
pub fn choose_reading(images: &[Vec<AnchorSample>]) -> Option<(DepthReading, f32)> {
    DepthReading::ALL
        .into_iter()
        .filter_map(|reading| {
            let mut errors: Vec<f32> = images
                .iter()
                .filter_map(|s| fit(s, reading))
                .map(|a| a.error)
                .collect();
            if errors.is_empty() {
                return None;
            }
            let mid = errors.len() / 2;
            let median = *errors.select_nth_unstable_by(mid, f32::total_cmp).1;
            Some((reading, median))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A small deterministic random number generator (SplitMix64), so fits are
/// repeatable.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples of a view whose prior is `value = (z − 2) / 20` (a min–max
    /// normalization), with every 7th point an outlier.
    fn samples(ray_stretch: impl Fn(usize) -> f32) -> Vec<AnchorSample> {
        (0..500)
            .map(|i| {
                let z = 2.0 + 20.0 * (i as f32 * 0.618).fract();
                let value = if i % 7 == 0 { 0.9 } else { (z - 2.0) / 20.0 };
                AnchorSample {
                    value,
                    z,
                    ray: z * ray_stretch(i),
                }
            })
            .collect()
    }

    #[test]
    fn fits_depth_through_outliers() {
        let samples = samples(|_| 1.0);
        let a = fit(&samples, DepthReading::new(PriorSpace::Depth, Distance::Z)).unwrap();
        assert!((a.scale - 20.0).abs() < 1e-3, "{a:?}");
        assert!((a.shift - 2.0).abs() < 1e-3, "{a:?}");
        assert!(a.error < 1e-4);
        assert_eq!(a.depth(0.5), Some(12.0));
        assert_eq!(a.depth(0.0), None);
    }

    #[test]
    fn the_reading_that_matches_the_data_wins() {
        // The prior measures z; rays are longer off-axis, by varying amounts.
        let images = vec![samples(|i| 1.0 + 0.15 * (i as f32 * 0.37).fract()); 5];
        let (reading, error) = choose_reading(&images).unwrap();
        assert_eq!(reading, DepthReading::new(PriorSpace::Depth, Distance::Z));
        assert!(error < 1e-4);
    }

    #[test]
    fn disparity_priors_fit_in_disparity() {
        // value = 1 / depth, rescaled: a disparity-style prior.
        let samples: Vec<AnchorSample> = (0..300)
            .map(|i| {
                let z = 1.0 + 30.0 * (i as f32 * 0.618).fract();
                AnchorSample {
                    value: 0.1 + 0.8 / z,
                    z,
                    ray: z,
                }
            })
            .collect();
        let (reading, _) = choose_reading(std::slice::from_ref(&samples)).unwrap();
        assert_eq!(reading.space, PriorSpace::Disparity);
        let a = fit(&samples, reading).unwrap();
        assert!(
            (a.depth(0.1 + 0.8 / 5.0).unwrap() - 5.0).abs() < 1e-3,
            "{a:?}"
        );
    }
}
