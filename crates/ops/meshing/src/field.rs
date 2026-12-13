//! The opacity field on a grid: where it lies, laying splats onto it,
//! carving out empty space and blurring.

use std::borrow::Cow;
use std::ops::Range;

use glam::{Mat3, Vec3};
use gw_core::cells::AROUND;
use gw_core::parallel::for_each_slab;
use gw_core::progress::{Cancelled, Progress, Span};

use super::{Blob, Cells};

/// A splat's reach is cut off at this many cells from its center, so huge
/// blurry splats don't take long.
const MAX_REACH: f32 = 24.0;

/// Splats are widened by this many cells (standard deviation) so thin ones
/// still reach a sample.
const WIDEN: f32 = 0.5;

/// Lattices have at most this many cells along their longest side.
pub(super) const MAX_SIDE: usize = 16384;

impl Blob {
    /// The covariance with `widen` added in every direction (as a standard
    /// deviation).
    pub(super) fn widened(&self, widen: f32) -> Mat3 {
        let eps = widen * widen;
        let [xx, xy, xz, yy, yz, zz] = self.cov;
        Mat3::from_cols(
            Vec3::new(xx + eps, xy, xz),
            Vec3::new(xy, yy + eps, yz),
            Vec3::new(xz, yz, zz + eps),
        )
    }

    /// Squared Mahalanobis distance beyond which α·G < 1/255.
    pub(super) fn q_max(&self) -> f32 {
        2.0 * (255.0 * self.alpha).max(1.0).ln()
    }

    /// Half the size of the box around the blob where it counts, on a grid
    /// of `cell`.
    pub(super) fn reach(&self, cell: f32) -> Vec3 {
        let cov = self.widened(WIDEN * cell);
        // The box around the ellipsoid dᵀΣ⁻¹d = q has half sides √(q Σₐₐ).
        (Vec3::new(cov.x_axis.x, cov.y_axis.y, cov.z_axis.z) * self.q_max())
            .map(f32::sqrt)
            .min(Vec3::splat(MAX_REACH * cell))
    }
}

/// Grid samples `cell` apart. A grid is part (a tile) of a global lattice,
/// whose outermost layer of samples is padding no splat touches, so the
/// flood fill can start there and the surface never runs off the lattice.
#[derive(Clone, Copy, Debug)]
pub(super) struct Grid {
    /// Samples per axis in this grid.
    pub n: [usize; 3],
    /// Position of this grid's sample (0, 0, 0).
    pub origin: Vec3,
    pub cell: f32,
    /// Lattice index of this grid's sample (0, 0, 0).
    pub offset: [usize; 3],
    /// Samples per axis in the whole lattice.
    pub global: [usize; 3],
}

impl Grid {
    /// A lattice over the blobs `ids` (blockers too) with cells as `cells`
    /// asks for, counted along the meshed blobs, but at least 8 along those
    /// and at most [`MAX_SIDE`] along the lattice's longest side. Outliers
    /// are left out, but not what's attached to the rest (see
    /// [`bulk_bounds`]). `None` if no blob is meshed.
    ///
    /// The lattice covers the blockers as well, not only the meshed blobs
    /// and a margin: where its edge cut through a closed blocker, the flood
    /// fill would get inside, and the meshed part's inside would become a
    /// surface.
    pub(crate) fn lattice(blobs: &[Blob], ids: &[u32], cells: Cells) -> Option<Self> {
        let meshed: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|&i| blobs[i as usize].meshed)
            .collect();
        if meshed.is_empty() {
            return None;
        }
        let longest_of = |(lo, hi): (Vec3, Vec3)| (hi - lo).max(Vec3::splat(1e-6)).max_element();
        let (lo, hi) = bulk_bounds(blobs, ids);
        let longest = longest_of((lo, hi));
        let meshed_longest = if meshed.len() == ids.len() {
            longest
        } else {
            longest_of(bulk_bounds(blobs, &meshed))
        };
        let cell = match cells {
            Cells::Count(n) => meshed_longest / n as f32,
            Cells::Size(size) => size,
        }
        .min(meshed_longest / 8.0)
        .max(longest / MAX_SIDE as f32);
        // Room for splats sticking out of the bounds and for the blur.
        let margin = Vec3::splat(0.02 * longest + 3.0 * cell);
        // Samples on multiples of the cell size from the world's origin, so
        // parts meshed one by one with the same cell size share them.
        let origin = ((lo - margin) / cell).floor() * cell;
        let n = ((hi + margin - origin) / cell)
            .ceil()
            .to_array()
            .map(|c| c as usize + 1);
        Some(Self {
            n,
            origin,
            cell,
            offset: [0; 3],
            global: n,
        })
    }

    /// A lattice over the same space with `factor` times larger cells (for
    /// a lattice, not a tile).
    pub(crate) fn coarse(&self, factor: usize) -> Self {
        let n = self.global.map(|g| (g - 1).div_ceil(factor) + 1);
        Self {
            n,
            origin: self.origin,
            cell: self.cell * factor as f32,
            offset: [0; 3],
            global: n,
        }
    }

    /// The tile of this lattice with lattice samples `lo..hi` per axis.
    pub(crate) fn tile(&self, lo: [usize; 3], hi: [usize; 3]) -> Self {
        let lo: [usize; 3] = std::array::from_fn(|a| lo[a].min(self.global[a] - 1));
        let hi: [usize; 3] = std::array::from_fn(|a| hi[a].clamp(lo[a] + 1, self.global[a]));
        Self {
            n: std::array::from_fn(|a| hi[a] - lo[a]),
            origin: self.origin + Vec3::from(lo.map(|v| v as f32)) * self.cell,
            cell: self.cell,
            offset: lo,
            global: self.global,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.n.iter().product()
    }

    /// Samples per z plane.
    pub(crate) fn plane(&self) -> usize {
        self.n[0] * self.n[1]
    }

    pub(crate) fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (z * self.n[1] + y) * self.n[0] + x
    }

    /// The indices of sample `(x, y, z)` and those next to it (3 × 3 × 3,
    /// fewer at the grid's edges), z slowest.
    pub(crate) fn around(&self, x: usize, y: usize, z: usize) -> impl Iterator<Item = usize> + '_ {
        let span = |c: usize, n: usize| c.saturating_sub(1)..(c + 2).min(n);
        let [nx, ny, nz] = self.n;
        span(z, nz).flat_map(move |dz| {
            span(y, ny).flat_map(move |dy| span(x, nx).map(move |dx| self.index(dx, dy, dz)))
        })
    }

    pub(crate) fn point(&self, x: usize, y: usize, z: usize) -> Vec3 {
        self.origin + Vec3::new(x as f32, y as f32, z as f32) * self.cell
    }

    /// The lattice index of local sample `p`.
    pub(crate) fn global_of(&self, p: [usize; 3]) -> [usize; 3] {
        std::array::from_fn(|a| p[a] + self.offset[a])
    }

    /// Whether local sample `p` is in the lattice's padding layer.
    pub(crate) fn is_pad(&self, p: [usize; 3]) -> bool {
        let g = self.global_of(p);
        (0..3).any(|a| g[a] == 0 || g[a] == self.global[a] - 1)
    }

    /// Local samples along `axis`, outside the padding, whose coordinate
    /// lies in `lo..=hi`.
    pub(crate) fn samples(&self, axis: usize, lo: f32, hi: f32) -> Range<usize> {
        let o = self.origin[axis];
        let first = (1.0 - self.offset[axis] as f32).max(0.0);
        let last = (self.global[axis] as f32 - 2.0 - self.offset[axis] as f32)
            .min(self.n[axis] as f32 - 1.0);
        let first = ((lo - o) / self.cell).ceil().max(first);
        let last = ((hi - o) / self.cell).floor().min(last);
        if first > last {
            return 0..0;
        }
        first as usize..last as usize + 1
    }
}

/// The bounds of the bulk of the blobs' centers, without far-out floaters
/// but with everything attached to the bulk.
///
/// The bulk is the box between the 0.5th and 99.5th percentiles per axis.
/// Percentiles alone would cut off thin parts sticking out, like a chimney
/// on a selected house: it holds only a sliver of the splats. So the box is
/// then grown over the dense coarse cells connected to the dense cells
/// inside it. Floaters and haze are too sparse to count as dense.
fn bulk_bounds(blobs: &[Blob], ids: &[u32]) -> (Vec3, Vec3) {
    let n = ids.len();
    let center = |i: &u32| blobs[*i as usize].center;
    let (mut lo, mut hi, mut min, mut max) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
    let mut values: Vec<f32> = Vec::with_capacity(n);
    for axis in 0..3 {
        values.clear();
        values.extend(ids.iter().map(|i| center(i)[axis]));
        let mut pick = |k: usize| *values.select_nth_unstable_by(k, f32::total_cmp).1;
        min[axis] = pick(0);
        max[axis] = pick(n - 1);
        (lo[axis], hi[axis]) = if n < 200 {
            (min[axis], max[axis])
        } else {
            (pick(n / 200), pick(n - 1 - n / 200))
        };
    }
    if n < 200 {
        return (lo, hi);
    }

    // Count centers on a coarse grid reaching half the bulk's extent
    // beyond it on each side.
    let extent = (hi - lo).max(Vec3::splat(1e-6));
    let start = (lo - extent * 0.5).max(min);
    let end = (hi + extent * 0.5).min(max);
    // Splats mostly lie on surfaces, so a grid of c cells per side has
    // surface cells holding about n / c² splats: aim for about 16, so the
    // count says something.
    let cells = ((n as f32 / 16.0).sqrt()).clamp(16.0, 128.0);
    let size = ((end - start).max_element() / cells).max(1e-6);
    let dims = ((end - start) / size)
        .floor()
        .to_array()
        .map(|d| d as usize + 1);
    let cell_of = |p: Vec3| -> [usize; 3] {
        std::array::from_fn(|a| (((p[a] - start[a]) / size).max(0.0) as usize).min(dims[a] - 1))
    };
    let index = |c: [usize; 3]| (c[2] * dims[1] + c[1]) * dims[0] + c[0];
    let mut counts = vec![0u32; dims.iter().product()];
    for i in ids {
        let p = center(i);
        if p.cmpge(start).all() && p.cmple(end).all() {
            counts[index(cell_of(p))] += 1;
        }
    }

    // Dense: at least a tenth of the typical count of the bulk's cells.
    let (b_lo, b_hi) = (cell_of(lo), cell_of(hi));
    let in_bulk = |c: [usize; 3]| (0..3).all(|a| (b_lo[a]..=b_hi[a]).contains(&c[a]));
    let mut bulk: Vec<u32> = Vec::new();
    for z in b_lo[2]..=b_hi[2] {
        for y in b_lo[1]..=b_hi[1] {
            for x in b_lo[0]..=b_hi[0] {
                let k = counts[index([x, y, z])];
                if k > 0 {
                    bulk.push(k);
                }
            }
        }
    }
    let typical = if bulk.is_empty() {
        0
    } else {
        let mid = bulk.len() / 2;
        *bulk.select_nth_unstable(mid).1
    };
    let dense = (typical / 10).max(2);

    // Flood fill over dense cells (26-connected) from those in the bulk.
    let mut reached = vec![false; counts.len()];
    let mut stack: Vec<[usize; 3]> = Vec::new();
    for z in 0..dims[2] {
        for y in 0..dims[1] {
            for x in 0..dims[0] {
                let c = [x, y, z];
                if in_bulk(c) && counts[index(c)] >= dense {
                    reached[index(c)] = true;
                    stack.push(c);
                }
            }
        }
    }
    let (mut r_lo, mut r_hi) = (lo, hi);
    while let Some(c) = stack.pop() {
        let corner = start + Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) * size;
        r_lo = r_lo.min(corner);
        r_hi = r_hi.max(corner + Vec3::splat(size));
        for d in AROUND {
            let q = [0, 1, 2].map(|a| c[a] as i64 + i64::from(d[a]));
            if (0..3).any(|a| q[a] < 0 || q[a] >= dims[a] as i64) {
                continue;
            }
            let q = q.map(|v| v as usize);
            let k = index(q);
            if !reached[k] && counts[k] >= dense {
                reached[k] = true;
                stack.push(q);
            }
        }
    }
    (r_lo.max(min), r_hi.min(max))
}

/// The opacity field on `grid`: `1 − ∏(1 − αᵢ Gᵢ)` per sample, over the
/// blobs `ids`.
pub(super) fn density(
    grid: &Grid,
    blobs: &[Blob],
    ids: &[u32],
    progress: Span,
) -> Result<Vec<f32>, Cancelled> {
    // Sums of −ln(1 − αG) first: sums are easier to accumulate than products.
    let mut field = vec![0.0f32; grid.len()];
    let plane = grid.plane();
    let widen = WIDEN * grid.cell;
    for_each_slab(&mut field, plane, progress, |z0, slab| {
        let z1 = z0 + slab.len() / plane;
        for (k, &i) in ids.iter().enumerate() {
            if k % 65536 == 0 {
                progress.check()?;
            }
            let b = &blobs[i as usize];
            let half = b.reach(grid.cell);
            let zs = grid.samples(2, b.center.z - half.z, b.center.z + half.z);
            let zs = zs.start.max(z0)..zs.end.min(z1);
            if zs.is_empty() {
                continue;
            }
            let ys = grid.samples(1, b.center.y - half.y, b.center.y + half.y);
            let inv = b.widened(widen).inverse();
            let (xx, xy, xz) = (inv.x_axis.x, inv.y_axis.x, inv.z_axis.x);
            let (yy, yz, zz) = (inv.y_axis.y, inv.z_axis.y, inv.z_axis.z);
            let q_max = b.q_max();
            for z in zs {
                let dz = grid.origin.z + z as f32 * grid.cell - b.center.z;
                for y in ys.clone() {
                    let dy = grid.origin.y + y as f32 * grid.cell - b.center.y;
                    // Along a row, q(dx) = xx·dx² + 2·bq·dx + cq: solve for
                    // the stretch where q < q_max and visit only that.
                    let bq = xy * dy + xz * dz;
                    let cq = yy * dy * dy + 2.0 * yz * dy * dz + zz * dz * dz;
                    let disc = bq * bq - xx * (cq - q_max);
                    if disc <= 0.0 {
                        continue;
                    }
                    let s = disc.sqrt();
                    let x_lo = b.center.x + ((-bq - s) / xx).max(-half.x);
                    let x_hi = b.center.x + ((-bq + s) / xx).min(half.x);
                    let row = ((z - z0) * grid.n[1] + y) * grid.n[0];
                    for x in grid.samples(0, x_lo, x_hi) {
                        let dx = grid.origin.x + x as f32 * grid.cell - b.center.x;
                        let q = xx * dx * dx + 2.0 * bq * dx + cq;
                        let v = (b.alpha * (-0.5 * q).exp()).min(0.99);
                        slab[row + x] -= (-v).ln_1p();
                    }
                }
            }
        }
        for v in slab.iter_mut() {
            *v = 1.0 - (-*v).exp();
        }
        Ok(())
    })?;
    Ok(field)
}

/// Where [`empty_space`] found empty space, per sample of its lattice.
pub(super) struct EmptySamples {
    /// Reached by the flood fill, grown back into the samples next to
    /// surfaces that the gap closing kept it from (but not through gaps).
    pub reached: Vec<bool>,
    /// Deep in empty space: reached by the flood fill itself, and so are
    /// all its neighbours.
    pub deep: Vec<bool>,
    /// Per sample, how much nearer it is to enclosed space than to reached
    /// space, in samples (see [`enclosure`]); `None` if nothing is enclosed.
    pub enclosed: Option<Vec<i8>>,
}

/// How far [`enclosure`] measures, in samples.
const ENCLOSURE_REACH: i8 = 4;

/// Per sample, how much nearer enclosed space is than `reached` space (in
/// samples, up to [`ENCLOSURE_REACH`] each), so a wall between them has 0
/// along its middle, positive on the enclosed side. `None` if nothing is
/// enclosed.
///
/// Enclosed space is what the flood fill didn't reach, in pieces with room
/// for the flood somewhere (an open sample): a room behind a window's gaps,
/// not the gap closing's band along a surface, as between a railing's bars.
/// The coarse pass decides it for the tiles, which mustn't flood into the
/// positive side (`fill_inside`): each tile floods its own fine samples and
/// would pass gaps the coarse one closed, so only those near such a gap
/// would carve out their part of a room, and an inner shell would stop at
/// tile borders. Blocking just the enclosed samples isn't enough: coarse
/// walls are thicker than fine ones, so a tile's flood would come in
/// through a gap and run along the inside of the walls, under coarse wall
/// samples.
fn enclosure(reached: &[bool], solid: &[bool], blocked: &[bool], n: [usize; 3]) -> Option<Vec<i8>> {
    let not_inside: Vec<bool> = (0..solid.len()).map(|i| reached[i] || solid[i]).collect();
    let open: Vec<u32> = (0..solid.len())
        .filter(|&i| !not_inside[i] && !blocked[i])
        .map(|i| i as u32)
        .collect();
    if open.is_empty() {
        return None;
    }
    let enclosed = flood(&not_inside, n, open);
    // Distances by growing each side a sample at a time.
    let distance = |from: &[bool]| {
        let mut d = vec![ENCLOSURE_REACH + 1; from.len()];
        let mut cur = from.to_vec();
        for k in 0..=ENCLOSURE_REACH {
            if k > 0 {
                cur = dilate(&cur, n, 1);
            }
            for (d, &c) in d.iter_mut().zip(&cur) {
                if c && *d > k {
                    *d = k;
                }
            }
        }
        d
    };
    let to_enclosed = distance(&enclosed);
    let to_reached = distance(reached);
    Some(
        to_reached
            .iter()
            .zip(&to_enclosed)
            .map(|(r, e)| r - e)
            .collect(),
    )
}

/// Where empty space is on a whole lattice: flood-filled from `seed` (or
/// from the padding with `None`) through samples less opaque than `level`,
/// not passing gaps narrower than about `2 × close_gaps` samples. What's
/// enclosed is found the same way with `close_openings` (at least
/// `close_gaps`), so openings into a room can count as closed without the
/// flood keeping out of narrow gaps elsewhere (between a railing's bars).
/// Also returns whether `seed` was outside the lattice, so the padding was
/// used.
///
/// The flood doesn't enter `unseen` samples (space no view saw), but they
/// aren't solid: the gap closing doesn't grow them, and they count as
/// enclosed, so the tiles fill them (`fill_inside`).
pub(super) fn empty_space(
    field: &[f32],
    grid: &Grid,
    level: f32,
    close_gaps: usize,
    close_openings: usize,
    seed: Option<Vec3>,
    unseen: Option<&[bool]>,
) -> (EmptySamples, bool) {
    let solid: Vec<bool> = field.iter().map(|&v| v >= level).collect();
    let carved = Carved::new(&solid, grid, close_gaps, seed, unseen);
    // Deep: not next to anything unreached.
    let shallow = dilate(
        &carved.flooded.iter().map(|r| !r).collect::<Vec<_>>(),
        grid.n,
        1,
    );
    let deep = shallow.iter().map(|s| !s).collect();
    let reached = carved.grown_back(&either(&solid, unseen), grid.n, close_gaps);
    let enclosed = (close_openings > close_gaps)
        .then(|| {
            enclosed_by(
                &solid,
                unseen,
                grid,
                close_openings,
                seed,
                carved.point_outside,
            )
        })
        .flatten()
        .unwrap_or_else(|| enclosure(&reached, &solid, &carved.blocked, grid.n));
    (
        EmptySamples {
            reached,
            deep,
            enclosed,
        },
        carved.point_outside,
    )
}

/// [`enclosure`] with gaps up to about `2 × r` samples closed, on `grid`
/// grown by `r` empty samples each way: the flood must start further than
/// `r` from the splats, or growing back from it crosses walls (the lattice's
/// own padding is only a sample from its edge). `None` if a seed `grid` has
/// (`point_outside` false) isn't in open space at that gap closing: a
/// camera nearer a wall than that would flood from the padding, and its own
/// room would count as enclosed.
fn enclosed_by(
    solid: &[bool],
    unseen: Option<&[bool]>,
    grid: &Grid,
    r: usize,
    seed: Option<Vec3>,
    point_outside: bool,
) -> Option<Option<Vec<i8>>> {
    let n = grid.n.map(|n| n + 2 * r);
    let big = Grid {
        n,
        origin: grid.origin - Vec3::splat(r as f32 * grid.cell),
        cell: grid.cell,
        offset: [0; 3],
        global: n,
    };
    let inner = |x: usize, y: usize, z: usize| big.index(x + r, y + r, z + r);
    let widen = |mask: &[bool]| {
        let mut wide = vec![false; n.iter().product()];
        for z in 0..grid.n[2] {
            for y in 0..grid.n[1] {
                for x in 0..grid.n[0] {
                    wide[inner(x, y, z)] = mask[grid.index(x, y, z)];
                }
            }
        }
        wide
    };
    let wide = widen(solid);
    let wide_unseen = unseen.map(widen);
    let carved = Carved::new(&wide, &big, r, seed, wide_unseen.as_deref());
    if carved.point_outside != point_outside {
        return None;
    }
    let reached = carved.grown_back(&either(&wide, wide_unseen.as_deref()), n, r);
    let Some(enclosed) = enclosure(&reached, &wide, &carved.blocked, n) else {
        return Some(None);
    };
    let mut out = vec![0; solid.len()];
    for z in 0..grid.n[2] {
        for y in 0..grid.n[1] {
            for x in 0..grid.n[0] {
                out[grid.index(x, y, z)] = enclosed[inner(x, y, z)];
            }
        }
    }
    Some(Some(out))
}

/// One flood fill of [`empty_space`], with its gap closing.
struct Carved {
    /// Dilated solid samples, without the padding.
    blocked: Vec<bool>,
    /// What the flood reached.
    flooded: Vec<bool>,
    point_outside: bool,
}

impl Carved {
    fn new(
        solid: &[bool],
        grid: &Grid,
        close_gaps: usize,
        seed: Option<Vec3>,
        unseen: Option<&[bool]>,
    ) -> Self {
        let mut blocked = dilate(solid, grid.n, close_gaps);
        // The flood starts in the padding, which mustn't be blocked.
        for_each_pad(grid, |i| blocked[i] = false);
        // What the flood doesn't enter. `blocked` itself stays the solid's:
        // `enclosure` seeds the enclosed side from what isn't, which unseen
        // space must be. (`Cow` holds either a borrowed or an owned slice,
        // so the common case without views copies nothing.)
        let walls: Cow<[bool]> = match unseen {
            Some(unseen) => Cow::Owned(either(&blocked, Some(unseen))),
            None => Cow::Borrowed(&blocked),
        };
        let mut stack: Vec<u32> = Vec::new();
        let mut point_outside = false;
        match seed.map(|p| nearest_open(grid, &walls, p, close_gaps + 2)) {
            Some(Some(i)) => stack.push(i as u32),
            Some(None) => {
                point_outside = true;
                for_each_pad(grid, |i| stack.push(i as u32));
            }
            None => for_each_pad(grid, |i| stack.push(i as u32)),
        }
        let flooded = flood(&walls, grid.n, stack);
        drop(walls);
        Self {
            blocked,
            flooded,
            point_outside,
        }
    }

    /// As `fill_inside` does on the fine lattice: what the flood reached,
    /// grown back no further than the gap closing took, so not through the
    /// gaps it closed, nor into `keep_out` (the solid, and unseen space).
    fn grown_back(&self, keep_out: &[bool], n: [usize; 3], close_gaps: usize) -> Vec<bool> {
        let mut reached = dilate(&self.flooded, n, close_gaps);
        for (r, s) in reached.iter_mut().zip(keep_out) {
            *r &= !s;
        }
        reached
    }
}

/// `mask`, or `also` where there is one.
fn either(mask: &[bool], also: Option<&[bool]>) -> Vec<bool> {
    match also {
        Some(also) => mask.iter().zip(also).map(|(a, b)| *a || *b).collect(),
        None => mask.to_vec(),
    }
}

/// Fills everything inside on a tile: samples not more opaque than `level`
/// that a flood fill from the `seed` samples doesn't reach, without passing
/// gaps narrower than about `2 × close_gaps` samples, become fully opaque.
/// `seed` is also told whether the sample is on the tile's border. The
/// flood doesn't enter samples `closed` says are closed. Returns the samples
/// it filled.
pub(super) fn fill_inside(
    field: &mut [f32],
    grid: &Grid,
    level: f32,
    close_gaps: usize,
    seed: impl Fn([usize; 3], bool) -> bool + Sync,
    closed: impl Fn([usize; 3]) -> bool + Sync,
) -> Vec<bool> {
    let solid: Vec<bool> = field.iter().map(|&v| v >= level).collect();
    let mut blocked = dilate(&solid, grid.n, close_gaps);
    for_each_pad(grid, |i| blocked[i] = false);
    let [nx, ny, nz] = grid.n;
    let plane = grid.plane();
    // Per sample: blocked (1), a seed (2) or neither (0). `closed` and
    // `seed` read the coarse pass for every sample, most of the work here,
    // so they run in slabs on every thread.
    let mut state = vec![0u8; field.len()];
    let _ = for_each_slab(
        &mut state,
        plane,
        Progress::default().span(0.0, 1.0),
        |z0, slab| {
            for (k, s) in slab.iter_mut().enumerate() {
                let i = z0 * plane + k;
                let (x, y, z) = (i % nx, i / nx % ny, i / plane);
                let border =
                    x == 0 || y == 0 || z == 0 || x == nx - 1 || y == ny - 1 || z == nz - 1;
                *s = if blocked[i] || closed([x, y, z]) {
                    1
                } else {
                    u8::from(seed([x, y, z], border)) * 2
                };
            }
            Ok(())
        },
    );
    let blocked: Vec<bool> = state.iter().map(|&s| s == 1).collect();
    let stack: Vec<u32> = (0..state.len())
        .filter(|&i| state[i] == 2)
        .map(|i| i as u32)
        .collect();
    drop(state);
    let reached = flood(&blocked, grid.n, stack);
    drop(blocked);
    // Grow empty space back into the samples the gap closing took from it,
    // but no further than that, so it doesn't leak through the gaps.
    let empty = dilate(&reached, grid.n, close_gaps);
    let mut filled = vec![false; field.len()];
    for (i, v) in field.iter_mut().enumerate() {
        if !empty[i] && !solid[i] {
            *v = 1.0;
            filled[i] = true;
        }
    }
    filled
}

/// The samples a flood fill from `stack` reaches through samples that
/// aren't `blocked` (6-connected).
fn flood(blocked: &[bool], n: [usize; 3], mut stack: Vec<u32>) -> Vec<bool> {
    let mut reached = vec![false; blocked.len()];
    for &i in &stack {
        reached[i as usize] = true;
    }
    let [nx, ny, nz] = n;
    while let Some(i) = stack.pop() {
        let i = i as usize;
        let (x, y, z) = (i % nx, i / nx % ny, i / (nx * ny));
        let mut visit = |j: usize| {
            if !reached[j] && !blocked[j] {
                reached[j] = true;
                stack.push(j as u32);
            }
        };
        if x > 0 {
            visit(i - 1);
        }
        if x + 1 < nx {
            visit(i + 1);
        }
        if y > 0 {
            visit(i - nx);
        }
        if y + 1 < ny {
            visit(i + nx);
        }
        if z > 0 {
            visit(i - nx * ny);
        }
        if z + 1 < nz {
            visit(i + nx * ny);
        }
    }
    reached
}

/// The sample closest to `p` that isn't blocked, searching up to `reach`
/// samples away; `None` if `p` is outside the grid or no open sample is near.
fn nearest_open(grid: &Grid, blocked: &[bool], p: Vec3, reach: usize) -> Option<usize> {
    let c = ((p - grid.origin) / grid.cell).round();
    let n = grid.n.map(|n| n as f32);
    if (0..3).any(|a| c[a] < 1.0 || c[a] > n[a] - 2.0) {
        return None;
    }
    let c = c.to_array().map(|v| v as i64);
    let mut best: Option<(i64, usize)> = None;
    let r = reach as i64;
    for dz in -r..=r {
        for dy in -r..=r {
            for dx in -r..=r {
                let q = [c[0] + dx, c[1] + dy, c[2] + dz];
                if (0..3).any(|a| q[a] < 0 || q[a] >= grid.n[a] as i64) {
                    continue;
                }
                let i = grid.index(q[0] as usize, q[1] as usize, q[2] as usize);
                let d = dx * dx + dy * dy + dz * dz;
                if !blocked[i] && best.is_none_or(|(b, _)| d < b) {
                    best = Some((d, i));
                }
            }
        }
    }
    best.map(|(_, i)| i)
}

/// Calls `f` with the index of every sample of `grid` in the lattice's padding.
pub(super) fn for_each_pad(grid: &Grid, mut f: impl FnMut(usize)) {
    let [nx, ny, nz] = grid.n;
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                if grid.is_pad([x, y, z]) {
                    f(grid.index(x, y, z));
                }
            }
        }
    }
}

/// `mask` (on a grid of `n` samples) grown by `r` samples along each axis
/// (a cube), one axis at a time.
pub(super) fn dilate(mask: &[bool], n: [usize; 3], r: usize) -> Vec<bool> {
    let mut cur = mask.to_vec();
    if r == 0 {
        return cur;
    }
    let [nx, ny, _] = n;
    let plane = nx * ny;
    let mut out = vec![false; cur.len()];
    // Nothing here is cancelled or shown: it's quick next to the rest.
    let progress = Progress::default();
    for axis in 0..3 {
        let stride = [1, nx, plane][axis];
        let len = n[axis];
        let src: &[bool] = &cur;
        let _ = for_each_slab(&mut out, plane, progress.span(0.0, 1.0), |z0, slab| {
            for (k, v) in slab.iter_mut().enumerate() {
                let i = z0 * plane + k;
                let t = [i % nx, i / nx % ny, i / plane][axis];
                let (first, last) = (t.saturating_sub(r), (t + r).min(len - 1));
                *v = (first..=last).any(|s| src[i - t * stride + s * stride]);
            }
            Ok(())
        });
        std::mem::swap(&mut cur, &mut out);
    }
    cur
}

/// Samples a blur of `sigma` reads on each side.
pub(super) fn blur_radius(sigma: f32) -> usize {
    if sigma < 0.25 {
        0
    } else {
        (2.5 * sigma).ceil() as usize
    }
}

/// Gaussian blur of the field, `sigma` in cells, one axis at a time.
pub(super) fn blur(
    field: &mut Vec<f32>,
    grid: &Grid,
    sigma: f32,
    progress: Span,
) -> Result<(), Cancelled> {
    let radius = blur_radius(sigma) as i64;
    if radius == 0 {
        return Ok(());
    }
    let mut kernel: Vec<f32> = (-radius..=radius)
        .map(|k| (-0.5 * (k as f32 / sigma).powi(2)).exp())
        .collect();
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|w| *w /= sum);

    let [nx, ny, _] = grid.n;
    let plane = grid.plane();
    let mut out = vec![0.0f32; field.len()];
    for axis in 0..3 {
        let src: &[f32] = field;
        let stride = [1, nx, plane][axis] as i64;
        let len = grid.n[axis] as i64;
        let span = progress.span(axis as f32 / 3.0, (axis + 1) as f32 / 3.0);
        for_each_slab(&mut out, plane, span, |z0, slab| {
            for (k, v) in slab.iter_mut().enumerate() {
                let i = z0 * plane + k;
                let p = [i % nx, i / nx % ny, i / plane];
                let t = p[axis] as i64;
                let mut acc = 0.0;
                for (w, o) in kernel.iter().zip(-radius..=radius) {
                    let s = (t + o).clamp(0, len - 1);
                    acc += w * src[(i as i64 + (s - t) * stride) as usize];
                }
                *v = acc;
            }
            Ok(())
        })?;
        std::mem::swap(field, &mut out);
    }
    Ok(())
}
