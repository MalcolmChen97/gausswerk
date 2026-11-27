//! Decimation: fewer splats that still look like the original, by merging
//! neighbouring splats into one Gaussian each.
//!
//! Every splat is a Gaussian with a "mass": its opacity times its surface
//! area (how much it covers, averaged over view directions). Merging two
//! keeps their combined mass, mean and spread (moment matching, as in
//! Hierarchical 3D Gaussians). Once the groups are known, each merged
//! splat is fitted to what its group covers seen face on
//! ([`fit_to_coverage`]): moment matching alone leaves gaps between merged
//! splats that tile a surface. Then all merged splats are refined together
//! ([`fit::refine`]) so that, composited with their neighbours, they cover
//! what the originals did: fitted one by one, overlapping splats leave the
//! surface thinner between their centers (polka dots).
//!
//! Which pairs merge first is decided by how much detail a merge loses,
//! so that flat, even areas end up with few large splats and detail keeps
//! many small ones. Two terms, each counted per splat merged:
//!
//! - Color: how far the splats' colors are from the merged one's, squared
//!   and summed (Ward's increase in the within-group error,
//!   `wₐ·w_b / (wₐ + w_b) · |cₐ − c_b|²`). Merging two groups of the same
//!   color costs nothing for color, however large they are.
//! - Blur: how much larger the merged splat is than the ones it replaces,
//!   as `w·ln S − wₐ·ln Sₐ − w_b·ln S_b` for surface areas `S`. Stacked
//!   splats cost nothing to merge, neighbours a little, and ones far apart
//!   for their size, or crossing at an angle (a thick merged splat), more.
//!
//! A splat's errors count by its weight `w`: its opacity times its area to
//! the power [`AREA_POWER`]. Counting by area alone (what a far view sees)
//! would make small splats cheap to merge, and a trained scene is made of
//! small splats where it has detail; counting splats alone would make
//! large ones cheap. Both terms grow as fast as the splats' weights, so
//! large and small splats are judged alike for what they lose.
//!
//! Merging runs in rounds: every group of splats finds its cheapest
//! neighbour (by k-d tree), then the cheapest pairs merge, each group at
//! most once a round, until the budget is met.
//!
//! The result is a [`DecimateSplats`] command: each merged group keeps one
//! of its splats (overwritten with the merged one) and flags the others
//! deleted, so undo is cheap and saving drops them, like any deletion.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod fit;
mod refine;

use glam::{Mat3, Quat, Vec3};

use self::fit::{Frame, Gaussian, Kept, fit_to_coverage, refine};
pub use self::refine::{Layout, Originals, RefineLayer};
use gw_core::kdtree::{KdTree, Nearest};
use rayon::prelude::*;

use gw_core::parallel::for_each_chunk;
use gw_core::primitive::{logit, sigmoid};
use gw_core::progress::{Cancelled, Progress, Span};
use gw_core::transform::{MIN_SCALE, decompose_covariance};
use gw_core::{Command, Document, SplatCloud, SplatState, apply_filter_3d};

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
/// The color term's weight per unit of `color_detail`, the blur term's
/// being 1: at the default color detail (2), a color difference of about
/// 0.3 (display RGB distance) costs as much as merging two touching splats.
/// Lower, decimated scenes lose color detail; higher, shapes: both lose
/// PSNR (`real_splats_decimate`).
const COLOR_WEIGHT: f64 = 6.7;
/// The power of its area that a splat's weight grows with: see the module
/// docs. 0.4 does better than counting splats or area, by PSNR in views
/// from close to the scene and from far.
const AREA_POWER: f32 = 0.4;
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

    /// The eigenvalues, largest first (in f64: the smallest of a flat
    /// splat's is many orders of magnitude below the others).
    fn eigenvalues(self) -> [f64; 3] {
        let [xx, xy, xz, yy, yz, zz] = self.0.map(f64::from);
        let off = xy * xy + xz * xz + yz * yz;
        let q = (xx + yy + zz) / 3.0;
        let (dx, dy, dz) = (xx - q, yy - q, zz - q);
        let p2 = dx * dx + dy * dy + dz * dz + 2.0 * off;
        if p2 <= 1e-30 * q * q {
            return [q; 3];
        }
        // The trigonometric solution of the characteristic cubic.
        let p = (p2 / 6.0).sqrt();
        let det = dx * (dy * dz - yz * yz) - xy * (xy * dz - yz * xz) + xz * (xy * yz - dy * xz);
        let r = (det / (2.0 * p * p * p)).clamp(-1.0, 1.0);
        let phi = r.acos() / 3.0;
        let largest = q + 2.0 * p * phi.cos();
        let smallest = q + 2.0 * p * (phi + 2.0 * std::f64::consts::FRAC_PI_3).cos();
        [largest, 3.0 * q - largest - smallest, smallest]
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
    /// How much the group's errors count (see the module docs), summed.
    weight: f32,
    /// The log of the group's surface area.
    log_area: f32,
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
    /// Splat `i` of `splats`, in `layer`, whose transform scales areas by
    /// `scale2`.
    fn of_splat(splats: &SplatCloud, i: usize, layer: u16, scale2: f32) -> (Self, Own) {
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
        let weight = alpha * (area * scale2).powf(AREA_POWER);
        let blob = Self {
            mean: splats.positions[i].into(),
            cov: Sym::from_mat3(rs * rs.transpose()),
            mass: mass * scale2,
            dc: splats.sh_dc[i].into(),
            weight,
            log_area: area.ln(),
            layer,
        };
        (blob, Own { alpha, mass })
    }

    /// The Gaussian with both groups' mass, mean and covariance.
    fn merge(&self, other: &Self) -> Self {
        let mass = self.mass + other.mass;
        let (wa, wb) = (self.mass / mass, other.mass / mass);
        let d = other.mean - self.mean;
        let cov = Sym::blend(self.cov, wa, other.cov, wb, d, wa * wb);
        let weight = self.weight + other.weight;
        let s = cov.eigenvalues().map(|l| l.max(0.0).sqrt());
        let area = s[0] * s[1] + s[0] * s[2] + s[1] * s[2];
        Self {
            mean: self.mean + d * wb,
            cov,
            mass,
            dc: self.dc + (other.dc - self.dc) * wb,
            weight,
            log_area: area.max(1e-300).ln() as f32,
            layer: self.layer,
        }
    }

    /// The cost of merging the two (see the module docs), with the color
    /// term weighted by `color_weight`.
    fn merge_cost(&self, other: &Self, color_weight: f64) -> f32 {
        let merged = self.merge(other);
        let (wa, wb) = (f64::from(self.weight), f64::from(other.weight));
        let dc = ((self.dc - other.dc) * SH_C0).as_dvec3();
        let color = wa * wb / (wa + wb) * dc.length_squared();
        // `w·ln S − wₐ·ln Sₐ − w_b·ln S_b`, without its large terms.
        let grown = |b: &Self| f64::from(merged.log_area - b.log_area);
        let blur = wa * grown(self) + wb * grown(other);
        (color_weight * color + blur.max(0.0)) as f32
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
            (0..doc.states().len() as u32)
                .filter(|&i| doc.is_selectable(i as usize))
                .collect()
        };
        if indices.is_empty() {
            return None;
        }
        let layer_scale2: Vec<f32> = (0..doc.layers().len())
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
                    let i = indices[first + k] as usize;
                    let layer = doc.layer_of()[i];
                    *o = Blob::of_splat(doc.splats(), i, layer, layer_scale2[layer as usize]);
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

    /// All splats of `cloud`, as one layer (not yet in a document).
    pub fn of_cloud(cloud: &SplatCloud) -> Self {
        let mut gathered = vec![(Blob::default(), Own::default()); cloud.len()];
        // Can't fail: nothing cancels this progress.
        let _ = for_each_chunk(
            &mut gathered,
            Progress::default().span(0.0, 1.0),
            |first, out| {
                for (k, o) in out.iter_mut().enumerate() {
                    *o = Blob::of_splat(cloud, first + k, 0, 1.0);
                }
            },
        );
        let (blobs, own) = gathered.into_iter().unzip();
        Self {
            indices: (0..cloud.len() as u32).collect(),
            blobs,
            own,
            from_selection: false,
        }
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
        self.decimate_in(settings, progress.span(0.0, 1.0))
    }

    /// [`Self::decimate`], reporting to part of a larger job's progress.
    pub fn decimate_in(
        &self,
        settings: &DecimateSettings,
        progress: Span<'_>,
    ) -> Result<DecimateSplats, Cancelled> {
        let n = self.blobs.len();
        let target = settings.budget.target(n);
        let color_weight = COLOR_WEIGHT * f64::from(settings.color_detail.max(0.0));
        let mut blobs = self.blobs.clone();
        // Each splat's group, as a union-find forest: merging j into i sets
        // `parent[j] = i`, and blobs[i] becomes the merged group.
        let mut parent: Vec<u32> = (0..n as u32).collect();
        let mut active = parent.clone();
        // Progress by the share of the merges done.
        let done = |left: usize| (n - left) as f32 / (n - target) as f32 * 0.6;
        while active.len() > target {
            let excess = active.len() - target;
            let limit = excess.min(((active.len() as f32 * ROUND_SHARE) as usize).max(1));
            let round = progress.span(done(active.len()), done(active.len() - limit));
            round.check()?;

            active.sort_by_key(|&i| blobs[i as usize].layer);
            let best = cheapest_neighbours(&blobs, &active, color_weight, round.span(0.0, 0.8))?;
            let merges = merge_cheapest(&mut blobs, &mut parent, &active, &best, limit);
            if merges == 0 {
                break;
            }
            active.retain(|&i| parent[i as usize] == i);
        }
        progress.set(0.6)?;
        let kept = active.len();
        self.command(&blobs, &mut parent, kept, progress.span(0.6, 1.0))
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

        let frames: Vec<Frame> = reps
            .iter()
            .map(|&r| Frame::of(&blobs[r as usize]))
            .collect();
        let mut fitted = vec![Gaussian::default(); reps.len()];
        for_each_chunk(&mut fitted, progress.span(0.0, 0.1), |first, out| {
            for (k, o) in out.iter_mut().enumerate() {
                let s = first + k;
                let group = &members[offsets[s] as usize..offsets[s + 1] as usize];
                let merged = &blobs[reps[s] as usize];
                *o = fit_to_coverage(&frames[s], merged, group, &self.blobs, &self.own);
            }
        })?;
        // Splats in no group stay as they are, but their merged neighbours
        // fit around them.
        let lone: Vec<u32> = (0..n as u32)
            .filter(|&r| parent[r as usize] == r && count[r as usize] == 1)
            .collect();
        let colors: Vec<Vec3> = reps.iter().map(|&r| blobs[r as usize].dc).collect();
        let kept_splats = Kept {
            frames: &frames,
            members: &members,
            offsets: &offsets,
            lone: &lone,
            originals: &self.blobs,
            own: &self.own,
            colors: &colors,
        };
        refine(&kept_splats, &mut fitted, progress.span(0.1, 1.0))?;
        let mut merged = SplatCloud::with_capacity(reps.len(), 0);
        for (g, &r) in fitted.iter().zip(&reps) {
            let (q, scale) = decompose_covariance(g.cov.to_mat3());
            merged.positions.push(g.mean.into());
            merged
                .scales
                .push(scale.max(Vec3::splat(MIN_SCALE)).ln().into());
            merged.rotations.push([q.w, q.x, q.y, q.z]);
            merged.opacities.push(logit(g.alpha.max(1e-4)));
            merged.sh_dc.push(blobs[r as usize].dc.into());
        }
        Ok(DecimateSplats {
            reps: reps.iter().map(|&r| self.indices[r as usize]).collect(),
            merged,
            weights: members.iter().map(|&k| self.own[k as usize].mass).collect(),
            members: members.iter().map(|&k| self.indices[k as usize]).collect(),
            offsets,
            dropped: Vec::new(),
            before: None,
            decimated: n,
            kept,
        })
    }
}

/// Each group of `active` (sorted by layer)'s cheapest neighbour in its
/// layer to merge with, and the cost: `(f32::INFINITY, u32::MAX)` for none.
fn cheapest_neighbours(
    blobs: &[Blob],
    active: &[u32],
    color_weight: f64,
    progress: Span,
) -> Result<Vec<(f32, u32)>, Cancelled> {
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
        let tree = KdTree::new(points);
        for_each_chunk(&mut best[start..start + len], progress, |first, out| {
            for (k, o) in out.iter_mut().enumerate() {
                *o = cheapest(blobs, &tree, run[first + k], color_weight);
            }
        })?;
        start += len;
    }
    Ok(best)
}

/// Group `i`'s cheapest neighbour among the nearest in `tree`, and the cost.
fn cheapest(blobs: &[Blob], tree: &KdTree, i: u32, color_weight: f64) -> (f32, u32) {
    let a = &blobs[i as usize];
    let mut nearest = Nearest::<NEIGHBOURS>::default();
    tree.nearest(a.mean, i, &mut nearest);
    let mut best = (f32::INFINITY, u32::MAX);
    for j in nearest.ids() {
        let cost = a.merge_cost(&blobs[j as usize], color_weight);
        if cost < best.0 {
            best = (cost, j);
        }
    }
    best
}

/// Merges the cheapest of `active`'s pairs with their `best` neighbours,
/// each group at most once and at most `limit` of them, and says how many.
fn merge_cheapest(
    blobs: &mut [Blob],
    parent: &mut [u32],
    active: &[u32],
    best: &[(f32, u32)],
    limit: usize,
) -> usize {
    let mut pairs: Vec<(f32, u32, u32)> = active
        .iter()
        .zip(best)
        .filter(|(_, b)| b.1 != u32::MAX)
        .map(|(&i, &(cost, j))| (cost, i, j))
        .collect();
    pairs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut used = vec![false; blobs.len()];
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
    merges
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
    /// Splats deleted besides the groups' others: those a refine trained
    /// away ([`DecimateSplats::refined`]).
    dropped: Vec<u32>,
    /// The kept splats' data from before, while the edit is applied.
    before: Option<SplatCloud>,
    decimated: usize,
    kept: usize,
}

/// `cloud` decimated to `settings.budget`: what [`DecimateSplats`] does to a
/// document, for splats not in one yet (such as a bake's), reporting to
/// `progress` (a part of a larger job's, as a bake's finish may be).
pub fn decimate_cloud(
    mut cloud: SplatCloud,
    settings: &DecimateSettings,
    progress: Span<'_>,
) -> Result<SplatCloud, Cancelled> {
    let mut command = DecimateSource::of_cloud(&cloud).decimate_in(settings, progress)?;
    command.average_sh_rest(&cloud);
    cloud
        .slices_mut()
        .set_subset(&command.reps, &command.merged);
    let mut merged_away = vec![false; cloud.len()];
    for group in command.groups() {
        for &i in &group[1..] {
            merged_away[i as usize] = true;
        }
    }
    let kept: Vec<u32> = (0..cloud.len() as u32)
        .filter(|&i| !merged_away[i as usize])
        .collect();
    Ok(cloud.subset(&kept))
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

    /// Deletes (or with `deleted` false, restores) the splats each group
    /// merges into the one it keeps.
    fn set_merged_deleted(&self, doc: &mut Document, deleted: bool) {
        let touched: Vec<u32> = self.members.iter().chain(&self.dropped).copied().collect();
        let states = doc.edit_states(&touched[..]);
        for group in self.groups() {
            for &i in &group[1..] {
                states[i as usize].set(SplatState::DELETED, deleted);
            }
        }
        for &i in &self.dropped {
            states[i as usize].set(SplatState::DELETED, deleted);
        }
    }

    /// Averages the groups' view-dependent SH coefficients into `merged`.
    fn average_sh_rest(&mut self, splats: &SplatCloud) {
        let n = splats.sh_rest_count;
        let rest = sh_rest_means(&self.members, &self.weights, &self.offsets, splats);
        self.merged.sh_rest = rest;
        self.merged.sh_rest_count = n;
        // The merged shape already includes the filter.
        self.merged.filter_3d = splats
            .filter_3d
            .as_ref()
            .map(|_| vec![0.0; self.reps.len()]);
    }
}

/// Each group's view-dependent SH coefficients averaged, `splats`'
/// `sh_rest_count` a group: group `s` being `members[offsets[s]..offsets[s +
/// 1]]` (indices into `splats`) weighted by the same range of `weights`.
fn sh_rest_means(
    members: &[u32],
    weights: &[f32],
    offsets: &[u32],
    splats: &SplatCloud,
) -> Vec<f32> {
    let n = splats.sh_rest_count;
    let groups = offsets.len().saturating_sub(1);
    let mut rest = vec![0f32; groups * n];
    if n > 0 {
        const SLOTS: usize = 1024;
        let mut chunks: Vec<(usize, &mut [f32])> = rest.chunks_mut(SLOTS * n).enumerate().collect();
        chunks.par_iter_mut().for_each(|(chunk, out)| {
            for (k, dst) in out.chunks_mut(n).enumerate() {
                let s = *chunk * SLOTS + k;
                let range = offsets[s] as usize..offsets[s + 1] as usize;
                let (members, weights) = (&members[range.clone()], &weights[range]);
                add_weighted_mean(dst, &splats.sh_rest, members, weights);
            }
        });
    }
    rest
}

/// Adds to `dst` the mean of the `members`' rows of `rows` (each as long as
/// `dst`), weighted by `weights`.
fn add_weighted_mean(dst: &mut [f32], rows: &[f32], members: &[u32], weights: &[f32]) {
    let n = dst.len();
    let total: f32 = weights.iter().sum();
    for (&i, &w) in members.iter().zip(weights) {
        let i = i as usize;
        let src = &rows[i * n..(i + 1) * n];
        for (d, s) in dst.iter_mut().zip(src) {
            *d += s * (w / total);
        }
    }
}

impl Command for DecimateSplats {
    fn name(&self) -> &str {
        "Decimate"
    }

    fn apply(&mut self, doc: &mut Document) {
        let n = doc.splats().sh_rest_count;
        if self.merged.sh_rest_count != n || self.merged.sh_rest.len() != self.reps.len() * n {
            self.average_sh_rest(doc.splats());
        }
        self.before = Some(doc.splats().subset(&self.reps));
        doc.edit_splats(&self.reps)
            .splats
            .set_subset(&self.reps, &self.merged);
        self.set_merged_deleted(doc, true);
    }

    fn revert(&mut self, doc: &mut Document) {
        let Some(before) = self.before.take() else {
            return;
        };
        doc.edit_splats(&self.reps)
            .splats
            .set_subset(&self.reps, &before);
        // The splats decimated weren't deleted before (deleted ones aren't
        // selectable, so never gathered).
        self.set_merged_deleted(doc, false);
    }
}

#[cfg(test)]
mod tests;
