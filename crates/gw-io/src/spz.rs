//! Niantic's SPZ format: quantized splats, one attribute per stream.
//!
//! - v2/v3: the whole file is gzip-compressed; inside is a 16-byte header and
//!   the streams back to back.
//! - v4: an uncompressed 32-byte header, a table of (compressed, uncompressed)
//!   sizes per stream, then each stream zstd-compressed.
//!
//! Streams, in order: positions (24-bit fixed point), alphas, colors (SH DC),
//! scales (log), rotations (v2: xyz bytes; v3+: "smallest three" in 32 bits),
//! then higher-order SH.
//!
//! Axes: the SPZ spec describes right-up-back axes, but exporters in practice
//! (e.g. the one that wrote our test scene next to its PLY) store PLY axes
//! unchanged, so values are read and written as they are. A file that comes
//! out upside down can be fixed with the up-axis setting or a rotation.

use std::io::{Read, Write};

use glam::Quat;
use gw_core::SplatCloud;

use crate::IoError;

const MAGIC: u32 = 0x5053_474e; // "NGSP"
const COLOR_SCALE: f32 = 0.15;
const SQRT1_2: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Higher-order SH coefficients per channel for an SH degree.
fn sh_dim(degree: u8) -> usize {
    match degree {
        0 => 0,
        1 => 3,
        2 => 8,
        _ => 15,
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// The streams of an SPZ file, uncompressed.
struct Packed<'a> {
    count: usize,
    sh_degree: u8,
    fractional_bits: u8,
    antialiased: bool,
    version: u32,
    positions: &'a [u8],
    alphas: &'a [u8],
    colors: &'a [u8],
    scales: &'a [u8],
    rotations: &'a [u8],
    sh: &'a [u8],
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, IoError> {
    let bytes = b.get(at..at + 4).ok_or(IoError::Truncated)?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn u64_at(b: &[u8], at: usize) -> Result<usize, IoError> {
    let bytes = b.get(at..at + 8).ok_or(IoError::Truncated)?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()) as usize)
}

/// Whether `data` looks like an SPZ file.
pub fn is_spz(data: &[u8]) -> bool {
    data.starts_with(&MAGIC.to_le_bytes()) || data.starts_with(&[0x1f, 0x8b])
}

/// Reads an SPZ file. Returns the splats (in PLY coordinates) and whether the
/// scene was trained with anti-aliasing (Mip-Splatting).
pub fn read_spz(data: &[u8]) -> Result<(SplatCloud, bool), IoError> {
    if data.starts_with(&[0x1f, 0x8b]) {
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(data)
            .read_to_end(&mut raw)
            .map_err(|e| IoError::Invalid(format!("gzip: {e}")))?;
        return read_v3(&raw);
    }
    match u32_at(data, 4)? {
        2 | 3 => read_v3(data),
        4 => read_v4(data),
        v => Err(IoError::Unsupported(format!("SPZ version {v}"))),
    }
}

/// Header fields shared by all versions: (count, sh degree, fractional bits, flags).
fn header(b: &[u8]) -> Result<(usize, u8, u8, u8), IoError> {
    if u32_at(b, 0)? != MAGIC {
        return Err(IoError::Invalid("not an SPZ file".into()));
    }
    let count = u32_at(b, 8)? as usize;
    let fields = b.get(12..16).ok_or(IoError::Truncated)?;
    if fields[0] > 3 {
        return Err(IoError::Unsupported(format!("SH degree {}", fields[0])));
    }
    Ok((count, fields[0], fields[1], fields[2]))
}

fn stream_sizes(count: usize, sh_degree: u8, version: u32) -> [usize; 6] {
    let rotation = if version >= 3 { 4 } else { 3 };
    [
        count * 9,
        count,
        count * 3,
        count * 3,
        count * rotation,
        count * sh_dim(sh_degree) * 3,
    ]
}

fn read_v3(b: &[u8]) -> Result<(SplatCloud, bool), IoError> {
    let (count, sh_degree, fractional_bits, flags) = header(b)?;
    let version = u32_at(b, 4)?;
    let mut streams = Vec::new();
    let mut at = 16;
    for size in stream_sizes(count, sh_degree, version) {
        streams.push(b.get(at..at + size).ok_or(IoError::Truncated)?);
        at += size;
    }
    decode(&Packed {
        count,
        sh_degree,
        fractional_bits,
        antialiased: flags & 1 != 0,
        version,
        positions: streams[0],
        alphas: streams[1],
        colors: streams[2],
        scales: streams[3],
        rotations: streams[4],
        sh: streams[5],
    })
}

fn read_v4(b: &[u8]) -> Result<(SplatCloud, bool), IoError> {
    let (count, sh_degree, fractional_bits, flags) = header(b)?;
    let stream_count = b[15] as usize;
    let table = u64_at(b, 16)?;
    let mut at = table + stream_count * 16;
    let mut streams = Vec::with_capacity(stream_count);
    for k in 0..stream_count {
        let compressed = u64_at(b, table + k * 16)?;
        let size = u64_at(b, table + k * 16 + 8)?;
        let input = b.get(at..at + compressed).ok_or(IoError::Truncated)?;
        // The decoder writes into spare capacity: reserve exactly the size.
        let mut out = Vec::with_capacity(size);
        ruzstd::decoding::FrameDecoder::new()
            .decode_all_to_vec(input, &mut out)
            .map_err(|e| IoError::Invalid(format!("zstd: {e}")))?;
        streams.push(out);
        at += compressed;
    }
    let expected = stream_sizes(count, sh_degree, 4);
    let empty = Vec::new();
    let stream = |k: usize| -> Result<&[u8], IoError> {
        let s = streams.get(k).unwrap_or(&empty);
        if s.len() < expected[k] {
            return Err(IoError::Truncated);
        }
        Ok(s)
    };
    decode(&Packed {
        count,
        sh_degree,
        fractional_bits,
        antialiased: flags & 1 != 0,
        version: 4,
        positions: stream(0)?,
        alphas: stream(1)?,
        colors: stream(2)?,
        scales: stream(3)?,
        rotations: stream(4)?,
        sh: stream(5)?,
    })
}

/// Unpacks "smallest three": the largest |component|'s index in the top 2
/// bits, the other three as 9-bit magnitudes (scaled by 1/√2) plus sign bits.
fn unpack_quat_smallest_three(bytes: &[u8]) -> [f32; 4] {
    let mut comp = u32::from_le_bytes(bytes.try_into().unwrap());
    const MASK: u32 = (1 << 9) - 1;
    let largest = (comp >> 30) as usize;
    let mut q = [0.0f32; 4]; // x, y, z, w
    let mut sum = 0.0;
    for i in (0..4).rev() {
        if i == largest {
            continue;
        }
        let mag = comp & MASK;
        let negative = (comp >> 9) & 1 == 1;
        comp >>= 10;
        let v = SQRT1_2 * mag as f32 / MASK as f32;
        q[i] = if negative { -v } else { v };
        sum += q[i] * q[i];
    }
    q[largest] = (1.0 - sum).max(0.0).sqrt();
    q
}

fn pack_quat_smallest_three(q: Quat) -> [u8; 4] {
    let q = q.normalize().to_array(); // x, y, z, w
    let largest = (0..4)
        .max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs()))
        .unwrap();
    // q and -q are the same rotation: make the dropped component positive.
    let negate = q[largest] < 0.0;
    const MASK: u32 = (1 << 9) - 1;
    let mut comp = largest as u32;
    for (i, &v) in q.iter().enumerate() {
        if i == largest {
            continue;
        }
        let negative = (v < 0.0) != negate;
        let mag = ((v.abs() / SQRT1_2) * MASK as f32).round().min(MASK as f32) as u32;
        comp = (comp << 10) | ((negative as u32) << 9) | mag;
    }
    comp.to_le_bytes()
}

fn decode(p: &Packed<'_>) -> Result<(SplatCloud, bool), IoError> {
    let dim = sh_dim(p.sh_degree);
    let mut cloud = SplatCloud::with_capacity(p.count, dim * 3);
    let scale = 1.0 / (1u32 << p.fractional_bits) as f32;
    for i in 0..p.count {
        let pos = &p.positions[i * 9..i * 9 + 9];
        let coord = |k: usize| {
            let b = &pos[k * 3..k * 3 + 3];
            // Sign-extend the 24-bit value by shifting it into the top of an i32.
            let v = i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
            v as f32 * scale
        };
        cloud.positions.push([coord(0), coord(1), coord(2)]);
        cloud.opacities.push(logit(p.alphas[i] as f32 / 255.0));
        let c = &p.colors[i * 3..i * 3 + 3];
        cloud
            .sh_dc
            .push([0, 1, 2].map(|k| (c[k] as f32 / 255.0 - 0.5) / COLOR_SCALE));
        let s = &p.scales[i * 3..i * 3 + 3];
        cloud
            .scales
            .push([0, 1, 2].map(|k| s[k] as f32 / 16.0 - 10.0));
        let [x, y, z, w] = if p.version >= 3 {
            unpack_quat_smallest_three(&p.rotations[i * 4..i * 4 + 4])
        } else {
            let r = &p.rotations[i * 3..i * 3 + 3];
            let [x, y, z] = [0, 1, 2].map(|k| r[k] as f32 / 127.5 - 1.0);
            [x, y, z, (1.0 - x * x - y * y - z * z).max(0.0).sqrt()]
        };
        cloud.rotations.push([w, x, y, z]);
        // SPZ stores SH coefficient-major with RGB inside; PLY is channel-major.
        let sh = &p.sh[i * dim * 3..(i + 1) * dim * 3];
        for c in 0..3 {
            for j in 0..dim {
                cloud.sh_rest.push((sh[j * 3 + c] as f32 - 128.0) / 128.0);
            }
        }
    }
    Ok((cloud, p.antialiased))
}

/// Writes an SPZ v3 file (gzip), the version most tools read.
pub fn write_spz(
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl Write,
) -> Result<(), IoError> {
    let n = cloud.len();
    let degree: u8 = match cloud.sh_rest_count / 3 {
        15.. => 3,
        8.. => 2,
        3.. => 1,
        _ => 0,
    };
    let dim = sh_dim(degree);
    let per_channel = cloud.sh_rest_count / 3;
    // 12 fractional bits (1/4096 units) unless the scene needs more range.
    let extent = cloud
        .positions
        .iter()
        .flatten()
        .fold(0f32, |m, v| m.max(v.abs()));
    let mut fractional_bits = 12u8;
    while fractional_bits > 0 && extent * (1u32 << fractional_bits) as f32 >= (1 << 23) as f32 {
        fractional_bits -= 1;
    }
    let fixed = (1u32 << fractional_bits) as f32;
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;

    let mut buf = Vec::with_capacity(16 + n * (9 + 1 + 3 + 3 + 4 + dim * 3));
    buf.extend(MAGIC.to_le_bytes());
    buf.extend(3u32.to_le_bytes());
    buf.extend((n as u32).to_le_bytes());
    buf.extend([degree, fractional_bits, antialiased as u8, 0]);
    for p in &cloud.positions {
        for v in p {
            let f = (v * fixed)
                .round()
                .clamp(-(1 << 23) as f32, ((1 << 23) - 1) as f32) as i32;
            buf.extend(&f.to_le_bytes()[..3]);
        }
    }
    buf.extend(cloud.opacities.iter().map(|&o| byte(sigmoid(o) * 255.0)));
    for dc in &cloud.sh_dc {
        buf.extend(dc.map(|v| byte((v * COLOR_SCALE + 0.5) * 255.0)));
    }
    for s in &cloud.scales {
        buf.extend(s.map(|v| byte((v + 10.0) * 16.0)));
    }
    for r in &cloud.rotations {
        let [w, x, y, z] = *r;
        buf.extend(pack_quat_smallest_three(Quat::from_xyzw(x, y, z, w)));
    }
    for i in 0..n {
        let rest = &cloud.sh_rest[i * cloud.sh_rest_count..(i + 1) * cloud.sh_rest_count];
        for j in 0..dim {
            for c in 0..3 {
                buf.push(byte(rest[c * per_channel + j] * 128.0 + 128.0));
            }
        }
    }

    let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::default());
    gz.write_all(&buf)?;
    gz.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smallest_three_round_trip() {
        for q in [
            Quat::from_euler(glam::EulerRot::XYZ, 0.3, -1.2, 2.0),
            Quat::from_xyzw(-0.1, 0.2, -0.9, 0.3).normalize(),
            Quat::IDENTITY,
        ] {
            let [x, y, z, w] = unpack_quat_smallest_three(&pack_quat_smallest_three(q));
            let back = Quat::from_xyzw(x, y, z, w);
            // q and -q are the same rotation.
            assert!(back.dot(q).abs() > 0.9999, "{q} -> {back}");
        }
    }

    #[test]
    fn write_then_read() {
        let mut cloud = SplatCloud::with_capacity(2, 9);
        for i in 0..2 {
            cloud.positions.push([1.5 * i as f32, -2.25, 3.0]);
            cloud.scales.push([-3.0, -4.5, -2.0]);
            let q = Quat::from_euler(glam::EulerRot::XYZ, 0.4, 0.1 * i as f32, -0.7);
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(1.2);
            cloud.sh_dc.push([0.4, -0.3, 1.0]);
            cloud.sh_rest.extend((0..9).map(|k| (k as f32 - 4.0) * 0.1));
        }
        let mut bytes = Vec::new();
        write_spz(&cloud, true, &mut bytes).unwrap();
        let (back, antialiased) = read_spz(&bytes).unwrap();
        assert!(antialiased);
        assert_eq!(back.len(), 2);
        assert_eq!(back.sh_rest_count, 9);
        for i in 0..2 {
            for k in 0..3 {
                assert!((back.positions[i][k] - cloud.positions[i][k]).abs() < 1e-3);
                assert!((back.scales[i][k] - cloud.scales[i][k]).abs() < 0.04);
                assert!((back.sh_dc[i][k] - cloud.sh_dc[i][k]).abs() < 0.03);
            }
            assert!((back.opacities[i] - cloud.opacities[i]).abs() < 0.05);
            let [w, x, y, z] = back.rotations[i];
            let [w0, x0, y0, z0] = cloud.rotations[i];
            let dot = w * w0 + x * x0 + y * y0 + z * z0;
            assert!(dot.abs() > 0.999, "rotation {i}");
            for k in 0..9 {
                assert!((back.sh_rest[i * 9 + k] - cloud.sh_rest[i * 9 + k]).abs() < 0.01);
            }
        }
    }
}
