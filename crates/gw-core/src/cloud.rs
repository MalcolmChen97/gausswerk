//! The splat data itself.

use std::ops::Range;

use glam::{Mat3, Quat, Vec3};
use rayon::prelude::*;

use crate::column::{Column, ColumnMut, Opened, Rows, RowsMut, block_of};
use crate::encoding::sigmoid;

/// A Gaussian splat cloud stored as a structure of arrays.
///
/// Its columns all have the same length, [`SplatCloud::len`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SplatCloud {
    pub positions: Column<[f32; 3]>,
    /// Log-space scales, as stored in 3DGS PLY files.
    pub scales: Column<[f32; 3]>,
    /// Unit quaternions, `[w, x, y, z]`.
    pub rotations: Column<[f32; 4]>,
    /// Pre-sigmoid opacity, as stored in 3DGS PLY files.
    pub opacities: Column<f32>,
    /// Degree-0 spherical-harmonic color coefficients.
    pub sh_dc: Column<[f32; 3]>,
    /// Higher-order SH coefficients, a row per splat, in PLY order
    /// (channel-major: all red coefficients, then green, then blue).
    pub sh_rest: Rows<f32>,
    /// Mip-Splatting 3D smoothing filter: per-splat standard deviation to add to
    /// each scale at render time. `None` unless the file stored it (`filter_3D`).
    pub filter_3d: Option<Column<f32>>,
}

/// A splat's shape and opacity as it's drawn, in its layer's space
/// ([`SplatCloud::gaussian`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaussian {
    pub rotation: Quat,
    /// The standard deviations along its axes.
    pub scale: Vec3,
    /// 0..1, before its layer's.
    pub opacity: f32,
}

impl Gaussian {
    /// Its axes as columns, each as long as the standard deviation along it:
    /// `M = R S`, so its covariance is `M Mᵀ`, and `(A M)(A M)ᵀ` once placed
    /// by the linear map `A`.
    pub fn axes(&self) -> Mat3 {
        let r = Mat3::from_quat(self.rotation);
        let s = self.scale;
        Mat3::from_cols(r.x_axis * s.x, r.y_axis * s.y, r.z_axis * s.z)
    }
}

impl SplatCloud {
    /// Splat `i` as it's drawn: its Mip-Splatting filter applied, which
    /// widens and dims it, and its rotation made one if it isn't (files can
    /// hold any four numbers).
    pub fn gaussian(&self, i: usize) -> Gaussian {
        let filter = self.filter_3d.as_ref().map_or(0.0, |f| f[i]);
        let (scale, dim) = apply_filter_3d(self.scales[i], filter);
        Gaussian {
            rotation: unit_rotation(self.rotations[i]),
            scale,
            opacity: sigmoid(self.opacities[i]) * dim,
        }
    }

    /// An empty cloud with room for `len` splats with `sh_rest_count` extra SH floats each.
    pub fn with_capacity(len: usize, sh_rest_count: usize) -> Self {
        Self {
            positions: Column::with_capacity(len),
            scales: Column::with_capacity(len),
            rotations: Column::with_capacity(len),
            opacities: Column::with_capacity(len),
            sh_dc: Column::with_capacity(len),
            sh_rest: Rows::with_capacity(sh_rest_count, len),
            filter_3d: None,
        }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Higher-order SH coefficients per splat: 0, or those of 1, 2 or 3
    /// degrees (9, 24 or 45).
    pub fn sh_rest_count(&self) -> usize {
        self.sh_rest.width()
    }

    /// Each group's view-dependent SH coefficients averaged, a row per
    /// group: group `g` being
    /// `members[offsets[g]..offsets[g + 1]]` (indices of these splats),
    /// weighted by the same range of `weights`.
    pub fn sh_rest_means(&self, members: &[u32], weights: &[f32], offsets: &[u32]) -> Rows<f32> {
        let n = self.sh_rest_count();
        let groups = offsets.len().saturating_sub(1);
        let mut rest = vec![0f32; groups * n];
        if n > 0 {
            const SLOTS: usize = 1024;
            let mut chunks: Vec<(usize, &mut [f32])> =
                rest.chunks_mut(SLOTS * n).enumerate().collect();
            chunks.par_iter_mut().for_each(|(chunk, out)| {
                for (k, dst) in out.chunks_mut(n).enumerate() {
                    let g = *chunk * SLOTS + k;
                    let range = offsets[g] as usize..offsets[g + 1] as usize;
                    let (members, weights) = (&members[range.clone()], &weights[range]);
                    add_weighted_mean(dst, &self.sh_rest, members, weights);
                }
            });
        }
        Rows::from_vec(n, rest)
    }

    /// Copies the splats at `indices` into a new cloud.
    pub fn subset(&self, indices: &[u32]) -> SplatCloud {
        let mut out = SplatCloud::with_capacity(indices.len(), self.sh_rest_count());
        for &i in indices {
            let i = i as usize;
            out.positions.push(self.positions[i]);
            out.scales.push(self.scales[i]);
            out.rotations.push(self.rotations[i]);
            out.opacities.push(self.opacities[i]);
            out.sh_dc.push(self.sh_dc[i]);
            out.sh_rest.extend_from_slice(self.sh_rest.row(i));
        }
        out.filter_3d = self
            .filter_3d
            .as_ref()
            .map(|f| indices.iter().map(|&i| f[i as usize]).collect());
        out
    }

    /// The columns opened to change splats in place (but not how many there
    /// are).
    pub fn columns_mut(&mut self) -> SplatsMut<'_> {
        self.open(&Opened::all())
    }

    /// The columns opened to change the splats `opened` has.
    pub(crate) fn open(&mut self, opened: &Opened) -> SplatsMut<'_> {
        SplatsMut {
            positions: ColumnMut::new(&mut self.positions, opened.clone()),
            scales: ColumnMut::new(&mut self.scales, opened.clone()),
            rotations: ColumnMut::new(&mut self.rotations, opened.clone()),
            opacities: ColumnMut::new(&mut self.opacities, opened.clone()),
            sh_dc: ColumnMut::new(&mut self.sh_dc, opened.clone()),
            sh_rest: RowsMut::new(&mut self.sh_rest, opened.clone()),
            filter_3d: (self.filter_3d.as_mut()).map(|f| ColumnMut::new(f, opened.clone())),
        }
    }

    /// The splats' indices in Morton order of their positions: put in it
    /// with [`SplatCloud::permute`], neighbours in space are neighbours in
    /// memory, which the renderer reads much faster.
    pub fn morton_order(&self) -> Vec<u32> {
        crate::morton::order(self.len(), |i| Vec3::from(self.positions[i]))
    }

    /// Puts the splats in `order` (every index once): splat `t` becomes the
    /// old splat `order[t]`. An array at a time, so the cloud isn't held
    /// twice; the higher-order SH, most of a cloud that has them, in place.
    pub fn permute(&mut self, order: &[u32]) {
        assert_eq!(order.len(), self.len(), "an index per splat");
        if crate::morton::is_identity(order) {
            return;
        }
        self.positions.permute(order);
        self.scales.permute(order);
        self.rotations.permute(order);
        self.opacities.permute(order);
        self.sh_dc.permute(order);
        self.sh_rest.permute(order);
        if let Some(filter) = &mut self.filter_3d {
            filter.permute(order);
        }
    }

    /// Appends `other`, converting its SH coefficients to this cloud's count
    /// (extra ones are dropped, missing ones are zero).
    pub fn append(&mut self, other: &SplatCloud) {
        let (old_len, added) = (self.len(), other.len());
        self.positions.append(&other.positions);
        self.scales.append(&other.scales);
        self.rotations.append(&other.rotations);
        self.opacities.append(&other.opacities);
        self.sh_dc.append(&other.sh_dc);
        let n = self.sh_rest_count();
        if n == other.sh_rest_count() {
            self.sh_rest.append(&other.sh_rest);
        } else {
            for i in 0..added {
                self.sh_rest
                    .extend(convert_sh_rest(other.sh_rest.row(i), n));
            }
        }
        // A missing Mip-Splatting filter is the same as a zero-sized one.
        if self.filter_3d.is_some() || other.filter_3d.is_some() {
            let filter = self.filter_3d.get_or_insert_with(|| {
                let mut zeros = Column::with_capacity(old_len + added);
                zeros.resize(old_len, 0.0);
                zeros
            });
            match &other.filter_3d {
                Some(f) => filter.append(f),
                None => filter.append_filled(added, 0.0),
            }
        }
    }

    /// Moves the splats from index `at` on into a new cloud with the same
    /// layout, like `Vec::split_off`.
    pub fn split_off(&mut self, at: usize) -> SplatCloud {
        SplatCloud {
            positions: self.positions.split_off(at),
            scales: self.scales.split_off(at),
            rotations: self.rotations.split_off(at),
            opacities: self.opacities.split_off(at),
            sh_dc: self.sh_dc.split_off(at),
            sh_rest: self.sh_rest.split_off(at),
            filter_3d: self.filter_3d.as_mut().map(|f| f.split_off(at)),
        }
    }

    /// Drops all splats from index `len` on.
    pub fn truncate(&mut self, len: usize) {
        self.positions.truncate(len);
        self.scales.truncate(len);
        self.rotations.truncate(len);
        self.opacities.truncate(len);
        self.sh_dc.truncate(len);
        self.sh_rest.truncate(len);
        if let Some(f) = &mut self.filter_3d {
            f.truncate(len);
        }
    }

    /// Changes the number of higher-order SH coefficients per splat.
    pub fn set_sh_rest_count(&mut self, count: usize) {
        let old = self.sh_rest_count();
        if count == old {
            return;
        }
        if old == 0 || count == 0 {
            // All zeros, or nothing: no need to go splat by splat.
            self.sh_rest = Rows::filled(count, self.len(), 0.0);
            return;
        }
        let rest = std::mem::take(&mut self.sh_rest);
        self.sh_rest = Rows::with_capacity(count, self.len());
        for i in 0..self.len() {
            self.sh_rest.extend(convert_sh_rest(rest.row(i), count));
        }
    }
}

/// A [`SplatCloud`]'s columns opened for writing: splats can be changed in
/// place, but none added or removed. That keeps the columns the same length,
/// which a document relies on (see [`crate::Document::edit_splats`]).
///
/// The fields borrow separately, so code can hold `positions` and `scales`
/// mutably at the same time.
#[derive(Debug)]
pub struct SplatsMut<'a> {
    pub positions: ColumnMut<'a, [f32; 3]>,
    pub scales: ColumnMut<'a, [f32; 3]>,
    pub rotations: ColumnMut<'a, [f32; 4]>,
    pub opacities: ColumnMut<'a, f32>,
    pub sh_dc: ColumnMut<'a, [f32; 3]>,
    pub sh_rest: RowsMut<'a, f32>,
    pub filter_3d: Option<ColumnMut<'a, f32>>,
}

impl SplatsMut<'_> {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Higher-order SH coefficients per splat.
    pub fn sh_rest_count(&self) -> usize {
        self.sh_rest.width()
    }

    /// Changes the splats at `indices` on all threads, those of a block on
    /// one: `change` gets a range of `indices` and the columns opened for
    /// the splats those name alone. Returns what it did for each range, in
    /// order.
    ///
    /// On this thread, in one go, if the indices go back to a block they left:
    /// two threads can't have it.
    pub(crate) fn par_change<R: Send>(
        &mut self,
        indices: &[u32],
        change: impl Fn(&mut SplatsMut<'_>, Range<usize>) -> R + Sync,
    ) -> Vec<R> {
        let mut end = 0;
        let (blocks, ranges): (Vec<usize>, Vec<Range<usize>>) = indices
            .chunk_by(|&a, &b| block_of(a) == block_of(b))
            .map(|part| {
                let start = end;
                end += part.len();
                (block_of(part[0]), start..end)
            })
            .unzip();
        if blocks.len() < 2 || !blocks.is_sorted_by(|a, b| a < b) {
            return vec![change(self, 0..indices.len())];
        }
        let filters = match &mut self.filter_3d {
            Some(filter) => filter.parts(&blocks).map(Some).collect(),
            None => Vec::from_iter(blocks.iter().map(|_| None)),
        };
        let parts: Vec<SplatsMut<'_>> = (self.positions.parts(&blocks))
            .zip(self.scales.parts(&blocks))
            .zip(self.rotations.parts(&blocks))
            .zip(self.opacities.parts(&blocks))
            .zip(self.sh_dc.parts(&blocks))
            .zip(self.sh_rest.parts(&blocks))
            .zip(filters)
            .map(
                |((((((positions, scales), rotations), opacities), sh_dc), sh_rest), filter_3d)| {
                    SplatsMut {
                        positions,
                        scales,
                        rotations,
                        opacities,
                        sh_dc,
                        sh_rest,
                        filter_3d,
                    }
                },
            )
            .collect();
        parts
            .into_par_iter()
            .zip(ranges)
            .map(|(mut part, range)| change(&mut part, range))
            .collect()
    }

    /// Writes `subset` (as made by [`SplatCloud::subset`] with the same
    /// `indices`) back into the splats at `indices`.
    pub fn set_subset(&mut self, indices: &[u32], subset: &SplatCloud) {
        assert_eq!(
            subset.sh_rest_count(),
            self.sh_rest_count(),
            "SH layout changed"
        );
        for (k, &i) in indices.iter().enumerate() {
            let i = i as usize;
            self.positions[i] = subset.positions[k];
            self.scales[i] = subset.scales[k];
            self.rotations[i] = subset.rotations[k];
            self.opacities[i] = subset.opacities[k];
            self.sh_dc[i] = subset.sh_dc[k];
            self.sh_rest
                .row_mut(i)
                .copy_from_slice(subset.sh_rest.row(k));
        }
        if let (Some(f), Some(sub)) = (&mut self.filter_3d, &subset.filter_3d) {
            for (k, &i) in indices.iter().enumerate() {
                f[i as usize] = sub[k];
            }
        }
    }
}

/// Adds to `dst` the mean of the `members`' rows of `rows` (each as long as
/// `dst`), weighted by `weights`: evenly if they add up to nothing.
fn add_weighted_mean(dst: &mut [f32], rows: &Rows<f32>, members: &[u32], weights: &[f32]) {
    let total: f32 = weights.iter().sum();
    for (&i, &w) in members.iter().zip(weights) {
        let share = if total > 0.0 {
            w / total
        } else {
            1.0 / members.len() as f32
        };
        for (d, s) in dst.iter_mut().zip(rows.row(i as usize)) {
            *d += s * share;
        }
    }
}

/// A stored rotation, `[w, x, y, z]`, at unit length; none for one that
/// can't be, of zero length say.
pub(crate) fn unit_rotation([w, x, y, z]: [f32; 4]) -> Quat {
    let q = Quat::from_xyzw(x, y, z, w).normalize();
    if q.is_finite() { q } else { Quat::IDENTITY }
}

/// Linear scales and opacity factor after the Mip-Splatting 3D smoothing filter,
/// which widens each axis by `filter` (a standard deviation) and dims the splat
/// so its integral is unchanged. `filter = 0` returns the scales unchanged.
pub fn apply_filter_3d(log_scale: [f32; 3], filter: f32) -> (Vec3, f32) {
    let s = Vec3::from(log_scale).exp();
    if filter <= 0.0 {
        return (s, 1.0);
    }
    let s2 = s * s;
    let filtered = s2 + Vec3::splat(filter * filter);
    (
        filtered.sqrt(),
        (s2.element_product() / filtered.element_product()).sqrt(),
    )
}

/// Converts one splat's SH rest coefficients (channel-major) to `count`
/// floats, keeping the lowest degrees.
pub fn convert_sh_rest(src: &[f32], count: usize) -> impl Iterator<Item = f32> + '_ {
    let (from, to) = (src.len() / 3, count / 3);
    (0..3).flat_map(move |c| (0..to).map(move |k| if k < from { src[c * from + k] } else { 0.0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(n: usize, sh: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, sh);
        for i in 0..n {
            c.positions.push([i as f32; 3]);
            c.scales.push([0.0; 3]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(0.0);
            c.sh_dc.push([0.0; 3]);
            c.sh_rest.extend((0..sh).map(|k| (i * 100 + k) as f32));
        }
        c
    }

    #[test]
    fn permute_moves_every_array() {
        let mut c = cloud(5, 3);
        c.filter_3d = Some((0..5).map(|i| i as f32).collect());
        let order = [2u32, 4, 0, 1, 3];
        let want = c.subset(&order);
        c.permute(&order);
        assert_eq!(c.positions, want.positions);
        assert_eq!(c.sh_rest, want.sh_rest);
        assert_eq!(c.filter_3d, want.filter_3d);
    }

    #[test]
    fn append_converts_sh_and_truncate_undoes_it() {
        let mut a = cloud(2, 9);
        let b = cloud(1, 3);
        a.append(&b);
        assert_eq!(a.len(), 3);
        // b has one coefficient per channel; each lands first in its channel.
        let widened = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
        assert_eq!(a.sh_rest.row(2), widened);
        a.truncate(2);
        assert_eq!(a.sh_rest.value_count(), 18);

        let mut c = cloud(2, 3);
        c.set_sh_rest_count(9);
        assert_eq!(c.sh_rest.row(0), widened);
        c.set_sh_rest_count(3);
        assert_eq!(c.sh_rest.row(0), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn split_off_moves_the_tail() {
        let mut a = cloud(3, 6);
        a.filter_3d = Some(vec![0.1, 0.2, 0.3].into());
        let b = a.split_off(1);
        assert_eq!((a.len(), b.len()), (1, 2));
        assert_eq!(b.positions, [[1.0; 3], [2.0; 3]]);
        assert_eq!(b.sh_rest_count(), 6);
        assert_eq!(b.sh_rest.row(0), [100.0, 101.0, 102.0, 103.0, 104.0, 105.0]);
        assert_eq!(a.sh_rest.value_count(), 6);
        assert_eq!(b.filter_3d, Some(vec![0.2, 0.3].into()));
        assert_eq!(a.filter_3d, Some(vec![0.1].into()));
    }

    #[test]
    fn a_gaussian_is_a_splat_as_drawn() {
        let mut c = SplatCloud::with_capacity(1, 0);
        c.positions.push([0.0; 3]);
        c.scales.push([0.0, 2f32.ln(), 3f32.ln()]);
        // 90° about Z, twice too long.
        c.rotations.push([2.0, 0.0, 0.0, 2.0]);
        c.opacities.push(0.0);
        c.sh_dc.push([0.0; 3]);
        let g = c.gaussian(0);
        assert!((g.opacity - 0.5).abs() < 1e-6);
        let axes = Mat3::from_cols(Vec3::Y, -2.0 * Vec3::X, 3.0 * Vec3::Z);
        assert!(g.axes().abs_diff_eq(axes, 1e-5), "{}", g.axes());

        c.filter_3d = Some(vec![1.0].into());
        let (scale, dim) = apply_filter_3d(c.scales[0], 1.0);
        let filtered = c.gaussian(0);
        assert_eq!((filtered.scale, filtered.opacity), (scale, 0.5 * dim));

        for broken in [[0.0; 4], [f32::NAN, 0.0, 0.0, 1.0]] {
            c.rotations[0] = broken;
            assert_eq!(c.gaussian(0).rotation, Quat::IDENTITY);
        }
    }

    #[test]
    fn filter_3d_widens_and_preserves_integral() {
        let (s, k) = apply_filter_3d([0.0, 0.0, 2f32.ln()], 1.0);
        assert!((s - Vec3::new(2f32.sqrt(), 2f32.sqrt(), 5f32.sqrt())).length() < 1e-5);
        // Opacity times the Gaussian volume (product of scales) is unchanged.
        assert!((k * s.element_product() - 2.0).abs() < 1e-5);
        assert_eq!(apply_filter_3d([0.0; 3], 0.0), (Vec3::ONE, 1.0));
    }

    #[test]
    fn a_change_on_all_threads_is_the_one_on_one() {
        let n = 5000;
        let every_third: Vec<u32> = (0..n as u32).step_by(3).collect();
        // Backwards, blocks come one by one too, but not in order.
        let backwards: Vec<u32> = every_third.iter().rev().copied().collect();
        for (sh, filter) in [(0, false), (9, true)] {
            for indices in [&every_third[..], &backwards, &[4], &[]] {
                let mut c = cloud(n, sh);
                c.filter_3d = filter.then(|| vec![0.5; n].into());
                let mut want = c.clone();
                let set = |splats: &mut SplatsMut<'_>, k: usize| {
                    let i = indices[k] as usize;
                    splats.positions[i][1] = k as f32;
                    splats.sh_rest.row_mut(i).fill(k as f32);
                    if let Some(f) = &mut splats.filter_3d {
                        f[i] = k as f32;
                    }
                };
                (0..indices.len()).for_each(|k| set(&mut want.columns_mut(), k));
                let counts = c.columns_mut().par_change(indices, |part, range| {
                    range.clone().for_each(|k| set(part, k));
                    range.len()
                });
                assert_eq!(counts.iter().sum::<usize>(), indices.len());
                assert!(c == want);
            }
        }
    }

    #[test]
    fn subset_copies_selected_splats() {
        let c = cloud(4, 3);
        let s = c.subset(&[3, 1]);
        assert_eq!(s.positions, [[3.0; 3], [1.0; 3]]);
        assert_eq!(s.sh_rest.row(0), [300.0, 301.0, 302.0]);
    }
}
