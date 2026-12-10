//! How far splats and faces are from a finished stroke on screen, which the
//! brush falloff turns into how much paint they get.
//!
//! A long stroke has thousands of segments (one every fifth of the radius)
//! and can cover millions of splats: measuring each splat against every
//! segment takes billions of steps, seconds of a stalled UI. [`SegmentGrid`]
//! files the segments by the screen cells they reach, so each splat is
//! measured against the few that share its cell.

use glam::Vec2;
use gw_plugin_api::{glam, gw_core};

/// At most about this many cells: past it they grow beyond the radius
/// (a tiny brush dragged far off the viewport), so the grid stays small.
const MAX_CELLS: f32 = (1 << 20) as f32;

/// A stroke's segments, filed under every square cell of the screen that
/// comes within the brush radius of them. Everything within the radius of a
/// point is filed under the point's cell; so is everything within the
/// radius of a triangle under the cells its box covers.
pub(crate) struct SegmentGrid {
    /// The corner of cell (0, 0), in pixels.
    origin: Vec2,
    /// Cell width in pixels.
    cell: f32,
    /// Cells across and down; `[0, 0]` without segments.
    size: [usize; 2],
    /// Where each cell's segments start in `filed`, row by row, and where
    /// the last one's end: a cell's segments are `filed[starts[c]..starts[c + 1]]`.
    starts: Vec<usize>,
    /// The segments, cell by cell; most are filed under a few cells.
    filed: Vec<(Vec2, Vec2)>,
    /// Each segment once, for triangles that cover so many cells that
    /// going through them all would measure each segment many times over.
    all: Vec<(Vec2, Vec2)>,
}

/// Cells `[x0, y0]..=[x1, y1]`.
type CellRange = ([usize; 2], [usize; 2]);

impl SegmentGrid {
    /// Files `segments` (pixel endpoints) for a brush of `radius` pixels.
    pub(crate) fn new(segments: Vec<(Vec2, Vec2)>, radius: f32) -> Self {
        let r = radius.max(1e-3);
        let (lo, hi) = segments
            .iter()
            .fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(lo, hi), &(a, b)| {
                (lo.min(a.min(b)), hi.max(a.max(b)))
            });
        if !(lo.is_finite() && hi.is_finite()) {
            return Self {
                origin: Vec2::ZERO,
                cell: 1.0,
                size: [0, 0],
                starts: vec![0],
                filed: Vec::new(),
                all: segments,
            };
        }
        let origin = lo - r;
        let extent = hi + r - origin;
        let cell = r.max((extent.x * extent.y / MAX_CELLS).sqrt());
        let size = (extent / cell)
            .ceil()
            .max(Vec2::ONE)
            .to_array()
            .map(|n| n as usize);
        let mut grid = Self {
            origin,
            cell,
            size,
            starts: Vec::new(),
            filed: Vec::new(),
            all: Vec::new(),
        };

        // Counted first, then filed, so each cell's segments sit together
        // in one array rather than in a `Vec` per cell.
        let reach = |&(a, b): &(Vec2, Vec2)| grid.cells_in(a.min(b) - r, a.max(b) + r);
        let mut counts = vec![0usize; size[0] * size[1]];
        for range in segments.iter().filter_map(reach) {
            for c in grid.cells(range) {
                counts[c] += 1;
            }
        }
        let mut starts = Vec::with_capacity(counts.len() + 1);
        let mut total = 0;
        starts.push(0);
        for &n in &counts {
            total += n;
            starts.push(total);
        }
        // `counts` becomes each cell's next free slot.
        let cells = counts.len();
        counts.copy_from_slice(&starts[..cells]);
        let mut filed = vec![(Vec2::ZERO, Vec2::ZERO); total];
        for segment in &segments {
            for c in reach(segment)
                .into_iter()
                .flat_map(|range| grid.cells(range))
            {
                filed[counts[c]] = *segment;
                counts[c] += 1;
            }
        }
        grid.starts = starts;
        grid.filed = filed;
        grid.all = segments;
        grid
    }

    /// The distance from `p` to the stroke, exactly where it is under the
    /// radius; at least the radius otherwise (perhaps infinite).
    pub(crate) fn distance(&self, p: Vec2) -> f32 {
        let Some((cell, _)) = self.cells_in(p, p) else {
            return f32::INFINITY;
        };
        self.segments_in(cell[1] * self.size[0] + cell[0])
            .iter()
            .map(|&(a, b)| segment_distance(p, a, b))
            .fold(f32::INFINITY, f32::min)
    }

    /// The distance from the triangle `t` to the stroke (0 where they
    /// overlap), exactly where it is under the radius; at least the radius
    /// otherwise.
    pub(crate) fn triangle_distance(&self, t: [Vec2; 3]) -> f32 {
        let lo = t[0].min(t[1]).min(t[2]);
        let hi = t[0].max(t[1]).max(t[2]);
        let Some(range) = self.cells_in(lo, hi) else {
            return f32::INFINITY;
        };
        let measure = |&(a, b): &(Vec2, Vec2)| gw_core::faces::triangle_distance(t, a, b);
        // A triangle over much of the stroke: each segment once, rather
        // than once for every cell it's filed under.
        let ([x0, y0], [x1, y1]) = range;
        let filed: usize = (y0..=y1)
            .map(|y| {
                let row = y * self.size[0];
                self.starts[row + x1 + 1] - self.starts[row + x0]
            })
            .sum();
        if filed > self.all.len() {
            return self.all.iter().map(measure).fold(f32::INFINITY, f32::min);
        }
        self.cells(range)
            .flat_map(|c| self.segments_in(c))
            .map(measure)
            .fold(f32::INFINITY, f32::min)
    }

    /// The cells the box `lo`..`hi` (pixels) overlaps, clipped to the grid;
    /// `None` if it misses the grid.
    fn cells_in(&self, lo: Vec2, hi: Vec2) -> Option<CellRange> {
        let [w, h] = self.size;
        let lo = (lo - self.origin) / self.cell;
        let hi = (hi - self.origin) / self.cell;
        // (Written so a NaN misses too.)
        let inside = lo.x < w as f32 && lo.y < h as f32 && hi.x >= 0.0 && hi.y >= 0.0;
        if !inside {
            return None;
        }
        let first = |v: f32| v.max(0.0) as usize;
        let last = |v: f32, n: usize| (v as usize).min(n - 1);
        Some(([first(lo.x), first(lo.y)], [last(hi.x, w), last(hi.y, h)]))
    }

    /// The indices of the cells in `range`.
    fn cells(&self, ([x0, y0], [x1, y1]): CellRange) -> impl Iterator<Item = usize> + use<> {
        let w = self.size[0];
        (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| y * w + x))
    }

    fn segments_in(&self, cell: usize) -> &[(Vec2, Vec2)] {
        &self.filed[self.starts[cell]..self.starts[cell + 1]]
    }
}

/// The distance from `p` to the segment `a`–`b`.
pub(crate) fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let e = b - a;
    let ee = e.length_squared();
    let t = if ee > 1e-12 {
        ((p - a).dot(e) / ee).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + t * e)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator, 0..1 (tests only need spread).
    fn numbers(mut seed: u32) -> impl FnMut() -> f32 {
        move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1 << 24) as f32
        }
    }

    /// A wandering stroke of `n` points a fifth of `radius` apart, as the
    /// tool makes them, and its segments with the click at its start.
    fn stroke(n: usize, radius: f32, next: &mut impl FnMut() -> f32) -> Vec<(Vec2, Vec2)> {
        let mut p = Vec2::new(400.0, 300.0);
        let mut heading = 0.0f32;
        let mut points = vec![p];
        for _ in 1..n {
            heading += (next() - 0.5) * 1.5;
            p += Vec2::from_angle(heading) * 0.2 * radius;
            points.push(p);
        }
        let segments = points.windows(2).map(|w| (w[0], w[1]));
        std::iter::once((points[0], points[0]))
            .chain(segments)
            .collect()
    }

    #[test]
    fn grid_distances_match_measuring_every_segment() {
        let mut next = numbers(7);
        for (n, radius) in [(1, 10.0), (2, 25.0), (300, 25.0), (2000, 3.0), (500, 120.0)] {
            let segments = stroke(n, radius, &mut next);
            let grid = SegmentGrid::new(segments.clone(), radius);
            let span = 900.0;
            for _ in 0..3000 {
                let p = Vec2::new(next(), next()) * span - 50.0;
                let every = segments
                    .iter()
                    .map(|&(a, b)| segment_distance(p, a, b))
                    .fold(f32::INFINITY, f32::min);
                let d = grid.distance(p);
                if every < radius {
                    assert_eq!(d, every, "at {p} ({n} points, radius {radius})");
                } else {
                    assert!(d >= radius, "at {p}: {d} < {radius}");
                }

                // Triangles from slivers to some larger than the stroke.
                let size = next().powi(3) * 1500.0;
                let t = [
                    p,
                    p + Vec2::new(next(), next()) * size,
                    p + Vec2::new(-next(), next()) * size,
                ];
                let every = segments
                    .iter()
                    .map(|&(a, b)| gw_core::faces::triangle_distance(t, a, b))
                    .fold(f32::INFINITY, f32::min);
                let d = grid.triangle_distance(t);
                if every < radius {
                    assert_eq!(d, every, "triangle {t:?}");
                } else {
                    assert!(d >= radius, "triangle {t:?}: {d} < {radius}");
                }
            }
        }
    }

    #[test]
    fn a_far_flung_stroke_keeps_the_grid_small() {
        let segments = vec![
            (Vec2::ZERO, Vec2::new(1e6, 0.0)),
            (Vec2::new(1e6, 0.0), Vec2::new(1e6, 1e6)),
        ];
        let grid = SegmentGrid::new(segments, 2.0);
        assert!(grid.starts.len() <= 2 * MAX_CELLS as usize);
        assert_eq!(grid.distance(Vec2::new(5e5, 1.0)), 1.0);
        assert_eq!(grid.distance(Vec2::new(-1e7, 0.0)), f32::INFINITY);
    }
}
