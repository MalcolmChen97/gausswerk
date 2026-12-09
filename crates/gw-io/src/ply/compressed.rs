//! PlayCanvas's compressed PLY, as SuperSplat and splat-transform write it
//! (often named `.compressed.ply`): splats in chunks of 256, each chunk's
//! bounds as floats in a `chunk` element, each splat's position, rotation,
//! scale, color and opacity quantized into four `uint`s in the `vertex`
//! element, and the higher SH bands a byte per coefficient in an `sh`
//! element: 16 bytes a splat and a byte per SH coefficient, about a
//! quarter of a 3DGS PLY's 4 per value.
//!
//! The bit layouts follow splat-transform's `decompress-ply.ts` and
//! `compressed-chunk.ts` (MIT, Copyright (c) 2011-2026 PlayCanvas Ltd.).

use gw_core::{SplatCloud, apply_filter_3d, convert_sh_rest};

use super::{Element, Format, Header, PlyError, Property, ScalarType, skip_element};

/// Splats per chunk.
const CHUNK: usize = 256;

const SH_C0: f32 = 0.282_094_8;

/// Log-scales beyond this are clamped when written, so one huge or
/// vanishing splat doesn't stretch its chunk's range for the rest.
const SCALE_LIMIT: f32 = 20.0;

/// The `chunk` properties every file has: position, then log-scale bounds.
const BOUNDS: [&str; 12] = [
    "min_x",
    "min_y",
    "min_z",
    "max_x",
    "max_y",
    "max_z",
    "min_scale_x",
    "min_scale_y",
    "min_scale_z",
    "max_scale_x",
    "max_scale_y",
    "max_scale_z",
];

/// The `chunk` properties of newer files: color bounds. Without them,
/// colors span 0–1.
const COLOR_BOUNDS: [&str; 6] = ["min_r", "min_g", "min_b", "max_r", "max_g", "max_b"];

const PACKED: [&str; 4] = [
    "packed_position",
    "packed_rotation",
    "packed_scale",
    "packed_color",
];

/// SH rest coefficients an `sh` element can hold: one, two or three bands.
const SH_COUNTS: [usize; 3] = [9, 24, 45];

/// Whether `element` is the `vertex` element of a compressed PLY.
pub(super) fn is_packed_vertex(element: &Element) -> bool {
    element.name == "vertex" && element.properties.iter().any(|p| p.name() == PACKED[0])
}

/// An element's records, and where the values read from them start in
/// each.
struct Records<'a> {
    data: &'a [u8],
    stride: usize,
    offsets: Vec<usize>,
}

impl<'a> Records<'a> {
    /// The records of `element` at the start of `body` (the rest of it is
    /// returned), reading `names`, each of type `ty`; `None` for a name
    /// the element lacks.
    fn new(
        body: &'a [u8],
        element: &Element,
        names: &[String],
        ty: ScalarType,
    ) -> Result<(Self, &'a [u8]), PlyError> {
        let mut stride = 0;
        let mut found = vec![None; names.len()];
        for p in &element.properties {
            let Property::Scalar { name, ty: found_ty } = p else {
                return Err(PlyError::UnsupportedFormat(format!(
                    "list property in compressed PLY element `{}`",
                    element.name
                )));
            };
            if let Some(i) = names.iter().position(|n| n == name) {
                if *found_ty != ty {
                    return Err(PlyError::UnsupportedFormat(format!(
                        "compressed PLY property `{name}` of type {found_ty:?}, not {ty:?}"
                    )));
                }
                found[i] = Some(stride);
            }
            stride += found_ty.size();
        }
        let offsets = found
            .into_iter()
            .zip(names)
            .map(|(offset, name)| {
                offset.ok_or_else(|| {
                    PlyError::BadHeader(format!(
                        "compressed PLY element `{}` has no `{name}`",
                        element.name
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        let len = stride
            .checked_mul(element.count)
            .ok_or(PlyError::UnexpectedEof)?;
        let data = body.get(..len).ok_or(PlyError::UnexpectedEof)?;
        Ok((
            Self {
                data,
                stride,
                offsets,
            },
            &body[len..],
        ))
    }

    /// The bytes of value `k` of record `i`.
    fn bytes<const N: usize>(&self, i: usize, k: usize) -> [u8; N] {
        let start = i * self.stride + self.offsets[k];
        self.data[start..start + N].try_into().unwrap()
    }
}

/// A compressed PLY whose header has been read: where its elements are.
pub(super) struct Compressed<'a> {
    chunks: Records<'a>,
    /// The chunks have color bounds (the last six of their values).
    color_bounds: bool,
    vertices: Records<'a>,
    /// The higher SH bands, in the order of their `f_rest_` names
    /// (channel-major, as in a 3DGS PLY).
    sh: Option<Records<'a>>,
    big_endian: bool,
    count: usize,
}

impl<'a> Compressed<'a> {
    pub(super) fn parse(data: &'a [u8], header: &Header) -> Result<Self, PlyError> {
        let big_endian = match header.format {
            Format::BinaryLittleEndian => false,
            Format::BinaryBigEndian => true,
            Format::Ascii => {
                return Err(PlyError::UnsupportedFormat("ASCII compressed PLY".into()));
            }
        };
        let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut body = &data[header.body_offset..];
        let (mut chunks, mut vertices, mut sh) = (None, None, None);
        let mut color_bounds = false;
        for element in &header.elements {
            match element.name.as_str() {
                "chunk" => {
                    color_bounds = COLOR_BOUNDS
                        .iter()
                        .all(|c| element.properties.iter().any(|p| p.name() == *c));
                    let mut names = owned(&BOUNDS);
                    if color_bounds {
                        names.extend(owned(&COLOR_BOUNDS));
                    }
                    let (records, rest) = Records::new(body, element, &names, ScalarType::F32)?;
                    chunks = Some((records, element.count));
                    body = rest;
                }
                "vertex" => {
                    let (records, rest) =
                        Records::new(body, element, &owned(&PACKED), ScalarType::U32)?;
                    vertices = Some((records, element.count));
                    body = rest;
                }
                "sh" => {
                    let names: Vec<String> = (0..element.properties.len())
                        .map(|k| format!("f_rest_{k}"))
                        .collect();
                    if !SH_COUNTS.contains(&names.len()) {
                        return Err(PlyError::UnsupportedFormat(format!(
                            "compressed PLY with {} SH coefficients",
                            names.len()
                        )));
                    }
                    let (records, rest) = Records::new(body, element, &names, ScalarType::U8)?;
                    sh = Some((records, element.count));
                    body = rest;
                }
                _ => body = skip_element(body, element, header.format)?,
            }
        }
        let missing = |name| PlyError::BadHeader(format!("compressed PLY without `{name}`"));
        let (vertices, count) = vertices.ok_or_else(|| missing("vertex"))?;
        let (chunks, chunk_count) = chunks.ok_or_else(|| missing("chunk"))?;
        if chunk_count != count.div_ceil(CHUNK) {
            return Err(PlyError::BadHeader(format!(
                "{chunk_count} chunks for {count} splats (one per {CHUNK})"
            )));
        }
        let sh = match sh {
            Some((_, n)) if n != count => {
                return Err(PlyError::BadHeader(format!(
                    "SH for {n} splats, but {count} splats"
                )));
            }
            sh => sh.map(|(records, _)| records),
        };
        Ok(Self {
            chunks,
            color_bounds,
            vertices,
            sh,
            big_endian,
            count,
        })
    }

    pub(super) fn len(&self) -> usize {
        self.count
    }

    pub(super) fn sh_rest_count(&self) -> usize {
        self.sh.as_ref().map_or(0, |sh| sh.offsets.len())
    }

    fn f32(&self, chunk: usize, k: usize) -> f32 {
        let bytes = self.chunks.bytes(chunk, k);
        if self.big_endian {
            f32::from_be_bytes(bytes)
        } else {
            f32::from_le_bytes(bytes)
        }
    }

    fn u32(&self, i: usize, k: usize) -> u32 {
        let bytes = self.vertices.bytes(i, k);
        if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    }

    /// Appends the splats to `cloud`, converting their SH to its count.
    pub(super) fn read_into(&self, cloud: &mut SplatCloud) {
        let mut rest = vec![0.0; self.sh_rest_count()];
        for chunk in 0..self.chunks.data.len() / self.chunks.stride.max(1) {
            let bound = |k| self.f32(chunk, k);
            let lerp3 = |min: usize, t: [f32; 3]| {
                [0, 1, 2].map(|a| lerp(bound(min + a), bound(min + 3 + a), t[a]))
            };
            let first = chunk * CHUNK;
            for i in first..(first + CHUNK).min(self.count) {
                cloud
                    .positions
                    .push(lerp3(0, unpack_111011(self.u32(i, 0))));
                cloud.rotations.push(unpack_rotation(self.u32(i, 1)));
                cloud.scales.push(lerp3(6, unpack_111011(self.u32(i, 2))));
                let [r, g, b, alpha] = unpack_8888(self.u32(i, 3));
                let color = if self.color_bounds {
                    lerp3(12, [r, g, b])
                } else {
                    [r, g, b]
                };
                cloud.sh_dc.push(color.map(|c| (c - 0.5) / SH_C0));
                cloud.opacities.push(logit(alpha));
                if let Some(sh) = &self.sh {
                    for (k, value) in rest.iter_mut().enumerate() {
                        *value = unpack_sh(sh.bytes::<1>(i, k)[0]);
                    }
                }
                if rest.len() == cloud.sh_rest_count {
                    cloud.sh_rest.extend_from_slice(&rest);
                } else {
                    cloud
                        .sh_rest
                        .extend(convert_sh_rest(&rest, cloud.sh_rest_count));
                }
                if let Some(filter) = cloud.filter_3d.as_mut() {
                    filter.push(0.0);
                }
            }
        }
    }
}

impl Property {
    fn name(&self) -> &str {
        match self {
            Self::Scalar { name, .. } | Self::List { name, .. } => name,
        }
    }
}

fn lerp(min: f32, max: f32, t: f32) -> f32 {
    min * (1.0 - t) + max * t
}

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// The low `bits` of `value`, as 0–1.
fn unorm(value: u32, bits: u32) -> f32 {
    let most = (1 << bits) - 1;
    (value & most) as f32 / most as f32
}

/// 0–1 as `bits` bits, rounded.
fn pack_unorm(value: f32, bits: u32) -> u32 {
    let most = ((1 << bits) - 1) as f32;
    (value * most + 0.5).floor().clamp(0.0, most) as u32
}

/// Three values of 11, 10 and 11 bits, x in the top bits.
fn unpack_111011(v: u32) -> [f32; 3] {
    [unorm(v >> 21, 11), unorm(v >> 11, 10), unorm(v, 11)]
}

fn pack_111011([x, y, z]: [f32; 3]) -> u32 {
    (pack_unorm(x, 11) << 21) | (pack_unorm(y, 10) << 11) | pack_unorm(z, 11)
}

/// Four bytes, the first in the top bits.
fn unpack_8888(v: u32) -> [f32; 4] {
    [24, 16, 8, 0].map(|shift| unorm(v >> shift, 8))
}

fn pack_8888(values: [f32; 4]) -> u32 {
    values
        .into_iter()
        .fold(0, |packed, v| (packed << 8) | pack_unorm(v, 8))
}

/// A unit quaternion's components are at most √½ apart from the largest,
/// which the format leaves out (it's the one that makes the length one):
/// the top two bits say which it is, the other three are 10 bits each,
/// from -√½..√½, in order.
fn unpack_rotation(v: u32) -> [f32; 4] {
    let three = [20, 10, 0].map(|shift| (unorm(v >> shift, 10) - 0.5) * std::f32::consts::SQRT_2);
    let largest = (v >> 30) as usize;
    let sum: f32 = three.iter().map(|c| c * c).sum();
    let mut q = [0.0; 4];
    let mut others = three.into_iter();
    for (k, c) in q.iter_mut().enumerate() {
        *c = if k == largest {
            (1.0 - sum).max(0.0).sqrt()
        } else {
            others.next().unwrap_or_default()
        };
    }
    q
}

fn pack_rotation(q: [f32; 4]) -> u32 {
    let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    let q = if length > 0.0 && length.is_finite() {
        q.map(|c| c / length)
    } else {
        [1.0, 0.0, 0.0, 0.0]
    };
    let largest = (0..4)
        .reduce(|a, b| if q[b].abs() > q[a].abs() { b } else { a })
        .unwrap_or(0);
    // q and -q are the same rotation: make the left-out one positive.
    let sign = if q[largest] < 0.0 { -1.0 } else { 1.0 };
    (0..4)
        .filter(|&k| k != largest)
        .fold(largest as u32, |packed, k| {
            (packed << 10) | pack_unorm(sign * q[k] * std::f32::consts::FRAC_1_SQRT_2 + 0.5, 10)
        })
}

/// An SH coefficient from its byte: -4..4, the ends exact.
fn unpack_sh(byte: u8) -> f32 {
    let t = match byte {
        0 => 0.0,
        255 => 1.0,
        b => (b as f32 + 0.5) / 256.0,
    };
    (t - 0.5) * 8.0
}

fn pack_sh(value: f32) -> u8 {
    // `as` saturates, and turns NaN into 0.
    ((value / 8.0 + 0.5) * 256.0) as u8
}

/// The range of the finite `values`, or `fallback` for both if none are.
fn bounds(values: impl Iterator<Item = f32>, fallback: f32) -> (f32, f32) {
    let (min, max) = values
        .filter(|v| v.is_finite())
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    if min <= max {
        (min, max)
    } else {
        (fallback, fallback)
    }
}

/// `value` within `min..max` as 0–1 (NaN as 0).
fn normalize(value: f32, (min, max): (f32, f32)) -> f32 {
    if value.is_nan() || value <= min {
        0.0
    } else if value >= max {
        1.0
    } else if max - min < 1e-5 {
        0.0
    } else {
        (value - min) / (max - min)
    }
}

/// A splat's values as the format quantizes them: log-scales clamped, the
/// Mip-Splatting filter baked in, colors from SH DC and opacity after the
/// sigmoid.
struct Splat {
    position: [f32; 3],
    log_scale: [f32; 3],
    color: [f32; 3],
    alpha: f32,
}

impl Splat {
    fn new(cloud: &SplatCloud, i: usize) -> Self {
        let mut log_scale = cloud.scales[i];
        let mut alpha = sigmoid(cloud.opacities[i]);
        if let Some(filter) = &cloud.filter_3d {
            let (scale, dim) = apply_filter_3d(log_scale, filter[i]);
            log_scale = scale.to_array().map(f32::ln);
            alpha *= dim;
        }
        let position = cloud.positions[i];
        // A splat with nowhere to be is hidden, not put at its chunk's corner.
        if !position.iter().all(|p| p.is_finite()) {
            alpha = 0.0;
        }
        Self {
            position,
            log_scale: log_scale.map(|s| s.clamp(-SCALE_LIMIT, SCALE_LIMIT)),
            color: cloud.sh_dc[i].map(|c| c * SH_C0 + 0.5),
            alpha,
        }
    }
}

/// The SH rest coefficients a compressed PLY of `cloud` holds: its own
/// bands, up to three.
fn written_sh_count(cloud: &SplatCloud) -> usize {
    SH_COUNTS
        .into_iter()
        .rev()
        .find(|&n| n <= cloud.sh_rest_count)
        .unwrap_or(0)
}

/// Writes `cloud` as a compressed PLY, in Morton order (so each chunk's
/// splats are close together and its bounds tight). `antialiased` is
/// written as splat-transform and Brush say it, in a `SplatRenderMode: mip`
/// comment. Mip-Splatting's 3D filter, which the format has no room for, is
/// baked into the scales and opacities; SH past the third band is dropped.
pub fn write_compressed_ply(
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let n = cloud.len();
    let sh_count = written_sh_count(cloud);
    let mut header =
        String::from("ply\nformat binary_little_endian 1.0\ncomment Written by Gausswerk\n");
    if antialiased {
        header += "comment SplatRenderMode: mip\n";
    }
    header += &format!("element chunk {}\n", n.div_ceil(CHUNK));
    for name in BOUNDS.iter().chain(&COLOR_BOUNDS) {
        header += &format!("property float {name}\n");
    }
    header += &format!("element vertex {n}\n");
    for name in PACKED {
        header += &format!("property uint {name}\n");
    }
    if sh_count > 0 {
        header += &format!("element sh {n}\n");
        for k in 0..sh_count {
            header += &format!("property uchar f_rest_{k}\n");
        }
    }
    header += "end_header\n";
    out.write_all(header.as_bytes())?;

    let order = cloud.morton_order();
    let chunks: Vec<&[u32]> = order.chunks(CHUNK).collect();
    // Every chunk's bounds come before the first splat, so they're found
    // first, then the splats packed in a second pass, a chunk at a time.
    let mut all_bounds = Vec::with_capacity(chunks.len());
    let mut block = Vec::with_capacity(CHUNK * 18 * 4);
    for chunk in &chunks {
        let splats: Vec<Splat> = chunk
            .iter()
            .map(|&i| Splat::new(cloud, i as usize))
            .collect();
        let axis = |a: usize, fallback, of: fn(&Splat) -> [f32; 3]| {
            bounds(splats.iter().map(|s| of(s)[a]), fallback)
        };
        let b: [(f32, f32); 9] = [
            axis(0, 0.0, |s| s.position),
            axis(1, 0.0, |s| s.position),
            axis(2, 0.0, |s| s.position),
            axis(0, -SCALE_LIMIT, |s| s.log_scale),
            axis(1, -SCALE_LIMIT, |s| s.log_scale),
            axis(2, -SCALE_LIMIT, |s| s.log_scale),
            axis(0, 0.0, |s| s.color),
            axis(1, 0.0, |s| s.color),
            axis(2, 0.0, |s| s.color),
        ];
        for group in b.chunks(3) {
            let values = group.iter().map(|r| r.0).chain(group.iter().map(|r| r.1));
            for v in values {
                block.extend(v.to_le_bytes());
            }
        }
        all_bounds.push(b);
        if block.len() >= block.capacity() {
            out.write_all(&block)?;
            block.clear();
        }
    }
    out.write_all(&block)?;

    let mut block = Vec::with_capacity(CHUNK * 16);
    for (chunk, b) in chunks.iter().zip(&all_bounds) {
        block.clear();
        for &i in *chunk {
            let i = i as usize;
            let s = Splat::new(cloud, i);
            let norm3 =
                |v: [f32; 3], first: usize| [0, 1, 2].map(|a| normalize(v[a], b[first + a]));
            let [r, g, bl] = norm3(s.color, 6);
            let packed = [
                pack_111011(norm3(s.position, 0)),
                pack_rotation(cloud.rotations[i]),
                pack_111011(norm3(s.log_scale, 3)),
                pack_8888([r, g, bl, s.alpha]),
            ];
            for v in packed {
                block.extend(v.to_le_bytes());
            }
        }
        out.write_all(&block)?;
    }

    if sh_count > 0 {
        let have = cloud.sh_rest_count;
        let mut block = Vec::with_capacity(CHUNK * sh_count);
        for chunk in &chunks {
            block.clear();
            for &i in *chunk {
                let i = i as usize;
                let rest = &cloud.sh_rest[i * have..(i + 1) * have];
                block.extend(convert_sh_rest(rest, sh_count).map(pack_sh));
            }
            out.write_all(&block)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ply::{SplatPly, read_splat_ply};

    fn cloud(n: usize, sh: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, sh);
        for i in 0..n {
            let t = i as f32;
            c.positions.push([t * 0.01, (t * 0.37).sin(), -t * 0.02]);
            c.scales
                .push([-3.0 - (t * 0.1).sin(), -4.0, -2.5 + (t * 0.2).cos()]);
            let q = glam::Quat::from_euler(glam::EulerRot::XYZ, t * 0.3, -t * 0.7, t * 1.1);
            c.rotations.push([q.w, q.x, q.y, q.z]);
            c.opacities.push((t * 0.13).sin() * 3.0);
            c.sh_dc.push([(t * 0.05).sin(), 0.5, -(t * 0.07).cos()]);
            c.sh_rest
                .extend((0..sh).map(|k| ((t + k as f32) * 0.21).sin() * 0.5));
        }
        c
    }

    fn written(cloud: &SplatCloud, antialiased: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_compressed_ply(cloud, antialiased, &mut bytes).unwrap();
        bytes
    }

    /// The splat of `back` at each of `cloud`'s, by position (the file is
    /// in Morton order).
    fn matching(cloud: &SplatCloud, back: &SplatCloud) -> Vec<usize> {
        (0..cloud.len())
            .map(|i| {
                let p = glam::Vec3::from(cloud.positions[i]);
                (0..back.len())
                    .min_by(|&a, &b| {
                        let da = p.distance(back.positions[a].into());
                        let db = p.distance(back.positions[b].into());
                        da.total_cmp(&db)
                    })
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn round_trips_within_the_quantization() {
        let cloud = cloud(600, 45);
        let bytes = written(&cloud, false);
        let ply = SplatPly::parse(&bytes).unwrap();
        assert_eq!((ply.len(), ply.sh_rest_count()), (600, 45));
        assert!(!ply.antialiased());
        let back = ply.read(&[]).unwrap().0;
        for (i, j) in matching(&cloud, &back).into_iter().enumerate() {
            let near =
                |a: &[f32], b: &[f32], tol: f32| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol);
            assert!(
                near(&cloud.positions[i], &back.positions[j], 3e-3),
                "position {i}"
            );
            assert!(near(&cloud.scales[i], &back.scales[j], 3e-3), "scale {i}");
            let (a, b) = (
                glam::Quat::from_array(cloud.rotations[i]),
                glam::Quat::from_array(back.rotations[j]),
            );
            assert!(a.dot(b).abs() > 0.9999, "rotation {i}");
            let alpha = |o: f32| sigmoid(o);
            assert!(
                (alpha(cloud.opacities[i]) - alpha(back.opacities[j])).abs() < 3e-3,
                "opacity {i}"
            );
            let color = |dc: [f32; 3]| dc.map(|c| c * SH_C0 + 0.5);
            assert!(
                near(&color(cloud.sh_dc[i]), &color(back.sh_dc[j]), 3e-3),
                "color {i}"
            );
            let rest = |c: &SplatCloud, k: usize| c.sh_rest[k * 45..(k + 1) * 45].to_vec();
            assert!(near(&rest(&cloud, i), &rest(&back, j), 0.02), "SH {i}");
        }
    }

    /// Values as splat-transform's decoder reads them, from a file built by
    /// hand: one chunk of two splats, without color bounds.
    #[test]
    fn reads_the_bit_layout() {
        let mut data = String::from("ply\nformat binary_little_endian 1.0\nelement chunk 1\n");
        for name in BOUNDS {
            data += &format!("property float {name}\n");
        }
        data += "element vertex 2\n";
        for name in PACKED {
            data += &format!("property uint {name}\n");
        }
        data += "element sh 2\n";
        for k in 0..9 {
            data += &format!("property uchar f_rest_{k}\n");
        }
        data += "end_header\n";
        let mut data = data.into_bytes();
        for v in [
            0.0f32, 0.0, 0.0, 2.0, 4.0, 8.0, -5.0, -5.0, -5.0, -1.0, -1.0, -1.0,
        ] {
            data.extend(v.to_le_bytes());
        }
        // Splat 0: everything at its lower bound, rotation identity (the
        // largest, w, is index 0; the rest 0, packed as the middle 511.5…).
        // Splat 1: everything at its upper bound.
        let mid = 512u32;
        let identity = (mid << 20) | (mid << 10) | mid;
        let splats = [
            [0u32, identity, 0, 0x0000_00ff],
            [u32::MAX, identity, u32::MAX, u32::MAX],
        ];
        for packed in splats {
            for v in packed {
                data.extend(v.to_le_bytes());
            }
        }
        data.extend([0u8; 9]);
        data.extend([255u8; 9]);

        let cloud = read_splat_ply(&data).unwrap();
        assert_eq!(cloud.positions, [[0.0, 0.0, 0.0], [2.0, 4.0, 8.0]]);
        assert_eq!(cloud.scales, [[-5.0; 3], [-1.0; 3]]);
        let w = cloud.rotations[0];
        assert!(
            (w[0] - 1.0).abs() < 1e-5 && w[1..].iter().all(|c| c.abs() < 2e-3),
            "{w:?}"
        );
        assert_eq!(cloud.sh_dc[0], [-0.5 / SH_C0; 3]);
        assert_eq!(cloud.sh_dc[1], [0.5 / SH_C0; 3]);
        assert!(cloud.opacities[1] > 10.0, "alpha 1 is opaque");
        assert_eq!(&cloud.sh_rest[..9], &[-4.0; 9]);
        assert_eq!(&cloud.sh_rest[9..], &[4.0; 9]);
    }

    #[test]
    fn says_antialiased_and_bakes_the_3d_filter() {
        let mut cloud = cloud(3, 0);
        cloud.filter_3d = Some(vec![0.05; 3]);
        let bytes = written(&cloud, true);
        let ply = SplatPly::parse(&bytes).unwrap();
        assert!(ply.antialiased() && !ply.has_filter_3d());
        let back = ply.read(&[]).unwrap().0;
        for (i, j) in matching(&cloud, &back).into_iter().enumerate() {
            let (scale, dim) = apply_filter_3d(cloud.scales[i], 0.05);
            let want = scale.to_array().map(f32::ln);
            assert!(
                want.iter()
                    .zip(back.scales[j])
                    .all(|(a, b)| (a - b).abs() < 3e-3)
            );
            let alpha = sigmoid(cloud.opacities[i]) * dim;
            assert!((alpha - sigmoid(back.opacities[j])).abs() < 3e-3);
        }
    }

    #[test]
    fn keeps_up_to_three_sh_bands() {
        assert_eq!(written_sh_count(&cloud(1, 0)), 0);
        assert_eq!(written_sh_count(&cloud(1, 9)), 9);
        assert_eq!(written_sh_count(&cloud(1, 72)), 45);
        let back = read_splat_ply(&written(&cloud(2, 72), false)).unwrap();
        assert_eq!(back.sh_rest_count, 45);
        let none = read_splat_ply(&written(&cloud(2, 0), false)).unwrap();
        assert_eq!(none.sh_rest_count, 0);
    }

    #[test]
    fn an_empty_cloud_round_trips() {
        let back = read_splat_ply(&written(&SplatCloud::with_capacity(0, 0), false)).unwrap();
        assert!(back.is_empty());
    }

    #[test]
    fn a_wrong_chunk_count_is_refused() {
        let bytes = written(&cloud(300, 0), false);
        let text =
            String::from_utf8_lossy(&bytes).replacen("element chunk 2", "element chunk 1", 1);
        assert!(matches!(
            SplatPly::parse(text.as_bytes()),
            Err(PlyError::BadHeader(_))
        ));
    }

    #[test]
    fn a_truncated_file_is_refused() {
        let bytes = written(&cloud(300, 9), false);
        let short = &bytes[..bytes.len() - 1];
        assert!(matches!(
            SplatPly::parse(short),
            Err(PlyError::UnexpectedEof)
        ));
    }

    #[test]
    fn rotations_pack_with_either_sign() {
        for q in [[0.0, 0.0, 0.0, -1.0], [-0.5, 0.5, -0.5, 0.5], [0.0; 4]] {
            let back = glam::Quat::from_array(unpack_rotation(pack_rotation(q)));
            let want = glam::Quat::from_array(if q == [0.0; 4] {
                [1.0, 0.0, 0.0, 0.0]
            } else {
                q
            });
            assert!(back.dot(want).abs() > 0.9999, "{q:?} came back as {back:?}");
        }
    }
}
