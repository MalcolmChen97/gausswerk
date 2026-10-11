//! CPU depth sort for back-to-front splat blending.
//!
//! This is a stopgap until the GPU radix sort lands: a single-pass counting
//! sort on 16-bit depth keys, which is O(n) and fast enough for a few million
//! splats when it only runs as the view direction changes.

use glam::Vec3;

const BUCKETS: usize = 1 << 16;

/// Reusable buffers for [`DepthSorter::sort`], so sorting doesn't allocate each frame.
#[derive(Default)]
pub struct DepthSorter {
    keys: Vec<u16>,
    counts: Vec<u32>,
}

impl DepthSorter {
    /// Writes splat indices into `order`, farthest along `forward` first.
    ///
    /// Only the direction matters: shifting the camera along it changes every
    /// depth by the same amount, so the order stays the same.
    pub fn sort(&mut self, positions: &[Vec3], forward: Vec3, order: &mut Vec<u32>) {
        order.clear();
        if positions.is_empty() {
            return;
        }

        let (mut min, mut max) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in positions {
            let d = p.dot(forward);
            min = min.min(d);
            max = max.max(d);
        }
        let scale = if max > min {
            (BUCKETS - 1) as f32 / (max - min)
        } else {
            0.0
        };

        // Key 0 is the farthest splat, so ascending keys give back-to-front order.
        self.keys.clear();
        self.keys.extend(
            positions
                .iter()
                .map(|p| ((max - p.dot(forward)) * scale) as u16),
        );

        self.counts.clear();
        self.counts.resize(BUCKETS, 0);
        for &k in &self.keys {
            self.counts[k as usize] += 1;
        }
        // Exclusive prefix sum: counts[k] becomes the first output slot for key k.
        let mut sum = 0;
        for c in &mut self.counts {
            let n = *c;
            *c = sum;
            sum += n;
        }

        order.resize(positions.len(), 0);
        for (i, &k) in self.keys.iter().enumerate() {
            let slot = &mut self.counts[k as usize];
            order[*slot as usize] = i as u32;
            *slot += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_back_to_front() {
        let positions: Vec<Vec3> = [3.0, -1.0, 7.0, 0.0, 7.0]
            .iter()
            .map(|&z| Vec3::new(0.0, 0.0, z))
            .collect();
        let mut order = Vec::new();
        DepthSorter::default().sort(&positions, Vec3::Z, &mut order);
        assert_eq!(order, [2, 4, 0, 3, 1]);
        DepthSorter::default().sort(&positions, -Vec3::Z, &mut order);
        assert_eq!(order, [1, 3, 0, 2, 4]);
    }
}
