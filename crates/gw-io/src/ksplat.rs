//! GaussianSplats3D's `.ksplat` (read only): splats in sections, each in
//! spatial buckets. Three compression levels: 0 keeps positions, scales and
//! rotations as floats; 1 and 2 store positions as 16-bit offsets from their
//! bucket's center and scales and rotations as half floats, and SH as half
//! floats (1) or bytes over a range the header gives (2). Colors and opacity
//! are a byte each at every level, scales are linear and SH come band by
//! band (each band's coefficients channel by channel).
//!
//! The layout follows GaussianSplats3D's `SplatBuffer.js` (MIT, Copyright
//! (c) 2023 Mark Kellogg) and splat-transform's `read-ksplat.ts` (MIT,
//! Copyright (c) 2011-2026 PlayCanvas Ltd.).

use std::io::{Read, Seek};

use gw_core::encoding::SH_C0;
use gw_core::{SplatCloud, convert_sh_rest};

use crate::IoError;

const HEADER: usize = 4096;
const SECTION_HEADER: usize = 1024;

/// SH rest coefficients by degree.
const SH_COUNTS: [usize; 4] = [0, 9, 24, 45];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Level {
    Floats,
    Halves,
    Bytes,
}

impl Level {
    /// Bytes for a splat's position, scale and rotation, and for each SH
    /// coefficient.
    fn sizes(self) -> ([usize; 3], usize) {
        match self {
            Self::Floats => ([12, 12, 16], 4),
            Self::Halves => ([6, 6, 8], 2),
            Self::Bytes => ([6, 6, 8], 1),
        }
    }
}

fn bytes<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], IoError> {
    let end = at.checked_add(N).ok_or(IoError::Truncated)?;
    Ok(data
        .get(at..end)
        .ok_or(IoError::Truncated)?
        .try_into()
        .unwrap())
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, IoError> {
    bytes(data, at).map(u16::from_le_bytes)
}

fn u32_at(data: &[u8], at: usize) -> Result<usize, IoError> {
    bytes(data, at).map(|b| u32::from_le_bytes(b) as usize)
}

fn f32_at(data: &[u8], at: usize) -> Result<f32, IoError> {
    bytes(data, at).map(f32::from_le_bytes)
}

/// An IEEE half float.
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((h >> 10) & 0x1f);
    let mantissa = f32::from(h & 0x3ff);
    sign * match exponent {
        0 => mantissa * (-24f32).exp2(),
        31 if mantissa == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + mantissa / 1024.0) * ((e - 15) as f32).exp2(),
    }
}

/// A section: its splats' records, and their buckets' centers.
struct Section {
    splats: usize,
    sh_count: usize,
    /// Splats per full bucket, and how many buckets are full; partly full
    /// ones follow, their sizes at `partial_sizes`.
    bucket_size: usize,
    full_buckets: usize,
    partial_buckets: usize,
    partial_sizes: usize,
    bucket_count: usize,
    /// Where the buckets start, and the bytes each takes (its center first).
    centers: usize,
    bucket_storage: usize,
    /// Position offsets are stored as `range` plus the offset over `step`.
    range: f32,
    step: f32,
    records: usize,
    stride: usize,
}

/// A file whose headers have been read and checked against its length.
struct Layout {
    level: Level,
    /// What SH bytes 0 and 255 stand for, at [`Level::Bytes`].
    sh_range: (f32, f32),
    sections: Vec<Section>,
    splats: usize,
    /// Where the last section ends.
    end: usize,
}

impl Layout {
    /// Reads the headers, which `data` starts with, of a file of `size` bytes.
    fn parse(data: &[u8], size: usize) -> Result<Self, IoError> {
        if data.len() < HEADER {
            return Err(IoError::Truncated);
        }
        let (major, minor) = (data[0], data[1]);
        if major != 0 || minor < 1 {
            return Err(IoError::Unsupported(format!(
                ".ksplat version {major}.{minor}"
            )));
        }
        let max_sections = u32_at(data, 4)?;
        let splats = u32_at(data, 16)?;
        let level = match u16_at(data, 20)? {
            0 => Level::Floats,
            1 => Level::Halves,
            2 => Level::Bytes,
            level => {
                return Err(IoError::Unsupported(format!(
                    ".ksplat compression level {level}"
                )));
            }
        };
        // Zero means the default, as GaussianSplats3D reads it.
        let or = |v: f32, default: f32| if v == 0.0 { default } else { v };
        let sh_range = (or(f32_at(data, 36)?, -1.5), or(f32_at(data, 40)?, 1.5));

        let headers_end = max_sections
            .checked_mul(SECTION_HEADER)
            .and_then(|n| n.checked_add(HEADER))
            .filter(|&end| end <= data.len())
            .ok_or(IoError::Truncated)?;
        let ([center, scale, rotation], sh_bytes) = level.sizes();
        let mut base = headers_end;
        let mut sections = Vec::new();
        for i in 0..max_sections {
            let h = HEADER + i * SECTION_HEADER;
            let field = |k: usize| u32_at(data, h + 4 * k);
            let degree = u16_at(data, h + 40)? as usize;
            let sh_count = *SH_COUNTS.get(degree).ok_or_else(|| {
                IoError::Invalid(format!(".ksplat section with SH degree {degree}"))
            })?;
            let (max_splats, bucket_count) = (field(1)?, field(3)?);
            let bucket_storage = u16_at(data, h + 20)? as usize;
            let partial_buckets = field(9)?;
            let stride = center + scale + rotation + 4 + sh_count * sh_bytes;
            let sized =
                |count: usize, size: usize| count.checked_mul(size).ok_or(IoError::Truncated);
            let buckets_bytes = sized(bucket_count, bucket_storage)?
                .checked_add(sized(partial_buckets, 4)?)
                .ok_or(IoError::Truncated)?;
            let records = base.checked_add(buckets_bytes).ok_or(IoError::Truncated)?;
            let end = records
                .checked_add(sized(max_splats, stride)?)
                .filter(|&end| end <= size)
                .ok_or(IoError::Truncated)?;
            if level != Level::Floats && bucket_storage < 12 && bucket_count > 0 {
                return Err(IoError::Invalid(format!(
                    ".ksplat buckets of {bucket_storage} bytes, too few for a center"
                )));
            }
            let section_splats = field(0)?;
            if section_splats > max_splats {
                return Err(IoError::Invalid(format!(
                    ".ksplat section of {section_splats} splats, room for {max_splats}"
                )));
            }
            let range = match field(6)? {
                0 if level == Level::Floats => 1,
                0 => 32767,
                range => range,
            } as f32;
            sections.push(Section {
                splats: section_splats,
                sh_count,
                bucket_size: field(2)?,
                full_buckets: field(8)?,
                partial_buckets,
                partial_sizes: base,
                bucket_count,
                centers: base + partial_buckets * 4,
                bucket_storage,
                range,
                step: f32_at(data, h + 16)? / 2.0 / range,
                records,
                stride,
            });
            base = end;
        }
        let total: usize = sections.iter().map(|s| s.splats).sum();
        if splats == 0 {
            return Err(IoError::Invalid(".ksplat without splats".into()));
        }
        if total != splats {
            return Err(IoError::Invalid(format!(
                ".ksplat of {splats} splats, with {total} in its sections"
            )));
        }
        Ok(Self {
            level,
            sh_range,
            sections,
            splats,
            end: base,
        })
    }

    fn read(&self, data: &[u8]) -> Result<SplatCloud, IoError> {
        let sh_count = self.sections.iter().map(|s| s.sh_count).max().unwrap_or(0);
        let mut cloud = SplatCloud::with_capacity(self.splats, sh_count);
        for section in &self.sections {
            self.read_section(data, section, &mut cloud)?;
        }
        Ok(cloud)
    }

    fn read_section(
        &self,
        data: &[u8],
        s: &Section,
        cloud: &mut SplatCloud,
    ) -> Result<(), IoError> {
        let ([center, scale, rotation], sh_bytes) = self.level.sizes();
        let floats = self.level == Level::Floats;
        let value = |at: usize| -> Result<f32, IoError> {
            if floats {
                f32_at(data, at)
            } else {
                u16_at(data, at).map(f16_to_f32)
            }
        };
        let width = if floats { 4 } else { 2 };
        let (sh_min, sh_max) = self.sh_range;
        let mut rest = vec![0.0; s.sh_count];
        let mut buckets = Buckets::new(s);
        for i in 0..s.splats {
            let at = s.records + i * s.stride;
            let position = if floats {
                [0, 1, 2].map(|a| f32_at(data, at + 4 * a))
            } else {
                let bucket = buckets.of(data, i)?;
                let c = s.centers + bucket * s.bucket_storage;
                [0, 1, 2].map(|a| {
                    let offset = f32::from(u16_at(data, at + 2 * a)?) - s.range;
                    Ok(offset * s.step + f32_at(data, c + 4 * a)?)
                })
            };
            let at_scale = at + center;
            let at_rotation = at_scale + scale;
            let at_color = at_rotation + rotation;
            let [x, y, z] = position;
            cloud.positions.push([x?, y?, z?]);
            let linear = [0, 1, 2].map(|a| value(at_scale + width * a));
            let [sx, sy, sz] = linear;
            cloud
                .scales
                .push([sx?, sy?, sz?].map(|s| if s > 0.0 { s.ln() } else { -10.0 }));
            let q = [0, 1, 2, 3].map(|k| value(at_rotation + width * k));
            let [w, qx, qy, qz] = q;
            cloud.rotations.push([w?, qx?, qy?, qz?]);
            let [r, g, b, alpha] = bytes::<4>(data, at_color)?.map(|v| f32::from(v) / 255.0);
            cloud.sh_dc.push([r, g, b].map(|c| (c - 0.5) / SH_C0));
            let alpha = alpha.clamp(1e-6, 1.0 - 1e-6);
            cloud.opacities.push((alpha / (1.0 - alpha)).ln());
            let at_sh = at_color + 4;
            for k in 0..s.sh_count {
                let at = at_sh + k * sh_bytes;
                rest[sh_index(k, s.sh_count)] = match self.level {
                    Level::Floats => f32_at(data, at)?,
                    Level::Halves => f16_to_f32(u16_at(data, at)?),
                    Level::Bytes => {
                        sh_min + f32::from(bytes::<1>(data, at)?[0]) / 255.0 * (sh_max - sh_min)
                    }
                };
            }
            if rest.len() == cloud.sh_rest_count() {
                cloud.sh_rest.extend_from_slice(&rest);
            } else {
                cloud
                    .sh_rest
                    .extend(convert_sh_rest(&rest, cloud.sh_rest_count()));
            }
        }
        Ok(())
    }
}

/// Which bucket each splat of a section is in, in order: the full buckets,
/// then the partly full ones, each as many as its size says.
struct Buckets<'s> {
    section: &'s Section,
    /// The partly full bucket the last splat was in, and the first splat
    /// after it.
    partial: usize,
    partial_end: usize,
}

impl<'s> Buckets<'s> {
    fn new(section: &'s Section) -> Self {
        let full = section.full_buckets.saturating_mul(section.bucket_size);
        Self {
            section,
            partial: 0,
            partial_end: full,
        }
    }

    fn of(&mut self, data: &[u8], splat: usize) -> Result<usize, IoError> {
        let s = self.section;
        let bucket = if splat < s.full_buckets.saturating_mul(s.bucket_size) {
            splat / s.bucket_size
        } else {
            while splat >= self.partial_end {
                if self.partial >= s.partial_buckets {
                    return Err(IoError::Invalid(
                        ".ksplat splats beyond their buckets".into(),
                    ));
                }
                self.partial_end += u32_at(data, s.partial_sizes + 4 * self.partial)?;
                self.partial += 1;
            }
            s.full_buckets + self.partial - 1
        };
        if bucket >= s.bucket_count {
            return Err(IoError::Invalid(
                ".ksplat splat in a bucket it doesn't have".into(),
            ));
        }
        Ok(bucket)
    }
}

/// Where SH coefficient `k` of a splat with `count` (stored band by band,
/// each band channel by channel) goes in a 3DGS PLY's order (channel by
/// channel, each band in turn).
fn sh_index(k: usize, count: usize) -> usize {
    let (first, width, start) = match k {
        0..9 => (0, 3, 0),
        9..24 => (9, 5, 3),
        _ => (24, 7, 8),
    };
    let channel = (k - first) / width;
    channel * (count / 3) + start + (k - first) % width
}

/// Whether `data` is a `.ksplat` file: the format has no magic number,
/// but its headers say how long it is.
pub fn is_ksplat(file: impl Read + Seek) -> bool {
    is_whole(file).unwrap_or(false)
}

/// Whether the headers of `file` read, and say it's as long as it is.
fn is_whole(mut file: impl Read + Seek) -> Result<bool, IoError> {
    let size = usize::try_from(crate::size_of(&mut file)?).map_err(|_| IoError::Truncated)?;
    let header = crate::head(&mut file, HEADER as u64)?;
    // Checked first: in a file of another kind, the number of sections could
    // be any.
    if !header.starts_with(&[0]) || header.get(1) == Some(&0) {
        return Ok(false);
    }
    let sections = u32_at(&header, 4)? as u64;
    let headers = HEADER as u64 + sections.saturating_mul(SECTION_HEADER as u64);
    let headers = crate::head(&mut file, headers.min(size as u64))?;
    Ok(Layout::parse(&headers, size)?.end == size)
}

/// Reads a `.ksplat` file.
pub fn read_ksplat(data: &[u8]) -> Result<SplatCloud, IoError> {
    Layout::parse(data, data.len())?.read(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rounded to nearest; for values in the normal half-float range.
    fn f32_to_f16(v: f32) -> u16 {
        let sign = ((v.to_bits() >> 16) & 0x8000) as u16;
        if v == 0.0 {
            return sign;
        }
        // Half a half float's last bit: a carry out of the mantissa goes
        // into the exponent, as it should.
        let bits = (v.to_bits() & 0x7fff_ffff) + 0x1000;
        let exponent = ((bits >> 23) as i32 - 127 + 15) as u16;
        sign | (exponent << 10) | ((bits >> 13) & 0x3ff) as u16
    }

    /// A one-section file of `cloud` at `level`, in buckets of
    /// `bucket_size` splats (the last partly full), as GaussianSplats3D
    /// writes them.
    fn encode(cloud: &SplatCloud, level: Level, degree: usize, bucket_size: usize) -> Vec<u8> {
        let n = cloud.len();
        let sh_count = SH_COUNTS[degree];
        let ([center, scale, rotation], sh_bytes) = level.sizes();
        let stride = center + scale + rotation + 4 + sh_count * sh_bytes;
        let mut out = vec![0u8; HEADER + SECTION_HEADER];
        out[1] = 1;
        let put = |out: &mut Vec<u8>, at: usize, b: &[u8]| out[at..at + b.len()].copy_from_slice(b);
        put(&mut out, 4, &1u32.to_le_bytes());
        put(&mut out, 8, &1u32.to_le_bytes());
        put(&mut out, 12, &(n as u32).to_le_bytes());
        put(&mut out, 16, &(n as u32).to_le_bytes());
        let level_number = [Level::Floats, Level::Halves, Level::Bytes]
            .iter()
            .position(|l| *l == level)
            .unwrap() as u16;
        put(&mut out, 20, &level_number.to_le_bytes());
        put(&mut out, 36, &(-2.0f32).to_le_bytes());
        put(&mut out, 40, &2.0f32.to_le_bytes());

        let floats = level == Level::Floats;
        let positions = cloud.positions.to_vec();
        let buckets: Vec<&[[f32; 3]]> = if floats {
            Vec::new()
        } else {
            positions.chunks(bucket_size).collect()
        };
        let full = buckets.iter().filter(|b| b.len() == bucket_size).count();
        let partial = buckets.len() - full;
        let block = 4.0f32;
        let range = 32767.0f32;
        let h = HEADER;
        put(&mut out, h, &(n as u32).to_le_bytes());
        put(&mut out, h + 4, &(n as u32).to_le_bytes());
        if !floats {
            put(&mut out, h + 8, &(bucket_size as u32).to_le_bytes());
            put(&mut out, h + 12, &(buckets.len() as u32).to_le_bytes());
            put(&mut out, h + 16, &block.to_le_bytes());
            put(&mut out, h + 20, &12u16.to_le_bytes());
            put(&mut out, h + 24, &(range as u32).to_le_bytes());
            put(&mut out, h + 32, &(full as u32).to_le_bytes());
            put(&mut out, h + 36, &(partial as u32).to_le_bytes());
        }
        put(&mut out, h + 40, &(degree as u16).to_le_bytes());

        for b in buckets.iter().filter(|b| b.len() < bucket_size) {
            out.extend((b.len() as u32).to_le_bytes());
        }
        let centers: Vec<[f32; 3]> = buckets
            .iter()
            .map(|b| {
                let sum = b
                    .iter()
                    .fold([0.0; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
                sum.map(|c| c / b.len() as f32)
            })
            .collect();
        for c in &centers {
            for v in c {
                out.extend(v.to_le_bytes());
            }
        }
        let step = block / 2.0 / range;
        for i in 0..n {
            let start = out.len();
            if floats {
                for v in cloud.positions[i] {
                    out.extend(v.to_le_bytes());
                }
            } else {
                let c = centers[i / bucket_size];
                for a in 0..3 {
                    let q = ((cloud.positions[i][a] - c[a]) / step).round() + range;
                    out.extend((q as u16).to_le_bytes());
                }
            }
            let value = |v: f32, out: &mut Vec<u8>| {
                if floats {
                    out.extend(v.to_le_bytes());
                } else {
                    out.extend(f32_to_f16(v).to_le_bytes());
                }
            };
            for s in cloud.scales[i] {
                value(s.exp(), &mut out);
            }
            for q in cloud.rotations[i] {
                value(q, &mut out);
            }
            let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
            out.extend(cloud.sh_dc[i].map(|c| byte(c * SH_C0 + 0.5)));
            out.push(byte(1.0 / (1.0 + (-cloud.opacities[i]).exp())));
            let rest = cloud.sh_rest.row(i);
            let mut stored = vec![0.0; sh_count];
            for (k, v) in stored.iter_mut().enumerate() {
                *v = rest[sh_index(k, sh_count)];
            }
            for v in stored {
                match level {
                    Level::Floats => out.extend(v.to_le_bytes()),
                    Level::Halves => out.extend(f32_to_f16(v).to_le_bytes()),
                    Level::Bytes => out.push(((v + 2.0) / 4.0 * 255.0).round() as u8),
                }
            }
            assert_eq!(out.len() - start, stride);
        }
        out
    }

    /// Values a half float and a byte hold exactly: SH of 0.5 steps (-2..2
    /// in 255 steps holds 0 only roughly, so they're checked to a step).
    fn cloud(n: usize, sh: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, sh);
        for i in 0..n {
            let t = i as f32;
            c.positions.push([t * 0.25 - 1.0, 0.5, -(t * 0.125)]);
            c.scales.push([0.5f32.ln(), 0.25f32.ln(), 2f32.ln()]);
            c.rotations.push([0.5, -0.5, 0.5, 0.5]);
            c.opacities.push(0.0);
            c.sh_dc.push([0.0; 3]);
            c.sh_rest
                .extend((0..sh).map(|k| (k % 5) as f32 * 0.5 - 1.0));
        }
        c
    }

    fn near<'a>(
        a: impl IntoIterator<Item = &'a f32>,
        b: impl IntoIterator<Item = &'a f32>,
        tolerance: f32,
    ) -> bool {
        let (a, b): (Vec<_>, Vec<_>) = (a.into_iter().collect(), b.into_iter().collect());
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (*x - y).abs() <= tolerance)
    }

    #[test]
    fn reads_every_level_and_degree() {
        let levels = [
            (Level::Floats, 1e-6),
            (Level::Halves, 1e-3),
            (Level::Bytes, 1e-3),
        ];
        for (level, tolerance) in levels {
            for degree in [0, 1, 2] {
                let want = cloud(10, SH_COUNTS[degree]);
                let data = encode(&want, level, degree, 4);
                assert!(is_ksplat(std::io::Cursor::new(&data)));
                let got = read_ksplat(&data).unwrap();
                let flat = |v: &gw_core::Column<[f32; 3]>| v.to_vec().into_flattened();
                assert!(near(
                    &flat(&got.positions),
                    &flat(&want.positions),
                    tolerance
                ));
                assert!(near(&flat(&got.scales), &flat(&want.scales), 1e-6));
                assert!(near(
                    got.rotations.iter().flatten(),
                    want.rotations.iter().flatten(),
                    1e-6
                ));
                assert!(near(&got.opacities, &want.opacities, 0.01));
                assert!(near(&flat(&got.sh_dc), &flat(&want.sh_dc), 0.01));
                let sh_tolerance = if level == Level::Bytes { 0.008 } else { 1e-6 };
                assert_eq!(got.sh_rest_count(), want.sh_rest_count());
                assert!(
                    near(got.sh_rest.values(), want.sh_rest.values(), sh_tolerance),
                    "{level:?} {degree}"
                );
            }
        }
    }

    #[test]
    fn sh_come_band_by_band() {
        // A 3DGS PLY's degree 2: 8 a channel, the first 3 band 1's.
        let order: Vec<usize> = (0..24).map(|k| sh_index(k, 24)).collect();
        assert_eq!(&order[..9], &[0, 1, 2, 8, 9, 10, 16, 17, 18]);
        assert_eq!(&order[9..14], &[3, 4, 5, 6, 7]);
        assert_eq!(&order[19..], &[19, 20, 21, 22, 23]);
    }

    #[test]
    fn half_floats() {
        for v in [0.0, -0.0, 1.0, -2.5, 0.000_061_035_156, 65504.0] {
            assert_eq!(f16_to_f32(f32_to_f16(v)), v);
        }
        assert_eq!(f16_to_f32(1), (-24f32).exp2(), "subnormal");
        assert_eq!(f16_to_f32(0x7c00), f32::INFINITY);
        assert!(f16_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn other_files_and_broken_ones_arent_ksplat() {
        let data = encode(&cloud(10, 9), Level::Halves, 1, 4);
        assert!(!is_ksplat(std::io::Cursor::new(&data[..data.len() - 1])));
        assert!(matches!(
            read_ksplat(&data[..data.len() - 1]),
            Err(IoError::Truncated)
        ));
        let mut longer = data.clone();
        longer.push(0);
        assert!(!is_ksplat(std::io::Cursor::new(&longer)) && read_ksplat(&longer).is_ok());
        let mut empty = vec![0u8; HEADER];
        empty[1] = 1;
        assert!(
            !is_ksplat(std::io::Cursor::new(&empty)),
            "no sections, no splats"
        );
        assert!(!is_ksplat(std::io::Cursor::new(
            b"ply\nformat binary_little_endian 1.0\n"
        )));
    }

    #[test]
    fn splats_past_their_buckets_are_refused() {
        let mut data = encode(&cloud(10, 0), Level::Halves, 0, 4);
        // Two full buckets of four, then one of two: say it holds one.
        data[HEADER + SECTION_HEADER] = 1;
        assert!(matches!(read_ksplat(&data), Err(IoError::Invalid(_))));
    }
}
