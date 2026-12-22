//! The splat data itself.

use glam::{Mat3, Quat, Vec3};
use rayon::prelude::*;

use crate::encoding::sigmoid;

/// A Gaussian splat cloud stored as a structure of arrays.
///
/// All per-splat vectors have the same length, [`SplatCloud::len`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SplatCloud {
    pub positions: Vec<[f32; 3]>,
    /// Log-space scales, as stored in 3DGS PLY files.
    pub scales: Vec<[f32; 3]>,
    /// Unit quaternions, `[w, x, y, z]`.
    pub rotations: Vec<[f32; 4]>,
    /// Pre-sigmoid opacity, as stored in 3DGS PLY files.
    pub opacities: Vec<f32>,
    /// Degree-0 spherical-harmonic color coefficients.
    pub sh_dc: Vec<[f32; 3]>,
    /// Higher-order SH coefficients, `sh_rest_count` floats per splat, in PLY
    /// order (channel-major: all red coefficients, then green, then blue).
    pub sh_rest: Vec<f32>,
    pub sh_rest_count: usize,
    /// Mip-Splatting 3D smoothing filter: per-splat standard deviation to add to
    /// each scale at render time. `None` unless the file stored it (`filter_3D`).
    pub filter_3d: Option<Vec<f32>>,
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
            positions: Vec::with_capacity(len),
            scales: Vec::with_capacity(len),
            rotations: Vec::with_capacity(len),
            opacities: Vec::with_capacity(len),
            sh_dc: Vec::with_capacity(len),
            sh_rest: Vec::with_capacity(len * sh_rest_count),
            sh_rest_count,
            filter_3d: None,
        }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Each group's view-dependent SH coefficients averaged, a row of
    /// `sh_rest_count` per group: group `g` being
    /// `members[offsets[g]..offsets[g + 1]]` (indices of these splats),
    /// weighted by the same range of `weights`.
    pub fn sh_rest_means(&self, members: &[u32], weights: &[f32], offsets: &[u32]) -> Vec<f32> {
        let n = self.sh_rest_count;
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
        rest
    }

    /// Copies the splats at `indices` into a new cloud.
    pub fn subset(&self, indices: &[u32]) -> SplatCloud {
        let n = self.sh_rest_count;
        let mut out = SplatCloud::with_capacity(indices.len(), n);
        for &i in indices {
            let i = i as usize;
            out.positions.push(self.positions[i]);
            out.scales.push(self.scales[i]);
            out.rotations.push(self.rotations[i]);
            out.opacities.push(self.opacities[i]);
            out.sh_dc.push(self.sh_dc[i]);
            out.sh_rest
                .extend_from_slice(&self.sh_rest[i * n..(i + 1) * n]);
        }
        out.filter_3d = self
            .filter_3d
            .as_ref()
            .map(|f| indices.iter().map(|&i| f[i as usize]).collect());
        out
    }

    /// The splat arrays as slices, to change splats in place (but not how
    /// many there are).
    pub fn slices_mut(&mut self) -> SplatsMut<'_> {
        SplatsMut {
            positions: &mut self.positions,
            scales: &mut self.scales,
            rotations: &mut self.rotations,
            opacities: &mut self.opacities,
            sh_dc: &mut self.sh_dc,
            sh_rest: &mut self.sh_rest,
            sh_rest_count: self.sh_rest_count,
            filter_3d: self.filter_3d.as_deref_mut(),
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
        use crate::morton::gather;
        assert_eq!(order.len(), self.len(), "an index per splat");
        if crate::morton::is_identity(order) {
            return;
        }
        gather(&mut self.positions, order);
        gather(&mut self.scales, order);
        gather(&mut self.rotations, order);
        gather(&mut self.opacities, order);
        gather(&mut self.sh_dc, order);
        crate::morton::permute_rows(&mut self.sh_rest, self.sh_rest_count, order);
        if let Some(filter) = &mut self.filter_3d {
            gather(filter, order);
        }
    }

    /// Appends `other`, converting its SH coefficients to this cloud's count
    /// (extra ones are dropped, missing ones are zero).
    ///
    /// Grows by a sixteenth, not double ([`reserve_for`]).
    pub fn append(&mut self, other: &SplatCloud) {
        fn extend<T: Copy>(v: &mut Vec<T>, more: &[T]) {
            reserve_for(v, more.len());
            v.extend_from_slice(more);
        }
        let (old_len, added) = (self.len(), other.len());
        extend(&mut self.positions, &other.positions);
        extend(&mut self.scales, &other.scales);
        extend(&mut self.rotations, &other.rotations);
        extend(&mut self.opacities, &other.opacities);
        extend(&mut self.sh_dc, &other.sh_dc);
        let (n, m) = (self.sh_rest_count, other.sh_rest_count);
        if n == m {
            extend(&mut self.sh_rest, &other.sh_rest);
        } else {
            reserve_for(&mut self.sh_rest, added * n);
            for i in 0..added {
                let src = &other.sh_rest[i * m..(i + 1) * m];
                self.sh_rest.extend(convert_sh_rest(src, n));
            }
        }
        // A missing Mip-Splatting filter is the same as a zero-sized one.
        if self.filter_3d.is_some() || other.filter_3d.is_some() {
            let filter = self.filter_3d.get_or_insert_with(|| {
                let mut zeros = Vec::with_capacity(old_len + added);
                zeros.resize(old_len, 0.0);
                zeros
            });
            match &other.filter_3d {
                Some(f) => extend(filter, f),
                None => {
                    reserve_for(filter, added);
                    filter.resize(old_len + added, 0.0);
                }
            }
        }
    }

    /// Moves the splats from index `at` on into a new cloud with the same
    /// layout, like `Vec::split_off`. This cloud keeps its capacity.
    pub fn split_off(&mut self, at: usize) -> SplatCloud {
        SplatCloud {
            positions: self.positions.split_off(at),
            scales: self.scales.split_off(at),
            rotations: self.rotations.split_off(at),
            opacities: self.opacities.split_off(at),
            sh_dc: self.sh_dc.split_off(at),
            sh_rest: self.sh_rest.split_off(at * self.sh_rest_count),
            sh_rest_count: self.sh_rest_count,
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
        self.sh_rest.truncate(len * self.sh_rest_count);
        if let Some(f) = &mut self.filter_3d {
            f.truncate(len);
        }
    }

    /// Changes the number of higher-order SH coefficients per splat.
    pub fn set_sh_rest_count(&mut self, count: usize) {
        if count == self.sh_rest_count {
            return;
        }
        let old = self.sh_rest_count;
        self.sh_rest_count = count;
        if old == 0 || count == 0 {
            // All zeros, or nothing: no need to go splat by splat (a zeroed
            // allocation of gigabytes is nearly free).
            self.sh_rest = vec![0.0; self.len() * count];
            return;
        }
        let rest = std::mem::take(&mut self.sh_rest);
        self.sh_rest = Vec::with_capacity(self.len() * count);
        for i in 0..self.len() {
            self.sh_rest
                .extend(convert_sh_rest(&rest[i * old..(i + 1) * old], count));
        }
    }
}

/// A [`SplatCloud`]'s arrays as mutable slices: splats can be changed in
/// place, but none added or removed, since a slice (`&mut [T]`, unlike
/// `&mut Vec<T>`) can't change its length. That keeps the arrays the same
/// length, which a document relies on (see [`crate::Document::edit_splats`]).
///
/// The fields borrow separately, so code can hold `positions` and `scales`
/// mutably at the same time.
pub struct SplatsMut<'a> {
    pub positions: &'a mut [[f32; 3]],
    pub scales: &'a mut [[f32; 3]],
    pub rotations: &'a mut [[f32; 4]],
    pub opacities: &'a mut [f32],
    pub sh_dc: &'a mut [[f32; 3]],
    pub sh_rest: &'a mut [f32],
    /// A copy of the cloud's: the SH layout can't change through a view.
    pub sh_rest_count: usize,
    pub filter_3d: Option<&'a mut [f32]>,
}

impl SplatsMut<'_> {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Splat `i`'s higher-order SH coefficients.
    pub fn sh_rest_of(&mut self, i: usize) -> &mut [f32] {
        let n = self.sh_rest_count;
        &mut self.sh_rest[i * n..(i + 1) * n]
    }

    /// Writes `subset` (as made by [`SplatCloud::subset`] with the same
    /// `indices`) back into the splats at `indices`.
    pub fn set_subset(&mut self, indices: &[u32], subset: &SplatCloud) {
        let n = self.sh_rest_count;
        assert_eq!(subset.sh_rest_count, n, "SH layout changed");
        for (k, &i) in indices.iter().enumerate() {
            let i = i as usize;
            self.positions[i] = subset.positions[k];
            self.scales[i] = subset.scales[k];
            self.rotations[i] = subset.rotations[k];
            self.opacities[i] = subset.opacities[k];
            self.sh_dc[i] = subset.sh_dc[k];
            self.sh_rest[i * n..(i + 1) * n].copy_from_slice(&subset.sh_rest[k * n..(k + 1) * n]);
        }
        if let (Some(f), Some(sub)) = (self.filter_3d.as_deref_mut(), &subset.filter_3d) {
            for (k, &i) in indices.iter().enumerate() {
                f[i as usize] = sub[k];
            }
        }
    }
}

/// Adds to `dst` the mean of the `members`' rows of `rows` (each as long as
/// `dst`), weighted by `weights`: evenly if they add up to nothing.
fn add_weighted_mean(dst: &mut [f32], rows: &[f32], members: &[u32], weights: &[f32]) {
    let n = dst.len();
    let total: f32 = weights.iter().sum();
    for (&i, &w) in members.iter().zip(weights) {
        let share = if total > 0.0 {
            w / total
        } else {
            1.0 / members.len() as f32
        };
        let i = i as usize;
        let src = &rows[i * n..(i + 1) * n];
        for (d, s) in dst.iter_mut().zip(src) {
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

/// Makes room in `v` for `added` more elements. A `Vec` doubles when it's
/// full: a small paste into a just-loaded big cloud (whose `Vec`s are
/// exactly full) would reserve, and on Windows commit, twice its memory.
/// Here it grows by what's needed plus a sixteenth: a run of small
/// additions still reallocates only once per sixteenth added (amortized,
/// like doubling, at up to ~16 copies per element instead of ~2).
fn reserve_for<T>(v: &mut Vec<T>, added: usize) {
    if v.capacity() - v.len() < added {
        let needed = v.len() + added;
        v.reserve_exact(added + needed / 16);
    }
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
        assert_eq!(
            &a.sh_rest[18..27],
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0]
        );
        // What's needed plus a sixteenth, not a doubled `Vec`.
        assert_eq!(a.positions.capacity(), 3);
        assert_eq!(a.sh_rest.capacity(), 27 + 1);
        let mut big = cloud(160, 0);
        big.append(&cloud(1, 0));
        assert_eq!(big.positions.capacity(), 161 + 161 / 16);
        // The headroom takes the next small additions.
        let before = big.positions.as_ptr();
        for _ in 0..10 {
            big.append(&cloud(1, 0));
        }
        assert_eq!(big.positions.as_ptr(), before, "no reallocation");
        a.truncate(2);
        assert_eq!(a.sh_rest.len(), 18);

        let mut c = cloud(2, 3);
        c.set_sh_rest_count(9);
        assert_eq!(
            &c.sh_rest[0..9],
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0]
        );
        c.set_sh_rest_count(3);
        assert_eq!(&c.sh_rest[0..3], &[0.0, 1.0, 2.0]);
    }

    #[test]
    fn split_off_moves_the_tail() {
        let mut a = cloud(3, 6);
        a.filter_3d = Some(vec![0.1, 0.2, 0.3]);
        let b = a.split_off(1);
        assert_eq!((a.len(), b.len()), (1, 2));
        assert_eq!(b.positions, [[1.0; 3], [2.0; 3]]);
        assert_eq!(b.sh_rest_count, 6);
        assert_eq!(&b.sh_rest[..6], &[100.0, 101.0, 102.0, 103.0, 104.0, 105.0]);
        assert_eq!(a.sh_rest.len(), 6);
        assert_eq!(b.filter_3d.as_deref(), Some(&[0.2, 0.3][..]));
        assert_eq!(a.filter_3d.as_deref(), Some(&[0.1][..]));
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

        c.filter_3d = Some(vec![1.0]);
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
    fn subset_copies_selected_splats() {
        let c = cloud(4, 3);
        let s = c.subset(&[3, 1]);
        assert_eq!(s.positions, [[3.0; 3], [1.0; 3]]);
        assert_eq!(&s.sh_rest[..3], &[300.0, 301.0, 302.0]);
    }
}
