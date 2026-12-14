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
//! [`Blend::take_changed`] says which targets' values to work out again.

use std::collections::{HashMap, HashSet};

use glam::{IVec3, Vec3};
use gw_core::SplatCloud;
use gw_core::encoding::{SH_C0, sigmoid};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

/// Cells across the blend radius.
pub(crate) const CELLS_PER_RADIUS: f32 = 4.0;

/// How far a cell's sums are blurred, in cells: with the interpolation's
/// cell, a splat's average reaches about `3.5 / CELLS_PER_RADIUS` of the
/// blend radius.
const BLUR: f32 = 2.5;

/// What a stroke blends: sums per cell, and the splats it changes.
pub(crate) struct Blend {
    /// Cell width, world units.
    cell: f32,
    /// SH floats per splat after the base color (`SplatCloud::sh_rest_count`).
    rest: usize,
    /// Per cell: the summed opacity, then the opacity-weighted sums of the
    /// base color's three coefficients and of the rest.
    sums: HashMap<IVec3, Box<[f32]>>,
    /// `sums` blurred over the cells around each, worked out as needed;
    /// dropped where new sources change them.
    blurred: HashMap<IVec3, Box<[f32]>>,
    /// The cells whose sums changed since [`Self::take_changed`].
    dirty: HashSet<IVec3>,
    /// The splats it changes (index and world position), by cell.
    targets: HashMap<IVec3, Vec<(u32, Vec3)>>,
    /// Targets added since [`Self::take_changed`].
    fresh: Vec<(u32, Vec3)>,
    /// The blur's cell offsets and weights.
    kernel: Vec<(IVec3, f32)>,
}

impl Blend {
    /// For averages over `radius` (world units) of splats with `rest` SH
    /// floats after the base color.
    pub(crate) fn new(radius: f32, rest: usize) -> Self {
        let reach = BLUR.floor() as i32;
        let mut kernel = Vec::new();
        for x in -reach..=reach {
            for y in -reach..=reach {
                for z in -reach..=reach {
                    let o = IVec3::new(x, y, z);
                    let d2 = o.length_squared() as f32 / (BLUR * BLUR);
                    if d2 < 1.0 {
                        kernel.push((o, (1.0 - d2) * (1.0 - d2)));
                    }
                }
            }
        }
        Self {
            cell: radius / CELLS_PER_RADIUS,
            rest,
            sums: HashMap::new(),
            blurred: HashMap::new(),
            dirty: HashSet::new(),
            targets: HashMap::new(),
            fresh: Vec::new(),
            kernel,
        }
    }

    /// Floats in a cell's sums, and in a splat's blended values after the
    /// opacity: base color and rest.
    fn width(&self) -> usize {
        1 + 3 + self.rest
    }

    fn cell_of(&self, p: Vec3) -> IVec3 {
        (p / self.cell).floor().as_ivec3()
    }

    /// Adds splats to the averages: `splats` are indices into `cloud` and
    /// their world positions.
    pub(crate) fn add_sources(&mut self, cloud: &SplatCloud, splats: &[(u32, Vec3)]) {
        let width = self.width();
        let n = self.rest;
        for &(i, p) in splats {
            let i = i as usize;
            let alpha = sigmoid(cloud.opacities[i]);
            let key = self.cell_of(p);
            let sums = self
                .sums
                .entry(key)
                .or_insert_with(|| vec![0.0; width].into_boxed_slice());
            sums[0] += alpha;
            for (s, c) in sums[1..4].iter_mut().zip(cloud.sh_dc[i]) {
                *s += alpha * c;
            }
            for (s, c) in sums[4..].iter_mut().zip(&cloud.sh_rest[i * n..(i + 1) * n]) {
                *s += alpha * c;
            }
            self.dirty.insert(key);
        }
    }

    /// Marks splats as ones the stroke changes (each once).
    pub(crate) fn add_targets(&mut self, splats: &[(u32, Vec3)]) {
        for &(i, p) in splats {
            let key = self.cell_of(p);
            self.targets.entry(key).or_default().push((i, p));
            self.fresh.push((i, p));
        }
    }

    /// The targets whose average changed since the last call: the new ones,
    /// and those near sources added since.
    pub(crate) fn take_changed(&mut self) -> Vec<(u32, Vec3)> {
        let mut stale = HashSet::new();
        for &cell in &self.dirty {
            for &(o, _) in &self.kernel {
                stale.insert(cell + o);
            }
        }
        self.dirty.clear();
        for cell in &stale {
            self.blurred.remove(cell);
        }
        // A target reads the cells next to its own (`Self::values`).
        let mut near = HashSet::new();
        for &cell in &stale {
            for o in neighbours() {
                near.insert(cell + o);
            }
        }
        let mut changed: Vec<(u32, Vec3)> = near
            .iter()
            .filter_map(|cell| self.targets.get(cell))
            .flatten()
            .copied()
            .collect();
        for (i, p) in std::mem::take(&mut self.fresh) {
            if !near.contains(&self.cell_of(p)) {
                changed.push((i, p));
            }
        }
        changed
    }

    /// Every splat the stroke changes.
    pub(crate) fn targets(&self) -> Vec<(u32, Vec3)> {
        self.targets.values().flatten().copied().collect()
    }

    /// The SH coefficients the average gives each of `splats` (world
    /// positions): its base color's three, then the rest, laid out as
    /// `SplatCloud::sh_rest` (`Self::stride` floats a splat); `None` for
    /// one with nothing around it.
    pub(crate) fn values(&mut self, splats: &[(u32, Vec3)]) -> Vec<Option<Box<[f32]>>> {
        // The blurred cells they read first, all at once.
        let mut wanted = HashSet::new();
        for &(_, p) in splats {
            let base = self.corner(p).0;
            for o in corners() {
                if !self.blurred.contains_key(&(base + o)) {
                    wanted.insert(base + o);
                }
            }
        }
        let wanted: Vec<IVec3> = wanted.into_iter().collect();
        let blurred: Vec<_> = wanted.par_iter().map(|&cell| self.blur(cell)).collect();
        self.blurred.extend(wanted.into_iter().zip(blurred));
        let this = &*self;
        splats.par_iter().map(|&(_, p)| this.value(p)).collect()
    }

    /// The SH floats per splat [`Self::values`] gives.
    pub(crate) fn stride(&self) -> usize {
        3 + self.rest
    }

    /// The lower corner cell of the eight `p` is interpolated between, and
    /// where `p` is between them (0..1 per axis).
    fn corner(&self, p: Vec3) -> (IVec3, Vec3) {
        let q = p / self.cell - 0.5;
        let base = q.floor();
        (base.as_ivec3(), q - base)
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

    /// The average at `p`, from blurred cells that are all there.
    fn value(&self, p: Vec3) -> Option<Box<[f32]>> {
        let (base, f) = self.corner(p);
        let mut sum = vec![0.0; self.width()];
        for o in corners() {
            let t = Vec3::select(o.cmpeq(IVec3::ONE), f, 1.0 - f);
            let w = t.x * t.y * t.z;
            if let Some(b) = self.blurred.get(&(base + o)) {
                for (a, s) in sum.iter_mut().zip(b) {
                    *a += w * s;
                }
            }
        }
        let weight = sum[0];
        (weight > 1e-6).then(|| sum[1..].iter().map(|s| s / weight).collect())
    }
}

/// The eight corners of a cell, as offsets.
fn corners() -> impl Iterator<Item = IVec3> {
    (0..8).map(|k| IVec3::new(k & 1, (k >> 1) & 1, (k >> 2) & 1))
}

/// A cell's 27 neighbours, itself included.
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

    #[test]
    fn a_seam_becomes_a_gradient_and_flat_color_stays() {
        let cloud = two_walls();
        let mut blend = Blend::new(0.4, 9);
        blend.add_sources(&cloud, &splats(&cloud));
        let at = |x: f32| (0, Vec3::new(x, 0.0, 0.0));
        let probes = [at(-0.9), at(-0.2), at(-0.05), at(0.05), at(0.2), at(0.9)];
        let values = blend.values(&probes);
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
        assert!(blend.values(&[at(5.0)])[0].is_none());
    }

    #[test]
    fn sources_come_in_pieces_and_the_targets_near_them_change() {
        let cloud = two_walls();
        let all = splats(&cloud);
        let (left, right): (Vec<_>, Vec<_>) = all.iter().partition(|(_, p)| p.x < 0.0);
        let near_seam = (0, Vec3::new(-0.05, 0.0, 0.0));
        let far_left = (1, Vec3::new(-0.9, 0.0, 0.0));

        let mut blend = Blend::new(0.4, 9);
        blend.add_sources(&cloud, &left);
        blend.add_targets(&[near_seam, far_left]);
        let changed = blend.take_changed();
        assert_eq!(changed.len(), 2);
        assert!(blend.take_changed().is_empty());
        // The right wall comes in: only the target near it changes...
        blend.add_sources(&cloud, &right);
        let changed = blend.take_changed();
        assert_eq!(changed.iter().map(|c| c.0).collect::<Vec<_>>(), [0]);
        // ...to what it would be had all come in at once.
        let pieces = blend.values(&changed)[0].clone().unwrap();
        let mut at_once = Blend::new(0.4, 9);
        at_once.add_sources(&cloud, &all);
        let whole = at_once.values(&[near_seam])[0].clone().unwrap();
        assert_eq!(pieces, whole);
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
