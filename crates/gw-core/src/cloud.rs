//! The splat data itself.

use glam::Vec3;

/// A Gaussian splat cloud stored as a structure of arrays.
///
/// All per-splat vectors have the same length, [`SplatCloud::len`].
#[derive(Debug, Default, Clone)]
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

impl SplatCloud {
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
        if let (Some(f), Some(sub)) = (&mut self.filter_3d, &subset.filter_3d) {
            for (k, &i) in indices.iter().enumerate() {
                f[i as usize] = sub[k];
            }
        }
    }

    /// Appends `other`, converting its SH coefficients to this cloud's count
    /// (extra ones are dropped, missing ones are zero).
    pub fn append(&mut self, other: &SplatCloud) {
        let old_len = self.len();
        self.positions.extend_from_slice(&other.positions);
        self.scales.extend_from_slice(&other.scales);
        self.rotations.extend_from_slice(&other.rotations);
        self.opacities.extend_from_slice(&other.opacities);
        self.sh_dc.extend_from_slice(&other.sh_dc);
        let (n, m) = (self.sh_rest_count, other.sh_rest_count);
        for i in 0..other.len() {
            let src = &other.sh_rest[i * m..(i + 1) * m];
            self.sh_rest.extend(convert_sh_rest(src, n));
        }
        // A missing Mip-Splatting filter is the same as a zero-sized one.
        if self.filter_3d.is_some() || other.filter_3d.is_some() {
            let filter = self.filter_3d.get_or_insert_with(|| vec![0.0; old_len]);
            match &other.filter_3d {
                Some(f) => filter.extend_from_slice(f),
                None => filter.resize(old_len + other.len(), 0.0),
            }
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
