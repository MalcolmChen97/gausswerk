//! A k-d tree over points, for finding each splat's nearest neighbours.

use glam::Vec3;

/// Ranges this short are searched point by point.
const LEAF: usize = 8;

/// A balanced k-d tree stored as one array: the middle point of every range
/// splits it (along `axes[mid]`) into the points before and after it.
pub(crate) struct KdTree {
    points: Vec<(Vec3, u32)>,
    axes: Vec<u8>,
}

impl KdTree {
    /// Builds the tree over `points` (position, id), on `threads` threads.
    pub fn new(mut points: Vec<(Vec3, u32)>, threads: usize) -> Self {
        let mut axes = vec![0; points.len()];
        // Each level of spawning doubles the threads at work.
        let spawn_depth = threads.max(1).next_power_of_two().trailing_zeros();
        build(&mut points, &mut axes, spawn_depth);
        Self { points, axes }
    }

    /// Fills `out` with the points nearest to `q`, leaving out the one with
    /// id `skip` (the query point itself).
    pub fn nearest<const K: usize>(&self, q: Vec3, skip: u32, out: &mut Nearest<K>) {
        search(&self.points, &self.axes, q, skip, out);
    }
}

fn build(points: &mut [(Vec3, u32)], axes: &mut [u8], spawn_depth: u32) {
    if points.len() <= LEAF {
        return;
    }
    let axis = widest_axis(points);
    let mid = points.len() / 2;
    points.select_nth_unstable_by(mid, |a, b| a.0[axis].total_cmp(&b.0[axis]));
    axes[mid] = axis as u8;
    let (left, rest) = points.split_at_mut(mid);
    let (left_axes, rest_axes) = axes.split_at_mut(mid);
    let (right, right_axes) = (&mut rest[1..], &mut rest_axes[1..]);
    if spawn_depth > 0 {
        // `split_at_mut` gave two slices that don't overlap, so the borrow
        // checker lets another thread fill one while this one fills the other.
        std::thread::scope(|scope| {
            scope.spawn(|| build(left, left_axes, spawn_depth - 1));
            build(right, right_axes, spawn_depth - 1);
        });
    } else {
        build(left, left_axes, 0);
        build(right, right_axes, 0);
    }
}

/// The axis along which (a sample of) `points` spread the most.
fn widest_axis(points: &[(Vec3, u32)]) -> usize {
    let step = (points.len() / 256).max(1);
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for (p, _) in points.iter().step_by(step) {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    let extent = hi - lo;
    if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    }
}

fn search<const K: usize>(
    points: &[(Vec3, u32)],
    axes: &[u8],
    q: Vec3,
    skip: u32,
    out: &mut Nearest<K>,
) {
    if points.len() <= LEAF {
        for &(p, id) in points {
            if id != skip {
                out.offer(p.distance_squared(q), id);
            }
        }
        return;
    }
    let mid = points.len() / 2;
    let (p, id) = points[mid];
    if id != skip {
        out.offer(p.distance_squared(q), id);
    }
    let axis = axes[mid] as usize;
    let diff = q[axis] - p[axis];
    let (left, right) = (&points[..mid], &points[mid + 1..]);
    let (left_axes, right_axes) = (&axes[..mid], &axes[mid + 1..]);
    let (near, near_axes, far, far_axes) = if diff < 0.0 {
        (left, left_axes, right, right_axes)
    } else {
        (right, right_axes, left, left_axes)
    };
    search(near, near_axes, q, skip, out);
    // The far side can only hold nearer points if the split plane is nearer.
    if diff * diff < out.worst() {
        search(far, far_axes, q, skip, out);
    }
}

/// The `K` nearest points found so far, nearest first.
///
/// `K` is a *const generic*: a number that is part of the type, so the
/// array has a fixed size and lives on the stack.
pub(crate) struct Nearest<const K: usize> {
    found: [(f32, u32); K],
    len: usize,
    /// Squared distance points must be within to count.
    limit: f32,
}

impl<const K: usize> Default for Nearest<K> {
    fn default() -> Self {
        Self::within(f32::INFINITY)
    }
}

impl<const K: usize> Nearest<K> {
    /// Keeps only points within `radius`: a search far from every point
    /// then ends quickly instead of visiting most of the tree.
    pub fn within(radius: f32) -> Self {
        Self {
            found: [(f32::INFINITY, u32::MAX); K],
            len: 0,
            limit: radius * radius,
        }
    }

    /// Squared distance of the furthest point kept, once there are `K`.
    fn worst(&self) -> f32 {
        if self.len < K {
            self.limit
        } else {
            self.found[K - 1].0
        }
    }

    fn offer(&mut self, d2: f32, id: u32) {
        if d2 >= self.worst() {
            return;
        }
        // Insertion sort: shift the further ones up by one.
        let mut k = self.len.min(K - 1);
        while k > 0 && self.found[k - 1].0 > d2 {
            self.found[k] = self.found[k - 1];
            k -= 1;
        }
        self.found[k] = (d2, id);
        self.len = (self.len + 1).min(K);
    }

    /// The ids found, nearest first.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.found[..self.len].iter().map(|&(_, id)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_same_neighbours_as_brute_force() {
        // A deterministic scatter, denser in one corner.
        let points: Vec<(Vec3, u32)> = (0..2000u32)
            .map(|i| {
                let f = i as f32;
                let p = Vec3::new(
                    (f * 0.618).fract(),
                    (f * 0.414).fract(),
                    (f * 0.732).fract(),
                );
                (p * p * Vec3::new(4.0, 1.0, 2.0), i)
            })
            .collect();
        let tree = KdTree::new(points.clone(), 4);
        for &(q, id) in points.iter().step_by(37) {
            let mut nearest = Nearest::<6>::default();
            tree.nearest(q, id, &mut nearest);
            let mut brute: Vec<(f32, u32)> = points
                .iter()
                .filter(|p| p.1 != id)
                .map(|p| (p.0.distance_squared(q), p.1))
                .collect();
            brute.sort_by(|a, b| a.0.total_cmp(&b.0));
            let expected: Vec<f32> = brute[..6].iter().map(|b| b.0).collect();
            let found: Vec<f32> = nearest.found.iter().map(|f| f.0).collect();
            assert_eq!(found, expected);
        }
    }
}
