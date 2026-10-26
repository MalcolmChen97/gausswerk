//! Writing SOG version 2, as splat-transform does: splats in Morton order
//! (neighbours in space are neighbours in the images, which compress
//! better), shared codebooks for scales and colors, and a k-means palette
//! for higher-order SH.

use std::io::{Cursor, Write};
use std::sync::Mutex;

use gw_core::SplatCloud;
use gw_core::meshing::parallel::parallel;
use image_webp::{ColorType, EncoderParams, WebPEncoder};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::cluster::{cluster, quantize_1d};
use super::{META, PALETTE_ROW, SH_COEFFICIENTS};
use crate::IoError;

/// WebP images are at most 16383 pixels on a side.
const MAX_SIDE: usize = 16383;

/// The symmetric log transform: more precision near the origin.
fn log_transform(v: f32) -> f32 {
    v.abs().ln_1p().copysign(v)
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Spreads the low 10 bits of `v` out to every third bit.
fn spread_bits(v: u32) -> u32 {
    let mut v = v & 0x3ff;
    v = (v | (v << 16)) & 0x0300_00ff;
    v = (v | (v << 8)) & 0x0300_f00f;
    v = (v | (v << 4)) & 0x030c_30c3;
    (v | (v << 2)) & 0x0924_9249
}

/// Splat indices in Morton (Z-curve) order of their positions.
pub(super) fn morton_order(positions: &[[f32; 3]]) -> Vec<u32> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in positions {
        for k in 0..3 {
            if p[k].is_finite() {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let mut keyed: Vec<(u32, u32)> = positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let cell = |k: usize| {
                let t = (p[k] - lo[k]) / (hi[k] - lo[k]);
                // NaN (and an empty range) saturate to 0.
                (t * 1023.0) as u32
            };
            let key = spread_bits(cell(0)) | spread_bits(cell(1)) << 1 | spread_bits(cell(2)) << 2;
            (key, i as u32)
        })
        .collect();
    keyed.sort_unstable();
    keyed.into_iter().map(|(_, i)| i).collect()
}

/// "Smallest three": the three smaller components of `[w, x, y, z]` mapped
/// from ±1/√2 to bytes, `252 +` the largest one's index.
fn pack_quat(q: [f32; 4]) -> [u8; 4] {
    let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    if length.is_nan() || length <= 0.0 {
        return [128, 128, 128, 252];
    }
    let largest = (0..4)
        .max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs()))
        .unwrap();
    // q and -q are the same rotation: make the dropped component positive.
    let sign = if q[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut out = [0, 0, 0, 252 + largest as u8];
    let kept = (0..4).filter(|&k| k != largest);
    for (o, k) in out.iter_mut().zip(kept) {
        let v = q[k] / length * sign * std::f32::consts::SQRT_2;
        *o = ((v * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// An RGBA image being filled in.
struct Image {
    name: &'static str,
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    encoded: Vec<u8>,
}

impl Image {
    fn new(name: &'static str, width: usize, height: usize) -> Self {
        Self {
            name,
            width,
            height,
            rgba: vec![0; width * height * 4],
            encoded: Vec::new(),
        }
    }

    fn set(&mut self, i: usize, pixel: [u8; 4]) {
        self.rgba[i * 4..i * 4 + 4].copy_from_slice(&pixel);
    }

    fn encode(&mut self) -> Result<(), IoError> {
        let mut encoder = WebPEncoder::new(&mut self.encoded);
        // WebP's predictor transform (coding each pixel as the difference
        // from a guess made from its neighbours) made every image bigger,
        // positions included: 293 MB rather than 283 for a 20M-splat scene.
        let mut params = EncoderParams::default();
        params.use_predictor_transform = false;
        encoder.set_params(params);
        encoder
            .encode(
                &self.rgba,
                self.width as u32,
                self.height as u32,
                ColorType::Rgba8,
            )
            .map_err(|e| IoError::Invalid(format!("WebP: {e}")))
    }
}

/// The number of palette entries splat-transform uses for `n` splats: 64Ki
/// from 64Ki splats up, fewer (a power of two) for smaller scenes.
fn palette_size(n: usize) -> usize {
    let size = if n < 1024 {
        n
    } else {
        (1usize << (n / 1024).ilog2()).min(64) * 1024
    };
    size.max(1)
}

/// Writes `cloud` as a SOG file (version 2, zipped). `antialiased` is
/// recorded as the splat model.
pub fn write_sog(
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl Write,
) -> Result<(), IoError> {
    let n = cloud.len();
    let width = ((n as f64).sqrt() / 4.0).ceil() as usize * 4;
    let width = width.max(4);
    let height = (n.div_ceil(width).div_ceil(4) * 4).max(4);
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(IoError::Unsupported(format!(
            "SOG holds at most about 268 million splats, not {n}"
        )));
    }
    let order = morton_order(&cloud.positions);

    // Positions: 16 bits per axis between the log-transformed extremes.
    let mut mins = [f32::INFINITY; 3];
    let mut maxs = [f32::NEG_INFINITY; 3];
    for p in &cloud.positions {
        for k in 0..3 {
            let v = log_transform(p[k]);
            if v.is_finite() {
                mins[k] = mins[k].min(v);
                maxs[k] = maxs[k].max(v);
            }
        }
    }
    if n == 0 {
        (mins, maxs) = ([0.0; 3], [0.0; 3]);
    }
    let mut means_l = Image::new("means_l.webp", width, height);
    let mut means_u = Image::new("means_u.webp", width, height);
    let mut quats = Image::new("quats.webp", width, height);
    for (t, &i) in order.iter().enumerate() {
        let p = cloud.positions[i as usize];
        let q: [u16; 3] = std::array::from_fn(|k| {
            let range = maxs[k] - mins[k];
            let v = if range > 0.0 {
                (log_transform(p[k]) - mins[k]) / range
            } else {
                0.0
            };
            (v * 65535.0).round().clamp(0.0, 65535.0) as u16
        });
        means_l.set(t, [q[0] as u8, q[1] as u8, q[2] as u8, 255]);
        means_u.set(
            t,
            [(q[0] >> 8) as u8, (q[1] >> 8) as u8, (q[2] >> 8) as u8, 255],
        );
        quats.set(t, pack_quat(cloud.rotations[i as usize]));
    }

    // Scales and colors: one 256-entry codebook for all three axes or
    // channels each.
    let (scale_codebook, scale_labels) = quantize_1d(cloud.scales.as_flattened());
    let (color_codebook, color_labels) = quantize_1d(cloud.sh_dc.as_flattened());
    let mut scales = Image::new("scales.webp", width, height);
    let mut sh0 = Image::new("sh0.webp", width, height);
    for (t, &i) in order.iter().enumerate() {
        let i = i as usize;
        let s = &scale_labels[i * 3..i * 3 + 3];
        scales.set(t, [s[0], s[1], s[2], 255]);
        let c = &color_labels[i * 3..i * 3 + 3];
        let alpha = (sigmoid(cloud.opacities[i]) * 255.0).round() as u8;
        sh0.set(t, [c[0], c[1], c[2], alpha]);
    }
    let mut images = vec![means_l, means_u, scales, quats, sh0];

    // Higher-order SH: a palette of coefficient sets, each splat's index into
    // it, and a codebook for the palette's values.
    let per_channel = cloud.sh_rest_count / 3;
    let bands = SH_COEFFICIENTS
        .iter()
        .rposition(|&c| c <= per_channel)
        .unwrap_or(0);
    let mut sh_meta = None;
    if bands > 0 && n > 0 {
        let coefficients = SH_COEFFICIENTS[bands];
        let dim = coefficients * 3;
        // The first `coefficients` of each channel, channel-major.
        let mut points = Vec::with_capacity(n * dim);
        for rest in cloud.sh_rest.chunks_exact(cloud.sh_rest_count) {
            for c in 0..3 {
                points.extend_from_slice(&rest[c * per_channel..c * per_channel + coefficients]);
            }
        }
        let (centroids, labels) = cluster(&points, dim, palette_size(n));
        drop(points);
        let palette = centroids.len() / dim;
        let (codebook, values) = quantize_1d(&centroids);

        let mut centroid_image = Image::new(
            "shN_centroids.webp",
            PALETTE_ROW * coefficients,
            palette.div_ceil(PALETTE_ROW),
        );
        for entry in 0..palette {
            let v = &values[entry * dim..(entry + 1) * dim];
            for j in 0..coefficients {
                let pixel = [v[j], v[coefficients + j], v[2 * coefficients + j], 255];
                centroid_image.set(entry * coefficients + j, pixel);
            }
        }
        let mut label_image = Image::new("shN_labels.webp", width, height);
        for (t, &i) in order.iter().enumerate() {
            let label = labels[i as usize];
            label_image.set(t, [label as u8, (label >> 8) as u8, 0, 255]);
        }
        sh_meta = Some(serde_json::json!({
            "count": palette,
            "bands": bands,
            "codebook": codebook,
            "files": [centroid_image.name, label_image.name],
        }));
        images.push(centroid_image);
        images.push(label_image);
    }

    // The threads share the closure, so it can't assign to a plain local.
    let failed = Mutex::new(None);
    let _ = parallel(&mut images, |image| {
        if let Err(e) = image.encode() {
            *failed.lock().unwrap() = Some(e);
        }
        Ok(())
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }

    let mut meta = serde_json::json!({
        "version": 2,
        "asset": { "generator": concat!("Gausswerk ", env!("CARGO_PKG_VERSION")) },
        "count": n,
        "means": { "mins": mins, "maxs": maxs, "files": [images[0].name, images[1].name] },
        "scales": { "codebook": scale_codebook, "files": [images[2].name] },
        "quats": { "files": [images[3].name] },
        "sh0": { "codebook": color_codebook, "files": [images[4].name] },
    });
    if antialiased {
        meta["model"] = "antialiased".into();
    }
    if let Some(sh) = sh_meta {
        meta["shN"] = sh;
    }

    // `out` can't seek, which a zip writer needs: build it in memory (it's
    // the compressed size). WebP is compressed already: store it.
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let zip_error = |e: zip::result::ZipError| IoError::Invalid(format!("zip: {e}"));
    zip.start_file(META, SimpleFileOptions::default())
        .map_err(zip_error)?;
    zip.write_all(meta.to_string().as_bytes())?;
    for image in &images {
        zip.start_file(image.name, stored).map_err(zip_error)?;
        zip.write_all(&image.encoded)?;
    }
    out.write_all(&zip.finish().map_err(zip_error)?.into_inner())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morton_bits() {
        assert_eq!(spread_bits(0b111), 0b1001001);
        assert_eq!(spread_bits(0x3ff).count_ones(), 10);
    }

    #[test]
    fn palette_sizes() {
        assert_eq!(palette_size(500), 500);
        assert_eq!(palette_size(5000), 4096);
        assert_eq!(palette_size(10_000_000), 65536);
    }

    #[test]
    fn quats_round_trip() {
        for q in [
            glam::Quat::from_euler(glam::EulerRot::XYZ, 0.3, -1.2, 2.0),
            glam::Quat::from_xyzw(-0.1, 0.2, -0.9, 0.3).normalize(),
            glam::Quat::IDENTITY,
        ] {
            let [w, x, y, z] = super::super::unpack_quat(pack_quat([q.w, q.x, q.y, q.z]));
            let back = glam::Quat::from_xyzw(x, y, z, w);
            assert!(back.dot(q).abs() > 0.999, "{q} -> {back}");
        }
    }
}
