//! Decimation: fewer splats that still look like the original, by merging
//! neighbouring splats into one Gaussian each.
//!
//! Every splat is a Gaussian with a "mass": its opacity times its surface
//! area (how much it covers, averaged over view directions). Merging two
//! keeps their combined mass, mean and spread (moment matching, as in
//! Hierarchical 3D Gaussians). Once the groups are known, each merged
//! splat is fitted to what its group covers seen face on
//! ([`fit_to_coverage`]): moment matching alone leaves gaps between merged
//! splats that tile a surface.
//!
//! Which pairs merge first is decided by Runnalls' cost (2007), an upper
//! bound on how far the merged Gaussian is from the two it replaces:
//! `½ (m·ln|Σ| − mₐ·ln|Σₐ| − m_b·ln|Σ_b|)`. Overlapping, similar splats
//! cost little; ones far apart for their size, or crossing at an angle,
//! cost a lot, and heavy (large, opaque) splats more than faint ones. A
//! similar term for the spread of colors keeps color edges.
//!
//! Merging runs in rounds: every group of splats finds its cheapest
//! neighbour (by k-d tree), then the cheapest pairs merge, each group at
//! most once a round, until the budget is met.
//!
//! The result is a [`DecimateSplats`] command: each merged group keeps one
//! of its splats (overwritten with the merged one) and flags the others
//! deleted, so undo is cheap and saving drops them, like any deletion.

mod kdtree;

use glam::{Mat3, Quat, Vec2, Vec3};

use self::kdtree::{KdTree, Nearest};
use crate::meshing::parallel::{for_each_chunk, parallel, thread_count};
use crate::primitive::{logit, sigmoid};
use crate::progress::{Cancelled, Progress, Span};
use crate::transform::{MIN_SCALE, decompose_covariance};
use crate::{Command, Document, SplatCloud, SplatState, apply_filter_3d};

/// How many splats to keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Budget {
    /// This share (0..=1) of the splats decimated.
    Share(f32),
    /// At most this many splats.
    Count(usize),
}

impl Budget {
    /// The number of splats to keep out of `n` (at least one).
    pub fn target(self, n: usize) -> usize {
        let target = match self {
            Self::Share(share) => (n as f64 * f64::from(share.clamp(0.0, 1.0))).round() as usize,
            Self::Count(count) => count,
        };
        target.clamp(1.min(n), n)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecimateSettings {
    pub budget: Budget,
    /// How much color differences hold back merging, relative to shape:
    /// 0 merges by shape alone, higher keeps color edges sharper.
    pub color_detail: f32,
}

impl Default for DecimateSettings {
    fn default() -> Self {
        Self {
            budget: Budget::Share(0.5),
            color_detail: 2.0,
        }
    }
}

/// Neighbours each group looks at for a partner, per round.
const NEIGHBOURS: usize = 8;
/// At most this share of the groups merge in one round, so a round's
/// cheapest merges go first and later ones see the merged result.
const ROUND_SHARE: f32 = 0.25;
/// Covariances are widened by this share of the larger one's mean variance
/// before taking log-determinants: flat splats have (almost) no thickness,
/// which would make tiny differences in it count without bound.
const REGULARIZE: f64 = 0.01;
/// A color difference (display units, 0..1) of about this much costs as
/// much as merging two touching splats.
const COLOR_TOLERANCE: f64 = 0.05;
/// The SH degree-0 basis constant: display color = 0.5 + C0 · DC.
const SH_C0: f32 = 0.282_094_8;

/// A symmetric 3 × 3 matrix: xx, xy, xz, yy, yz, zz. Two thirds the size of
/// a `Mat3`, which adds up over millions of splats.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sym([f32; 6]);

impl Sym {
    fn from_mat3(m: Mat3) -> Self {
        Self([
            m.x_axis.x, m.y_axis.x, m.z_axis.x, m.y_axis.y, m.z_axis.y, m.z_axis.z,
        ])
    }

    fn to_mat3(self) -> Mat3 {
        let [xx, xy, xz, yy, yz, zz] = self.0;
        Mat3::from_cols(
            Vec3::new(xx, xy, xz),
            Vec3::new(xy, yy, yz),
            Vec3::new(xz, yz, zz),
        )
    }

    fn trace(self) -> f32 {
        self.0[0] + self.0[3] + self.0[5]
    }

    /// `a · wa + b · wb + d dᵀ · wd`.
    fn blend(a: Self, wa: f32, b: Self, wb: f32, d: Vec3, wd: f32) -> Self {
        let outer = [
            d.x * d.x,
            d.x * d.y,
            d.x * d.z,
            d.y * d.y,
            d.y * d.z,
            d.z * d.z,
        ];
        Self(std::array::from_fn(|k| {
            a.0[k] * wa + b.0[k] * wb + outer[k] * wd
        }))
    }

    /// `ln det(self + eps2 · I)`, in f64.
    fn log_det(self, eps2: f64) -> f64 {
        let [xx, xy, xz, yy, yz, zz] = self.0.map(f64::from);
        let (xx, yy, zz) = (xx + eps2, yy + eps2, zz + eps2);
        let det = xx * (yy * zz - yz * yz) - xy * (xy * zz - xz * yz) + xz * (xy * yz - yy * xz);
        det.max(1e-300).ln()
    }
}

/// One splat, or a group of merged splats, as a single Gaussian in its
/// layer's local space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Blob {
    mean: Vec3,
    cov: Sym,
    /// Opacity × surface area, summed over the group (times the layer's
    /// scale², so groups in scaled layers compare fairly).
    mass: f32,
    /// SH DC color, mass-weighted mean.
    dc: Vec3,
    /// Mass-weighted variance of the display color (summed over channels).
    color_var: f32,
    layer: u16,
}

/// What a splat's blob doesn't keep: its own opacity (for fitting merged
/// splats to their group's coverage) and mass (for averaging SH).
#[derive(Clone, Copy, Debug, Default)]
struct Own {
    alpha: f32,
    mass: f32,
}

impl Blob {
    /// Splat `i` of `doc`.
    fn of_splat(doc: &Document, i: usize, layer_scale2: &[f32]) -> (Self, Own) {
        let splats = &doc.splats;
        let [w, x, y, z] = splats.rotations[i];
        let r = Mat3::from_quat(Quat::from_xyzw(x, y, z, w).normalize());
        // As rendered: the Mip-Splatting 3D filter widens and dims splats.
        let filter = splats.filter_3d.as_ref().map_or(0.0, |f| f[i]);
        let (s, dim) = apply_filter_3d(splats.scales[i], filter);
        let s = s.max(Vec3::splat(MIN_SCALE));
        let rs = r * Mat3::from_diagonal(s);
        let alpha = (sigmoid(splats.opacities[i]) * dim).clamp(1e-6, 0.999);
        let area = surface(s);
        let mass = (alpha * area).max(1e-30);
        let layer = doc.layer_of[i];
        let blob = Self {
            mean: splats.positions[i].into(),
            cov: Sym::from_mat3(rs * rs.transpose()),
            mass: mass * layer_scale2[layer as usize],
            dc: splats.sh_dc[i].into(),
            color_var: 0.0,
            layer,
        };
        (blob, Own { alpha, mass })
    }

    /// The Gaussian with both groups' mass, mean and covariance.
    fn merge(&self, other: &Self) -> Self {
        let mass = self.mass + other.mass;
        let (wa, wb) = (self.mass / mass, other.mass / mass);
        let d = other.mean - self.mean;
        let dc = other.dc - self.dc;
        Self {
            mean: self.mean + d * wb,
            cov: Sym::blend(self.cov, wa, other.cov, wb, d, wa * wb),
            mass,
            dc: self.dc + dc * wb,
            color_var: self.color_var * wa
                + other.color_var * wb
                + (dc * SH_C0).length_squared() * wa * wb,
            layer: self.layer,
        }
    }

    /// Runnalls' cost of merging the two (see the module docs), plus the
    /// same for their colors times `color_weight`.
    fn merge_cost(&self, other: &Self, color_weight: f64) -> f32 {
        let merged = self.merge(other);
        let (ma, mb, m) = (
            f64::from(self.mass),
            f64::from(other.mass),
            f64::from(merged.mass),
        );
        let spread = f64::from(self.cov.trace().max(other.cov.trace())) / 3.0;
        let eps2 = (REGULARIZE * spread).max(1e-30);
        let shape = m * merged.cov.log_det(eps2)
            - ma * self.cov.log_det(eps2)
            - mb * other.cov.log_det(eps2);
        let t2 = COLOR_TOLERANCE * COLOR_TOLERANCE;
        let color_ln = |v: f32| (t2 + f64::from(v)).ln();
        let color = m * color_ln(merged.color_var)
            - ma * color_ln(self.color_var)
            - mb * color_ln(other.color_var);
        (0.5 * (shape + color_weight * color)).max(0.0) as f32
    }
}

/// The surface area of an ellipsoid with semi-axes `s`, up to a constant
/// factor (exact for spheres and flat discs). Its mean projected area over
/// all view directions is proportional to this (Cauchy).
fn surface(s: Vec3) -> f32 {
    s.x * s.y + s.x * s.z + s.y * s.z
}

/// The splats to decimate, gathered from the document (so the work can run
/// on another thread).
pub struct DecimateSource {
    /// Document indices.
    indices: Vec<u32>,
    blobs: Vec<Blob>,
    own: Vec<Own>,
    /// The splats are the selection (not all visible ones).
    pub from_selection: bool,
}

impl DecimateSource {
    /// The selected splats, or with no selection all visible, unlocked ones.
    /// `None` if there are none.
    pub fn gather(doc: &Document) -> Option<Self> {
        let selected = doc.selected_indices();
        let from_selection = !selected.is_empty();
        let indices = if from_selection {
            selected
        } else {
            // Selectable = not hidden, locked or deleted, in a shown layer.
            (0..doc.state.len() as u32)
                .filter(|&i| doc.is_selectable(i as usize))
                .collect()
        };
        if indices.is_empty() {
            return None;
        }
        let layer_scale2: Vec<f32> = (0..doc.layers.len())
            .map(|l| {
                let det = Mat3::from_mat4(doc.layer_matrix(l)).determinant().abs();
                det.cbrt().powi(2).max(1e-12)
            })
            .collect();
        let mut gathered = vec![(Blob::default(), Own::default()); indices.len()];
        // Can't fail: nothing cancels this progress.
        let _ = for_each_chunk(
            &mut gathered,
            Progress::default().span(0.0, 1.0),
            |first, out| {
                for (k, o) in out.iter_mut().enumerate() {
                    *o = Blob::of_splat(doc, indices[first + k] as usize, &layer_scale2);
                }
            },
        );
        let (blobs, own) = gathered.into_iter().unzip();
        Some(Self {
            indices,
            blobs,
            own,
            from_selection,
        })
    }

    /// Number of splats gathered.
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Merges splats until `settings.budget` is met (or nothing is left to
    /// merge: splats only merge within their layer), reporting to
    /// `progress`. The command applies the result.
    pub fn decimate(
        &self,
        settings: &DecimateSettings,
        progress: &Progress,
    ) -> Result<DecimateSplats, Cancelled> {
        let n = self.blobs.len();
        let target = settings.budget.target(n);
        let color_weight = f64::from(settings.color_detail.max(0.0));
        let mut blobs = self.blobs.clone();
        // Each splat's group, as a union-find forest: merging j into i sets
        // `parent[j] = i`, and blobs[i] becomes the merged group.
        let mut parent: Vec<u32> = (0..n as u32).collect();
        let mut active = parent.clone();
        let mut used = vec![false; n];
        let threads = thread_count();
        // Progress by the share of the merges done.
        let done = |left: usize| (n - left) as f32 / (n - target) as f32 * 0.95;
        while active.len() > target {
            let excess = active.len() - target;
            let limit = excess.min(((active.len() as f32 * ROUND_SHARE) as usize).max(1));
            let round = progress.span(done(active.len()), done(active.len() - limit));
            round.check()?;

            // Each group's cheapest neighbour in its layer.
            active.sort_by_key(|&i| blobs[i as usize].layer);
            let mut best = vec![(f32::INFINITY, u32::MAX); active.len()];
            let mut start = 0;
            while start < active.len() {
                let layer = blobs[active[start] as usize].layer;
                let len = active[start..]
                    .iter()
                    .position(|&i| blobs[i as usize].layer != layer)
                    .unwrap_or(active.len() - start);
                let run = &active[start..start + len];
                let points = run.iter().map(|&i| (blobs[i as usize].mean, i)).collect();
                let tree = KdTree::new(points, threads);
                let blobs = &blobs;
                for_each_chunk(
                    &mut best[start..start + len],
                    round.span(0.0, 0.8),
                    |first, out| {
                        for (k, o) in out.iter_mut().enumerate() {
                            let i = run[first + k];
                            let a = &blobs[i as usize];
                            let mut nearest = Nearest::<NEIGHBOURS>::default();
                            tree.nearest(a.mean, i, &mut nearest);
                            for j in nearest.ids() {
                                let cost = a.merge_cost(&blobs[j as usize], color_weight);
                                if cost < o.0 {
                                    *o = (cost, j);
                                }
                            }
                        }
                    },
                )?;
                start += len;
            }

            // The cheapest pairs merge, each group at most once.
            let mut pairs: Vec<(f32, u32, u32)> = active
                .iter()
                .zip(&best)
                .filter(|(_, b)| b.1 != u32::MAX)
                .map(|(&i, &(cost, j))| (cost, i, j))
                .collect();
            pairs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut merges = 0;
            for (_, i, j) in pairs {
                if merges == limit {
                    break;
                }
                let (i, j) = (i as usize, j as usize);
                if used[i] || used[j] {
                    continue;
                }
                used[i] = true;
                used[j] = true;
                blobs[i] = blobs[i].merge(&blobs[j]);
                parent[j] = i as u32;
                merges += 1;
            }
            for &i in &active {
                used[i as usize] = false;
            }
            if merges == 0 {
                break;
            }
            active.retain(|&i| parent[i as usize] == i);
        }
        progress.set(0.95)?;
        let kept = active.len();
        self.command(&blobs, &mut parent, kept, progress.span(0.95, 1.0))
    }

    /// The command that replaces each merged group by one splat.
    fn command(
        &self,
        blobs: &[Blob],
        parent: &mut [u32],
        kept: usize,
        progress: Span,
    ) -> Result<DecimateSplats, Cancelled> {
        let n = blobs.len();
        let mut count = vec![0u32; n];
        for k in 0..n {
            count[root(parent, k as u32) as usize] += 1;
        }
        // Every splat now points straight at its group's root.
        let reps: Vec<u32> = (0..n as u32)
            .filter(|&r| parent[r as usize] == r && count[r as usize] > 1)
            .collect();
        let mut slot = vec![u32::MAX; n];
        let mut offsets = Vec::with_capacity(reps.len() + 1);
        offsets.push(0u32);
        for (s, &r) in reps.iter().enumerate() {
            slot[r as usize] = s as u32;
            offsets.push(offsets[s] + count[r as usize]);
        }
        // Members (by source index) grouped by slot, the kept splat first.
        let total = *offsets.last().unwrap() as usize;
        let mut members = vec![0u32; total];
        let mut fill: Vec<u32> = offsets[..reps.len()].iter().map(|&o| o + 1).collect();
        for (k, &r) in parent.iter().enumerate() {
            let r = r as usize;
            let s = slot[r];
            if s == u32::MAX {
                continue;
            }
            let at = if k == r {
                offsets[s as usize]
            } else {
                let at = fill[s as usize];
                fill[s as usize] += 1;
                at
            } as usize;
            members[at] = k as u32;
        }

        let mut fitted = vec![Fitted::default(); reps.len()];
        for_each_chunk(&mut fitted, progress, |first, out| {
            for (k, o) in out.iter_mut().enumerate() {
                let s = first + k;
                let group = &members[offsets[s] as usize..offsets[s + 1] as usize];
                *o = fit_to_coverage(&blobs[reps[s] as usize], group, &self.blobs, &self.own);
            }
        })?;
        let mut merged = SplatCloud::with_capacity(reps.len(), 0);
        for (f, &r) in fitted.iter().zip(&reps) {
            let q = f.rotation;
            merged.positions.push(f.mean.into());
            merged.scales.push(f.scale.ln().into());
            merged.rotations.push([q.w, q.x, q.y, q.z]);
            merged.opacities.push(logit(f.alpha));
            merged.sh_dc.push(blobs[r as usize].dc.into());
        }
        Ok(DecimateSplats {
            reps: reps.iter().map(|&r| self.indices[r as usize]).collect(),
            merged,
            weights: members.iter().map(|&k| self.own[k as usize].mass).collect(),
            members: members.iter().map(|&k| self.indices[k as usize]).collect(),
            offsets,
            before: None,
            decimated: n,
            kept,
        })
    }
}

/// Samples per side of the grid a merged splat is fitted on.
const FIT_SAMPLES: usize = 13;
/// The grid reaches this many standard deviations of the moment-matched
/// splat out from its center.
const FIT_EXTENT: f32 = 3.6;
/// Merged splats are made at most this opaque, and wider instead.
const MAX_ALPHA: f32 = 0.99;

/// A merged splat's shape and opacity.
#[derive(Clone, Copy, Debug, Default)]
struct Fitted {
    mean: Vec3,
    rotation: Quat,
    scale: Vec3,
    alpha: f32,
}

/// Fits a splat to what the `group` of splats covers, seen face on to
/// `merged` (their moment-matched blob).
///
/// Moment matching alone gives splats tiling a surface too small a
/// footprint: a Gaussian is peaked where the patch they cover is flat, so
/// at the same spread only its middle is opaque, and gaps open between
/// merged splats. Instead, the members' footprints are composited
/// (`1 − ∏(1 − αᵢ Gᵢ)`, so stacked layers don't count twice) on a grid in
/// the merged splat's plane, and the splat takes that coverage's total
/// and spread, made wider where it would need to be more than opaque.
fn fit_to_coverage(merged: &Blob, group: &[u32], originals: &[Blob], own: &[Own]) -> Fitted {
    let (rotation, s) = decompose_covariance(merged.cov.to_mat3());
    let m = Mat3::from_quat(rotation);
    // The plane through the two widest axes.
    let mut axes = [(s.x, m.x_axis), (s.y, m.y_axis), (s.z, m.z_axis)];
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [(s1, e1), (s2, e2), (thickness, normal)] = axes;
    let half = Vec2::new(s1, s2).max(Vec2::splat(MIN_SCALE)) * FIT_EXTENT;
    let step = half * (2.0 / (FIT_SAMPLES - 1) as f32);
    // Members are widened by half a sample (like a pixel filter) so small
    // ones fall on the grid, and dimmed to keep their total.
    let widen = step * step * 0.25;

    let mut clear = [1.0f32; FIT_SAMPLES * FIT_SAMPLES];
    for &k in group {
        let (b, alpha) = (&originals[k as usize], own[k as usize].alpha);
        let d = b.mean - merged.mean;
        let c = Vec2::new(d.dot(e1), d.dot(e2)) + half;
        let cov = b.cov.to_mat3();
        let (a11, a12, a22) = (e1.dot(cov * e1), e1.dot(cov * e2), e2.dot(cov * e2));
        let (b11, b22) = (a11 + widen.x, a22 + widen.y);
        let det = b11 * b22 - a12 * a12;
        let alpha = alpha * ((a11 * a22 - a12 * a12).max(0.0) / det).sqrt();
        let (i11, i12, i22) = (b22 / det, -a12 / det, b11 / det);
        // Samples within 6 σ (where it blocks more than e^-18).
        let reach = Vec2::new(b11, b22).sqrt() * 6.0;
        let lo = ((c - reach) / step).ceil().max(Vec2::ZERO);
        let hi = ((c + reach) / step)
            .floor()
            .min(Vec2::splat((FIT_SAMPLES - 1) as f32));
        for v in lo.y as usize..=hi.y as usize {
            for u in lo.x as usize..=hi.x as usize {
                let p = Vec2::new(u as f32, v as f32) * step - c;
                let q = i11 * p.x * p.x + 2.0 * i12 * p.x * p.y + i22 * p.y * p.y;
                clear[v * FIT_SAMPLES + u] *= 1.0 - alpha * (-0.5 * q).exp();
            }
        }
    }

    // Total, center and spread of the coverage.
    let (mut total, mut sum, mut sum_sq) = (0.0f32, Vec2::ZERO, [0.0f32; 3]);
    for (k, t) in clear.iter().enumerate() {
        let f = 1.0 - t;
        let p = Vec2::new((k % FIT_SAMPLES) as f32, (k / FIT_SAMPLES) as f32) * step - half;
        total += f;
        sum += p * f;
        sum_sq[0] += p.x * p.x * f;
        sum_sq[1] += p.x * p.y * f;
        sum_sq[2] += p.y * p.y * f;
    }
    let area = total * step.x * step.y;
    let fallback = || {
        // Nothing to see from this side: keep the moment-matched shape.
        let alpha = (area / (std::f32::consts::TAU * s1 * s2).max(1e-30)).clamp(1e-4, MAX_ALPHA);
        Fitted {
            mean: merged.mean,
            rotation,
            scale: s.max(Vec3::splat(MIN_SCALE)),
            alpha,
        }
    };
    if total <= 1e-6 {
        return fallback();
    }
    let mean = sum / total;
    let mut c = [
        sum_sq[0] / total - mean.x * mean.x,
        sum_sq[1] / total - mean.x * mean.y,
        sum_sq[2] / total - mean.y * mean.y,
    ];
    let det = c[0] * c[2] - c[1] * c[1];
    if det <= 0.0 {
        return fallback();
    }
    // A Gaussian with peak α and covariance C covers 2π √det C · α.
    let mut alpha = area / (std::f32::consts::TAU * det.sqrt());
    if alpha > MAX_ALPHA {
        // Widen until it covers as much at the most opacity allowed.
        let grow = alpha / MAX_ALPHA;
        c = c.map(|x| x * grow);
        alpha = MAX_ALPHA;
    }
    let cov = Mat3::from_cols(e1, e2, normal)
        * Mat3::from_cols(
            Vec3::new(c[0], c[1], 0.0),
            Vec3::new(c[1], c[2], 0.0),
            Vec3::new(0.0, 0.0, thickness * thickness),
        )
        * Mat3::from_cols(e1, e2, normal).transpose();
    let (rotation, scale) = decompose_covariance(cov);
    Fitted {
        mean: merged.mean + e1 * mean.x + e2 * mean.y,
        rotation,
        scale: scale.max(Vec3::splat(MIN_SCALE)),
        alpha: alpha.max(1e-4),
    }
}

/// The root of `i`'s tree, pointing every splat on the way straight at it.
fn root(parent: &mut [u32], i: u32) -> u32 {
    let mut r = i;
    while parent[r as usize] != r {
        r = parent[r as usize];
    }
    let mut k = i;
    while parent[k as usize] != r {
        let next = parent[k as usize];
        parent[k as usize] = r;
        k = next;
    }
    r
}

/// Replaces groups of splats by one merged splat each, as one undoable
/// edit: each group's first splat is overwritten, the others are deleted.
pub struct DecimateSplats {
    /// The splat kept per group (document indices).
    reps: Vec<u32>,
    /// Their new data. The view-dependent SH colors are averaged from the
    /// document when first applied (the job doesn't copy them).
    merged: SplatCloud,
    /// Each group's splats, the kept one first: `offsets[s]..offsets[s + 1]`.
    members: Vec<u32>,
    /// Their masses, for averaging SH.
    weights: Vec<f32>,
    offsets: Vec<u32>,
    /// The kept splats' data from before, while the edit is applied.
    before: Option<SplatCloud>,
    decimated: usize,
    kept: usize,
}

impl DecimateSplats {
    /// The number of splats decimated.
    pub fn decimated(&self) -> usize {
        self.decimated
    }

    /// The number of splats they became.
    pub fn kept(&self) -> usize {
        self.kept
    }

    /// The splats each group merges, kept one first.
    fn groups(&self) -> impl Iterator<Item = &[u32]> {
        self.offsets
            .windows(2)
            .map(|w| &self.members[w[0] as usize..w[1] as usize])
    }

    /// Averages the groups' view-dependent SH coefficients into `merged`.
    fn average_sh_rest(&mut self, splats: &SplatCloud) {
        let n = splats.sh_rest_count;
        let mut rest = vec![0f32; self.reps.len() * n];
        if n > 0 {
            const SLOTS: usize = 1024;
            let mut chunks: Vec<(usize, &mut [f32])> =
                rest.chunks_mut(SLOTS * n).enumerate().collect();
            let (members, weights, offsets) = (&self.members, &self.weights, &self.offsets);
            let _ = parallel(&mut chunks, |(chunk, out)| {
                for (k, dst) in out.chunks_mut(n).enumerate() {
                    let s = *chunk * SLOTS + k;
                    let range = offsets[s] as usize..offsets[s + 1] as usize;
                    let total: f32 = weights[range.clone()].iter().sum();
                    for (&i, &w) in members[range.clone()].iter().zip(&weights[range]) {
                        let i = i as usize;
                        let src = &splats.sh_rest[i * n..(i + 1) * n];
                        for (d, s) in dst.iter_mut().zip(src) {
                            *d += s * (w / total);
                        }
                    }
                }
                Ok(())
            });
        }
        self.merged.sh_rest = rest;
        self.merged.sh_rest_count = n;
        // The merged shape already includes the filter.
        self.merged.filter_3d = splats
            .filter_3d
            .as_ref()
            .map(|_| vec![0.0; self.reps.len()]);
    }
}

impl Command for DecimateSplats {
    fn name(&self) -> &str {
        "Decimate"
    }

    fn apply(&mut self, doc: &mut Document) {
        let n = doc.splats.sh_rest_count;
        if self.merged.sh_rest_count != n || self.merged.sh_rest.len() != self.reps.len() * n {
            self.average_sh_rest(&doc.splats);
        }
        self.before = Some(doc.splats.subset(&self.reps));
        doc.splats.set_subset(&self.reps, &self.merged);
        doc.dirty.splats.mark_indices(&self.reps);
        for group in self.groups() {
            for &i in &group[1..] {
                doc.state[i as usize].set(SplatState::DELETED, true);
            }
        }
        doc.dirty.state.mark_indices(&self.members);
    }

    fn revert(&mut self, doc: &mut Document) {
        let Some(before) = self.before.take() else {
            return;
        };
        doc.splats.set_subset(&self.reps, &before);
        doc.dirty.splats.mark_indices(&self.reps);
        // The splats decimated weren't deleted before (deleted ones aren't
        // selectable, so never gathered).
        for group in self.groups() {
            for &i in &group[1..] {
                doc.state[i as usize].set(SplatState::DELETED, false);
            }
        }
        doc.dirty.state.mark_indices(&self.members);
    }
}

#[cfg(test)]
mod tests;
