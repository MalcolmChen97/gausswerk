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
//!
//! A stroke hands its splats over as its hits come in: sources (every
//! splat around the brush, which only feed the averages) and targets (the
//! splats the brush changes). The averages near new sources change, so
//! [`Blend::update`] works out again the values of the targets near them,
//! and keeps every target's last values for the stroke's edit.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use glam::{IVec3, Vec3};
use gw_core::SplatCloud;
use gw_core::encoding::{SH_C0, sigmoid};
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

/// What a stroke blends: sums per cell, and the splats it changes.
pub(crate) struct Blend {
    /// Cell width, world units.
    cell: f32,
    /// SH floats per splat after the base color (`SplatCloud::sh_rest_count`).
    rest: usize,
    /// Per cell: the summed opacity, then the opacity-weighted sums of the
    /// base color's three coefficients and of the rest.
    sums: CellMap<IVec3, Box<[f32]>>,
    /// `sums` blurred over the cells around each, worked out as needed;
    /// dropped where new sources change them.
    blurred: CellMap<IVec3, Box<[f32]>>,
    /// The cells whose sums changed since [`Self::update`].
    dirty: CellSet,
    /// The splats it changes (index and world position), by slot.
    targets: Vec<(u32, Vec3)>,
    /// Each slot's values: the SH coefficients its average gives it
    /// (`Self::stride` floats: the base color's three, then the rest, laid
    /// out as `SplatCloud::sh_rest`), NaN while it has none.
    values: Vec<f32>,
    /// The slots of the targets in each cell.
    slots: CellMap<IVec3, Vec<u32>>,
    /// Cells whose targets need their values worked out (again): new
    /// targets, or new sources near them.
    pending: CellSet,
    /// The blur's cell offsets and weights.
    kernel: Vec<(IVec3, f32)>,
}

impl Blend {
    /// For averages over `radius` (world units) of splats with `rest` SH
    /// floats after the base color.
    pub(crate) fn new(radius: f32, rest: usize) -> Self {
        let reach = BLUR.floor() as i32;
        let side = 2 * reach + 1;
        let kernel = (0..side * side * side)
            .map(|k| IVec3::new(k % side, (k / side) % side, k / (side * side)) - reach)
            .filter_map(|o| {
                let d2 = o.length_squared() as f32 / (BLUR * BLUR);
                (d2 < 1.0).then_some((o, (1.0 - d2) * (1.0 - d2)))
            })
            .collect();
        Self {
            cell: radius / CELLS_PER_RADIUS,
            rest,
            sums: CellMap::default(),
            blurred: CellMap::default(),
            dirty: CellSet::default(),
            targets: Vec::new(),
            values: Vec::new(),
            slots: CellMap::default(),
            pending: CellSet::default(),
            kernel,
        }
    }

    /// Floats in a cell's sums: the opacity, then a splat's values.
    fn width(&self) -> usize {
        1 + self.stride()
    }

    /// The floats per target in [`Self::values`]: the base color's three
    /// SH coefficients, then the rest.
    pub(crate) fn stride(&self) -> usize {
        3 + self.rest
    }

    fn cell_of(&self, p: Vec3) -> IVec3 {
        (p / self.cell).floor().as_ivec3()
    }

    /// Adds splats to the averages: `splats` are indices into `cloud` and
    /// their world positions.
    pub(crate) fn add_sources(&mut self, cloud: &SplatCloud, splats: &[(u32, Vec3)]) {
        let width = self.width();
        let n = self.rest;
        // Each run of splats in the same cell summed first, in parallel,
        // then added to the cell's sums once. Splats come in index order,
        // which the app keeps spatial (Morton order): runs are long.
        let runs: Vec<(Vec<IVec3>, Vec<f32>)> = splats
            .par_chunks(4096)
            .map(|chunk| {
                let (mut keys, mut sums) = (Vec::new(), Vec::new());
                for &(i, p) in chunk {
                    let key = self.cell_of(p);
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
                self.dirty.insert(key);
            }
        }
    }

    /// Adds splats the stroke changes (each once).
    pub(crate) fn add_targets(&mut self, splats: &[(u32, Vec3)]) {
        let keys: Vec<IVec3> = splats.par_iter().map(|&(_, p)| self.cell_of(p)).collect();
        let mut k = 0;
        while k < keys.len() {
            // A run in the same cell at a time.
            let key = keys[k];
            let end = keys[k..]
                .iter()
                .position(|&c| c != key)
                .map_or(keys.len(), |e| k + e);
            let first = self.targets.len() as u32;
            self.slots
                .entry(key)
                .or_default()
                .extend(first..first + (end - k) as u32);
            self.targets.extend_from_slice(&splats[k..end]);
            self.pending.insert(key);
            k = end;
        }
        self.values
            .resize(self.targets.len() * self.stride(), f32::NAN);
    }

    /// Works out the values of targets added, and again those of targets
    /// near sources added, about `budget` of them (whole cells' worth, at
    /// least one); the rest wait for the next call. Returns their slots.
    pub(crate) fn update(&mut self, budget: usize) -> Vec<u32> {
        let mut stale = CellSet::default();
        for &cell in &self.dirty {
            for &(o, _) in &self.kernel {
                stale.insert(cell + o);
            }
        }
        self.dirty.clear();
        for cell in &stale {
            self.blurred.remove(cell);
        }
        // A target reads the cells next to its own (`Self::value`).
        for &cell in &stale {
            for o in neighbours() {
                let near = cell + o;
                if self.slots.contains_key(&near) {
                    self.pending.insert(near);
                }
            }
        }
        let mut cells = Vec::new();
        let mut taken = 0;
        for &cell in &self.pending {
            if taken >= budget {
                break;
            }
            taken += self.slots[&cell].len();
            cells.push(cell);
        }
        for cell in &cells {
            self.pending.remove(cell);
        }
        // The blurred cells they read, all at once.
        let mut wanted = CellSet::default();
        for &cell in &cells {
            for o in neighbours() {
                if !self.blurred.contains_key(&(cell + o)) {
                    wanted.insert(cell + o);
                }
            }
        }
        let wanted: Vec<IVec3> = wanted.into_iter().collect();
        let blurred: Vec<_> = wanted.par_iter().map(|&cell| self.blur(cell)).collect();
        self.blurred.extend(wanted.into_iter().zip(blurred));
        // The 27 blurred cells around each cell looked up once, then its
        // targets (in chunks, for cells holding many).
        let this = &*self;
        let around: Vec<[Option<&[f32]>; 27]> = cells
            .par_iter()
            .map(|cell| {
                let mut around = [None; 27];
                for (a, o) in around.iter_mut().zip(neighbours()) {
                    *a = this.blurred.get(&(*cell + o)).map(|b| &b[..]);
                }
                around
            })
            .collect();
        let work: Vec<(usize, u32)> = cells
            .iter()
            .enumerate()
            .flat_map(|(k, cell)| this.slots[cell].iter().map(move |&slot| (k, slot)))
            .collect();
        let stride = self.stride();
        let values: Vec<Vec<f32>> = work
            .par_chunks(1024)
            .map(|chunk| {
                let mut values = vec![f32::NAN; chunk.len() * stride];
                for (&(k, slot), out) in chunk.iter().zip(values.chunks_mut(stride)) {
                    let p = this.targets[slot as usize].1;
                    this.value(cells[k], &around[k], p, out);
                }
                values
            })
            .collect();
        drop(around);
        for (&(_, slot), v) in work
            .iter()
            .zip(values.iter().flat_map(|v| v.chunks(stride)))
        {
            let at = slot as usize * stride;
            self.values[at..at + stride].copy_from_slice(v);
        }
        work.into_iter().map(|(_, slot)| slot).collect()
    }

    /// The target in `slot`: its index and world position.
    pub(crate) fn target(&self, slot: u32) -> (u32, Vec3) {
        self.targets[slot as usize]
    }

    /// Every target, by slot.
    pub(crate) fn targets(&self) -> &[(u32, Vec3)] {
        &self.targets
    }

    /// The values of the target in `slot` as [`Self::update`] last worked
    /// them out; `None` if it has nothing around it.
    pub(crate) fn values(&self, slot: u32) -> Option<&[f32]> {
        let at = slot as usize * self.stride();
        let v = &self.values[at..at + self.stride()];
        (!v[0].is_nan()).then_some(v)
    }

    /// The sums around `cell`, blurred.
    fn blur(&self, cell: IVec3) -> Box<[f32]> {
        let mut out = vec![0.0; self.width()].into_boxed_slice();
        for &(o, w) in &self.kernel {
            if let Some(sums) = self.sums.get(&(cell + o)) {
                for (a, s) in out.iter_mut().zip(sums) {
                    *a += w * s;
                }
            }
        }
        out
    }

    /// Writes the average at `p` (in `cell`) into `out`, from the blurred
    /// cells `around` it (in [`neighbours`]' order); leaves `out` as it
    /// is if there's nothing around.
    fn value(&self, cell: IVec3, around: &[Option<&[f32]>], p: Vec3, out: &mut [f32]) {
        // Between the cells whose centers are nearest: the lower corner
        // `base` is the cell itself or the one before, per axis.
        let q = p / self.cell - 0.5;
        let base = q.floor();
        let f = q - base;
        let base = base.as_ivec3() - cell + 1;
        let mut sum = [0.0; 1 + 3 + 45];
        let sum = &mut sum[..self.width()];
        for o in corners() {
            let t = Vec3::select(o.cmpeq(IVec3::ONE), f, 1.0 - f);
            let w = t.x * t.y * t.z;
            let c = (base + o).clamp(IVec3::ZERO, IVec3::splat(2));
            if let Some(b) = around[(c.x + 3 * c.y + 9 * c.z) as usize] {
                for (a, s) in sum.iter_mut().zip(b) {
                    *a += w * s;
                }
            }
        }
        if sum[0] > 1e-6 {
            for (o, s) in out.iter_mut().zip(&sum[1..]) {
                *o = s / sum[0];
            }
        }
    }
}

/// The eight corners of a cell, as offsets.
fn corners() -> impl Iterator<Item = IVec3> {
    (0..8).map(|k| IVec3::new(k & 1, (k >> 1) & 1, (k >> 2) & 1))
}

/// A cell's 27 neighbours, itself included, x fastest.
fn neighbours() -> impl Iterator<Item = IVec3> {
    (0..27).map(|k| IVec3::new(k % 3 - 1, (k / 3) % 3 - 1, k / 9 - 1))
}

/// The color SH coefficients give toward the unit direction `d` (from the
/// camera, in the splat's frame), as the renderer evaluates it: `0.5 + C0 ·
/// dc`, plus the bands up to `degree` that `rest` (laid out as
/// `SplatCloud::sh_rest`) holds.
pub(crate) fn sh_color(dc: [f32; 3], rest: &[f32], d: Vec3, degree: u32) -> Vec3 {
    let mut color = Vec3::splat(0.5) + Vec3::from(dc) * SH_C0;
    let per_channel = rest.len() / 3;
    let bands = match per_channel {
        15.. => 3,
        8.. => 2,
        3.. => 1,
        _ => 0,
    };
    let count = match degree.min(bands) {
        0 => return color,
        1 => 3,
        2 => 8,
        _ => 15,
    };
    let (x, y, z) = (d.x, d.y, d.z);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let c1 = 0.488_602_5;
    let basis = [
        -c1 * y,
        c1 * z,
        -c1 * x,
        1.092_548_4 * x * y,
        -1.092_548_4 * y * z,
        0.315_391_57 * (2.0 * zz - xx - yy),
        -1.092_548_4 * x * z,
        0.546_274_2 * (xx - yy),
        -0.590_043_6 * y * (3.0 * xx - yy),
        2.890_611_4 * x * y * z,
        -0.457_045_8 * y * (4.0 * zz - xx - yy),
        0.373_176_33 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.457_045_8 * x * (4.0 * zz - xx - yy),
        1.445_305_7 * z * (xx - yy),
        -0.590_043_6 * x * (xx - 3.0 * yy),
    ];
    for (k, b) in basis.iter().take(count).enumerate() {
        let coeff = Vec3::new(rest[k], rest[per_channel + k], rest[2 * per_channel + k]);
        color += *b * coeff;
    }
    color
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

    fn red(values: &[f32]) -> f32 {
        sh_dc_to_rgb([values[0], values[1], values[2]]).x
    }

    /// Probes at `xs` along the x axis, as targets, and their values.
    fn probe(blend: &mut Blend, xs: &[f32]) -> Vec<Option<Vec<f32>>> {
        let first = blend.targets().len() as u32;
        let points: Vec<(u32, Vec3)> = xs.iter().map(|&x| (0, Vec3::new(x, 0.0, 0.0))).collect();
        blend.add_targets(&points);
        blend.update(usize::MAX);
        (first..first + xs.len() as u32)
            .map(|slot| blend.values(slot).map(<[f32]>::to_vec))
            .collect()
    }

    #[test]
    fn a_seam_becomes_a_gradient_and_flat_color_stays() {
        let cloud = two_walls();
        let mut blend = Blend::new(0.4, 9);
        blend.add_sources(&cloud, &splats(&cloud));
        let values = probe(&mut blend, &[-0.9, -0.2, -0.05, 0.05, 0.2, 0.9]);
        let reds: Vec<f32> = values.iter().map(|v| red(v.as_ref().unwrap())).collect();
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
        assert!(probe(&mut blend, &[5.0])[0].is_none());
    }

    #[test]
    fn sources_come_in_pieces_and_the_targets_near_them_change() {
        let cloud = two_walls();
        let all = splats(&cloud);
        let (left, right): (Vec<_>, Vec<_>) = all.iter().partition(|(_, p)| p.x < 0.0);

        let mut blend = Blend::new(0.4, 9);
        blend.add_sources(&cloud, &left);
        let near_seam = (0, Vec3::new(-0.05, 0.0, 0.0));
        let far_left = (1, Vec3::new(-0.9, 0.0, 0.0));
        blend.add_targets(&[near_seam, far_left]);
        let mut updated = blend.update(usize::MAX);
        updated.sort();
        assert_eq!(updated, [0, 1]);
        assert!(blend.update(usize::MAX).is_empty());
        // The right wall comes in: only the target near it changes...
        blend.add_sources(&cloud, &right);
        assert_eq!(blend.update(usize::MAX), [0]);
        // ...to what it would be had all come in at once.
        let mut at_once = Blend::new(0.4, 9);
        at_once.add_sources(&cloud, &all);
        assert_eq!(probe(&mut at_once, &[-0.05])[0].as_deref(), blend.values(0));
    }

    #[test]
    fn sh_color_matches_the_base_color_and_its_bands() {
        let dc = rgb_to_sh_dc(Vec3::new(0.2, 0.4, 0.6));
        let none = sh_color(dc, &[], Vec3::Z, 3);
        assert!(none.abs_diff_eq(Vec3::new(0.2, 0.4, 0.6), 1e-6));
        // Band 1's third coefficient goes with -x: red only, looking along -x.
        let mut rest = vec![0.0; 45];
        rest[2] = 1.0;
        let c = sh_color(dc, &rest, -Vec3::X, 3);
        assert!((c.x - 0.2 - 0.488_602_5).abs() < 1e-5 && (c.y - 0.4).abs() < 1e-6);
        assert_eq!(sh_color(dc, &rest, -Vec3::X, 0), none);
    }
}
