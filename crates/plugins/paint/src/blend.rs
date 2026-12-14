//! Blend's averages: where a stroke blends, each splat moves toward the
//! opacity-weighted average color of the splats around it in 3D, so a leaf
//! takes on its neighbours' colors and not the wall's behind it.
//!
//! The averages come from a grid of cells a quarter of the blend radius
//! wide: each cell sums its splats' SH coefficients (base color and the
//! view-dependent rest) by opacity, each cell's sums are blurred over the
//! cells around it, and a splat takes the blurred sums of the eight cells
//! nearest its center, weighed by how near (trilinear interpolation). So
//! its average changes smoothly as it moves, and reaches about the blend
//! radius around it.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use glam::{IVec3, Vec3};
use gw_core::SplatCloud;
use gw_core::encoding::sigmoid;
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

/// Cells across the blend radius.
const CELLS_PER_RADIUS: f32 = 4.0;

/// How far a cell's sums are blurred, in cells: with the interpolation's
/// cell, a splat's average reaches about `3.5 / CELLS_PER_RADIUS` of the
/// blend radius.
const BLUR: f32 = 2.5;

/// A hasher for small integer keys (cells, screen squares): the default
/// one guards against keys chosen to collide, which none here are, at
/// several times the cost. The mixing step is rustc-hash's `FxHasher`'s
/// (Copyright The Rust Project Developers, MIT/Apache-2.0).
#[derive(Default, Clone, Copy)]
pub(crate) struct CellHasher(u64);

impl CellHasher {
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.add(u64::from(b));
        }
    }

    fn write_i32(&mut self, i: i32) {
        self.add(u64::from(i as u32));
    }

    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// A map keyed by cells (or screen squares), with [`CellHasher`].
pub(crate) type CellMap<K, V> = HashMap<K, V, BuildHasherDefault<CellHasher>>;
type CellSet = HashSet<IVec3, BuildHasherDefault<CellHasher>>;

/// The sums of a stroke's splats per cell.
pub(crate) struct Blend {
    /// Cell width, world units.
    cell: f32,
    /// SH floats per splat after the base color (`SplatCloud::sh_rest_count`).
    rest: usize,
    /// Per cell: the summed opacity, then the opacity-weighted sums of the
    /// base color's three coefficients and of the rest.
    sums: CellMap<IVec3, Box<[f32]>>,
}

impl Blend {
    /// For averages over `radius` (world units) of splats with `rest` SH
    /// floats after the base color.
    pub(crate) fn new(radius: f32, rest: usize) -> Self {
        Self {
            cell: cell_width(radius),
            rest,
            sums: CellMap::default(),
        }
    }

    /// Floats in a cell's sums: the opacity, then a splat's values.
    fn width(&self) -> usize {
        4 + self.rest
    }

    /// Adds splats to the averages: `splats` are indices into `cloud` and
    /// their world positions.
    pub(crate) fn add_sources(&mut self, cloud: &SplatCloud, splats: &[(u32, Vec3)]) {
        let width = self.width();
        let n = self.rest;
        let cell = self.cell;
        // Each run of splats in the same cell summed first, in parallel,
        // then added to the cell's sums once. Splats come in index order,
        // which the app keeps spatial (Morton order): runs are long.
        let runs: Vec<(Vec<IVec3>, Vec<f32>)> = splats
            .par_chunks(4096)
            .map(|chunk| {
                let (mut keys, mut sums) = (Vec::new(), Vec::new());
                for &(i, p) in chunk {
                    let key = cell_of(p, cell);
                    if keys.last() != Some(&key) {
                        keys.push(key);
                        sums.resize(sums.len() + width, 0.0);
                    }
                    let at = sums.len() - width;
                    let run = &mut sums[at..];
                    let i = i as usize;
                    let alpha = sigmoid(cloud.opacities[i]);
                    run[0] += alpha;
                    for (s, c) in run[1..4].iter_mut().zip(cloud.sh_dc[i]) {
                        *s += alpha * c;
                    }
                    for (s, c) in run[4..].iter_mut().zip(&cloud.sh_rest[i * n..(i + 1) * n]) {
                        *s += alpha * c;
                    }
                }
                (keys, sums)
            })
            .collect();
        for (keys, sums) in runs {
            for (key, run) in keys.into_iter().zip(sums.chunks(width)) {
                let cell = self
                    .sums
                    .entry(key)
                    .or_insert_with(|| vec![0.0; width].into_boxed_slice());
                for (s, r) in cell.iter_mut().zip(run) {
                    *s += r;
                }
            }
        }
    }

    /// The sums blurred over the cells around each, for the cells splats at
    /// `points` read.
    pub(crate) fn blurred_for(&self, points: &[Vec3]) -> Blurred {
        let kernel = kernel();
        let cell = self.cell;
        let wanted: CellSet = points
            .par_chunks(4096)
            .fold(CellSet::default, |mut wanted, chunk| {
                let mut last = None;
                for &p in chunk {
                    let base = corner_base(p, cell);
                    if last != Some(base) {
                        last = Some(base);
                        wanted.extend(corners().map(|o| base + o));
                    }
                }
                wanted
            })
            .reduce(CellSet::default, |mut a, b| {
                a.extend(b);
                a
            });
        let wanted: Vec<IVec3> = wanted.into_iter().collect();
        let width = self.width();
        let values: Vec<f32> = wanted
            .par_iter()
            .flat_map_iter(|&c| {
                let mut out = vec![0.0; width];
                for &(o, w) in &kernel {
                    if let Some(sums) = self.sums.get(&(c + o)) {
                        for (a, s) in out.iter_mut().zip(sums) {
                            *a += w * s;
                        }
                    }
                }
                out
            })
            .collect();
        Blurred::new(cell, width, &wanted, values)
    }
}

/// Blurred sums per cell, which a splat's average comes from.
pub(crate) struct Blurred {
    /// Cell width, world units.
    cell: f32,
    /// Floats per cell: the opacity, then a splat's values.
    width: usize,
    /// Where each cell's floats start in `values`.
    at: CellMap<IVec3, usize>,
    values: Vec<f32>,
}

impl Blurred {
    /// For cells `cells` of `cell` world units, whose blurred sums are
    /// `values`, `width` floats each, in the same order.
    pub(crate) fn new(cell: f32, width: usize, cells: &[IVec3], values: Vec<f32>) -> Self {
        let at = cells
            .iter()
            .enumerate()
            .map(|(k, &c)| (c, k * width))
            .collect();
        Self {
            cell,
            width,
            at,
            values,
        }
    }

    /// Floats per average: the base color's three SH coefficients, then
    /// the rest.
    pub(crate) fn stride(&self) -> usize {
        self.width - 1
    }

    /// The averages at `points`, [`Self::stride`] floats each, laid out
    /// as `SplatCloud::sh_rest`: NaN where nothing is around.
    pub(crate) fn averages(&self, points: &[Vec3]) -> Vec<f32> {
        let stride = self.stride();
        let mut out = vec![f32::NAN; points.len() * stride];
        out.par_chunks_mut(1024 * stride)
            .zip(points.par_chunks(1024))
            .for_each(|(out, points)| {
                // Points in a row often read the same cells (Morton order).
                let mut last: Option<(IVec3, [Option<&[f32]>; 8])> = None;
                for (out, &p) in out.chunks_mut(stride).zip(points) {
                    let base = corner_base(p, self.cell);
                    let around = match last {
                        Some((b, around)) if b == base => around,
                        _ => {
                            let mut around = [None; 8];
                            for (a, o) in around.iter_mut().zip(corners()) {
                                *a = self
                                    .at
                                    .get(&(base + o))
                                    .map(|&k| &self.values[k..k + self.width]);
                            }
                            last = Some((base, around));
                            around
                        }
                    };
                    self.average(p, base, &around, out);
                }
            });
        out
    }

    /// Writes the average at `p` into `out`, from the cells `around` it
    /// (the corners from `base`, in [`corners`]' order); leaves `out` as
    /// it is if there's nothing around.
    fn average(&self, p: Vec3, base: IVec3, around: &[Option<&[f32]>; 8], out: &mut [f32]) {
        let f = p / self.cell - 0.5 - base.as_vec3();
        let mut sum = [0.0; 1 + 3 + 45];
        let sum = &mut sum[..self.width];
        for (o, cell) in corners().zip(around) {
            let Some(b) = cell else { continue };
            let t = Vec3::select(o.cmpeq(IVec3::ONE), f, 1.0 - f);
            let w = t.x * t.y * t.z;
            for (a, s) in sum.iter_mut().zip(*b) {
                *a += w * s;
            }
        }
        if sum[0] > 1e-6 {
            for (o, s) in out.iter_mut().zip(&sum[1..]) {
                *o = s / sum[0];
            }
        }
    }
}

/// The cell width for averages over `radius`, world units (the
/// renderer's preview uses the same).
pub(crate) fn cell_width(radius: f32) -> f32 {
    radius / CELLS_PER_RADIUS
}

fn cell_of(p: Vec3, cell: f32) -> IVec3 {
    (p / cell).floor().as_ivec3()
}

/// The lowest of the eight cells whose centers are nearest `p`: per
/// axis, the cell `p` is in or the one before.
fn corner_base(p: Vec3, cell: f32) -> IVec3 {
    (p / cell - 0.5).floor().as_ivec3()
}

/// The blur's cell offsets and weights.
fn kernel() -> Vec<(IVec3, f32)> {
    let reach = BLUR.floor() as i32;
    let side = 2 * reach + 1;
    (0..side * side * side)
        .map(|k| IVec3::new(k % side, (k / side) % side, k / (side * side)) - reach)
        .filter_map(|o| {
            let d2 = o.length_squared() as f32 / (BLUR * BLUR);
            (d2 < 1.0).then_some((o, (1.0 - d2) * (1.0 - d2)))
        })
        .collect()
}

/// The eight corners of a cell, as offsets.
fn corners() -> impl Iterator<Item = IVec3> {
    (0..8).map(|k| IVec3::new(k & 1, (k >> 1) & 1, (k >> 2) & 1))
}

#[cfg(test)]
mod tests {
    use gw_core::encoding::{logit, rgb_to_sh_dc, sh_dc_to_rgb};

    use super::*;

    /// A cloud of a splat per point with colors `colors`, opaque, with
    /// `rest` SH floats each (all `0.1`).
    fn cloud(points: &[(Vec3, Vec3)], rest: usize) -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(points.len(), rest);
        for &(p, c) in points {
            cloud.positions.push(p.to_array());
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(logit(0.9));
            cloud.sh_dc.push(rgb_to_sh_dc(c));
            cloud.sh_rest.extend(std::iter::repeat_n(0.1, rest));
        }
        cloud
    }

    fn splats(cloud: &SplatCloud) -> Vec<(u32, Vec3)> {
        (0..cloud.len())
            .map(|i| (i as u32, Vec3::from(cloud.positions[i])))
            .collect()
    }

    /// A wall of red splats meeting a wall of blue ones along x = 0, a
    /// splat every 0.05 over 2 × 2.
    fn two_walls() -> SplatCloud {
        let mut points = Vec::new();
        for i in 0..40 {
            for j in 0..40 {
                let p = Vec3::new(i as f32 * 0.05 - 1.0, j as f32 * 0.05 - 1.0, 0.0);
                let c = if p.x < 0.0 { Vec3::X } else { Vec3::Z };
                points.push((p, c));
            }
        }
        cloud(&points, 9)
    }

    /// The averages at `xs` along the x axis, `None` where there's none.
    fn probe(blend: &Blend, xs: &[f32]) -> Vec<Option<Vec<f32>>> {
        let points: Vec<Vec3> = xs.iter().map(|&x| Vec3::new(x, 0.0, 0.0)).collect();
        let blurred = blend.blurred_for(&points);
        blurred
            .averages(&points)
            .chunks(blurred.stride())
            .map(|v| (!v[0].is_nan()).then(|| v.to_vec()))
            .collect()
    }

    #[test]
    fn a_seam_becomes_a_gradient_and_flat_color_stays() {
        let cloud = two_walls();
        let mut blend = Blend::new(0.4, 9);
        blend.add_sources(&cloud, &splats(&cloud));
        let values = probe(&blend, &[-0.9, -0.2, -0.05, 0.05, 0.2, 0.9, 5.0]);
        let red = |v: &Option<Vec<f32>>| {
            let v = v.as_ref().unwrap();
            sh_dc_to_rgb([v[0], v[1], v[2]]).x
        };
        let reds: Vec<f32> = values[..6].iter().map(red).collect();
        // Far from the seam, as it was; across it, falling from red to blue.
        assert!(
            (reds[0] - 1.0).abs() < 1e-3 && reds[5].abs() < 1e-3,
            "{reds:?}"
        );
        assert!(reds.windows(2).all(|w| w[0] >= w[1]), "{reds:?}");
        assert!(reds[2] < 0.9 && reds[3] > 0.1, "{reds:?}");
        // The rest is averaged too: all 0.1, so 0.1.
        let rest = &values[2].as_ref().unwrap()[3..];
        assert!(rest.iter().all(|r| (r - 0.1).abs() < 1e-5), "{rest:?}");
        // Nothing around: no average.
        assert!(values[6].is_none());
    }

    #[test]
    fn sources_added_in_pieces_sum_as_all_at_once() {
        let cloud = two_walls();
        let all = splats(&cloud);
        let (left, right): (Vec<_>, Vec<_>) = all.iter().partition(|(_, p)| p.x < 0.0);
        let mut pieces = Blend::new(0.4, 9);
        pieces.add_sources(&cloud, &left);
        pieces.add_sources(&cloud, &right);
        let mut at_once = Blend::new(0.4, 9);
        at_once.add_sources(&cloud, &all);
        let xs = [-0.3, -0.05, 0.1];
        let (a, b) = (probe(&pieces, &xs), probe(&at_once, &xs));
        for (a, b) in a
            .iter()
            .flatten()
            .flatten()
            .zip(b.iter().flatten().flatten())
        {
            assert!((a - b).abs() < 1e-5, "{a} vs {b}");
        }
    }
}
