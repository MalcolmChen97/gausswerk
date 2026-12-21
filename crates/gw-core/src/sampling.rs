//! Repeatable sampling: a small random number generator, and points spread
//! evenly by the golden angle.

use glam::Vec3;

/// The golden angle, π (3 − √5) radians: points turned by it one after
/// another never line up into rows or spokes.
pub(crate) const GOLDEN_ANGLE: f32 = 2.399_963_2;

/// SplitMix64's finalizer: every bit of `z` moves every bit out, so close
/// inputs (counters, cell keys) give unrelated outputs.
pub fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A small, fast pseudo-random generator (SplitMix64): reproducible from its
/// seed, which is all generation and fitting need. Not for anything secret.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        // `mix` adds the step to the state it finalizes.
        let state = self.0;
        self.0 = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(state)
    }

    /// Uniform in 0..1.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in -1..1.
    pub fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }

    /// Uniform in `lo..hi`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    /// Uniform in 0..n.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// `count` unit directions spread evenly over the sphere (a Fibonacci
/// sphere): heights evenly spaced along Y, which spaces the points evenly
/// by area, each turned by the golden angle from the one before. The first
/// is nearest +Y.
pub fn sphere_directions(count: usize) -> impl Iterator<Item = Vec3> {
    (0..count).map(move |i| {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let phi = GOLDEN_ANGLE * i as f32;
        Vec3::new(r * phi.cos(), y, r * phi.sin())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_golden_angle_is_exact() {
        let exact = std::f64::consts::PI * (3.0 - 5f64.sqrt());
        assert!((f64::from(GOLDEN_ANGLE) - exact).abs() < 1e-6);
    }

    #[test]
    fn rng_is_splitmix64() {
        // The first output for seed 0 (Vigna's reference implementation).
        assert_eq!(Rng::new(0).next_u64(), 0xe220_a839_7b1d_cdaf);
        let mut rng = Rng::new(7);
        assert!(
            (0..1000)
                .map(|_| rng.unit())
                .all(|u| (0.0..1.0).contains(&u))
        );
    }

    #[test]
    fn sphere_directions_cover_the_sphere_evenly() {
        let dirs: Vec<Vec3> = sphere_directions(500).collect();
        assert!(dirs.iter().all(|d| (d.length() - 1.0).abs() < 1e-5));
        // Every direction has a neighbour close by, and none sit on top of
        // another.
        for (i, d) in dirs.iter().enumerate() {
            let nearest = (dirs.iter().enumerate())
                .filter(|&(j, _)| j != i)
                .map(|(_, e)| d.angle_between(*e))
                .fold(f32::INFINITY, f32::min);
            assert!(nearest > 0.05 && nearest < 0.2, "{i}: {nearest}");
        }
    }
}
