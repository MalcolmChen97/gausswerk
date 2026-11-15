//! PlayCanvas SOG ("spatially ordered Gaussians"): a zip of `meta.json` and
//! lossless WebP images, one pixel per splat (row-major, splat `i` at
//! `(i % width, i / width)`) in every image but the SH palette.
//!
//! Version 2 (`"version": 2`, what SuperSplat and splat-transform write):
//! - `means_l` / `means_u`: low and high bytes of 16-bit positions per axis,
//!   spread between `mins` and `maxs` after a symmetric log transform
//!   (`sign(x) · ln(|x| + 1)`), which gives more precision near the origin.
//! - `quats`: "smallest three" in RGB, `252 +` the dropped component's index
//!   (in w, x, y, z order) in alpha.
//! - `scales`: an index into a 256-entry codebook of log scales per axis.
//! - `sh0`: an index into a 256-entry codebook of SH DC values per channel,
//!   opacity (after the sigmoid) in alpha.
//! - `shN` (optional): a palette of up to 65536 sets of higher-order SH
//!   (`centroids`: 64 entries per row, one pixel per coefficient holding an
//!   index into a 256-entry codebook per channel) and a 16-bit palette index
//!   per splat (`labels`, red + green · 256).
//!
//! Version 1 (no `version`, an early SuperSplat format) has the same images,
//! but scales, colors and SH are spread linearly between per-file `mins` and
//! `maxs` instead of codebooks.
//!
//! Values are stored in PLY axes, as in the PLY the file was made from.
//! Spec: <https://developer.playcanvas.com/user-manual/gaussian-splatting/formats/sog/>.

use std::io::{Cursor, Read};

use gw_core::SplatCloud;
use rayon::prelude::*;
use serde::Deserialize;
use zip::ZipArchive;

use crate::IoError;

mod cluster;
mod write;

pub use write::write_sog;

const META: &str = "meta.json";

/// Higher-order SH coefficients per channel for a number of SH bands.
const SH_COEFFICIENTS: [usize; 4] = [0, 3, 8, 15];

/// Palette entries per row of the SH centroids image.
const PALETTE_ROW: usize = 64;

#[derive(Deserialize)]
struct Files {
    files: Vec<String>,
}

#[derive(Deserialize)]
struct Means {
    mins: [f32; 3],
    maxs: [f32; 3],
    files: Vec<String>,
    /// v1: `[count, 3]`.
    shape: Option<[usize; 2]>,
}

#[derive(Deserialize)]
struct Codebook {
    codebook: Vec<f32>,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct MetaV2 {
    count: usize,
    /// `"antialiased"` (Mip-Splatting) or `"2dgs"`.
    model: Option<String>,
    means: Means,
    scales: Codebook,
    quats: Files,
    sh0: Codebook,
    #[serde(rename = "shN")]
    sh_n: Option<ShNV2>,
}

#[derive(Deserialize)]
struct ShNV2 {
    /// Palette entries.
    count: usize,
    bands: usize,
    codebook: Vec<f32>,
    files: Vec<String>,
}

/// Per-channel ranges (serde only reads arrays of a fixed size, not a
/// generic one, so these are checked by [`Range::check`]).
#[derive(Deserialize)]
struct Range {
    mins: Vec<f32>,
    maxs: Vec<f32>,
    files: Vec<String>,
}

impl Range {
    fn check(&self, channels: usize, property: &str) -> Result<(), IoError> {
        if self.mins.len() < channels || self.maxs.len() < channels {
            return Err(IoError::Invalid(format!(
                "SOG {property} needs {channels} mins and maxs"
            )));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct MetaV1 {
    means: Means,
    scales: Range,
    quats: Files,
    /// Colors and opacity (before the sigmoid).
    sh0: Range,
    #[serde(rename = "shN")]
    sh_n: Option<ShNV1>,
}

/// One range for all SH coefficients.
#[derive(Deserialize)]
struct ShNV1 {
    mins: f32,
    maxs: f32,
    files: Vec<String>,
}

/// Whether `data` is a SOG file: a zip with a `meta.json`.
pub fn is_sog(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04")
        && ZipArchive::new(Cursor::new(data)).is_ok_and(|zip| zip.index_for_name(META).is_some())
}

/// An image decoded to RGBA.
struct Image {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Image {
    fn pixel(&self, i: usize) -> [u8; 4] {
        self.rgba[i * 4..i * 4 + 4].try_into().unwrap()
    }
}

/// The files of a SOG zip, read on demand.
struct Archive<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// The file's length.
    len: usize,
}

impl Archive<'_> {
    fn bytes(&mut self, name: &str) -> Result<Vec<u8>, IoError> {
        let mut file = self
            .zip
            .by_name(name)
            .map_err(|e| IoError::Invalid(format!("SOG file {name}: {e}")))?;
        let mut bytes = Vec::with_capacity(crate::zip_entry_capacity(file.size(), self.len));
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Decodes the images `names` (in parallel: big scenes have several
    /// megapixels each). Each must have at least `count` pixels, except
    /// those after `checked`.
    fn images(
        &mut self,
        names: &[&String],
        count: usize,
        checked: usize,
    ) -> Result<Vec<Image>, IoError> {
        let mut jobs = Vec::with_capacity(names.len());
        for name in names {
            jobs.push((name.as_str(), self.bytes(name)?, None));
        }
        jobs.par_iter_mut().for_each(|(name, bytes, out)| {
            *out = Some(
                image::load_from_memory(bytes)
                    .map_err(|e| IoError::Invalid(format!("SOG image {name}: {e}")))
                    .map(|image| {
                        let rgba = image.into_rgba8();
                        Image {
                            width: rgba.width() as usize,
                            height: rgba.height() as usize,
                            rgba: rgba.into_raw(),
                        }
                    }),
            );
        });
        jobs.into_iter()
            .enumerate()
            .map(|(k, (name, _, image))| {
                let image = image.expect("every job ran")?;
                if k < checked && image.width * image.height < count {
                    return Err(IoError::Invalid(format!(
                        "SOG image {name} has fewer pixels than splats"
                    )));
                }
                Ok(image)
            })
            .collect()
    }
}

/// The `k`th file of a property, by its order in `files`.
fn file<'a>(files: &'a [String], k: usize, property: &str) -> Result<&'a String, IoError> {
    files
        .get(k)
        .ok_or_else(|| IoError::Invalid(format!("SOG {property} is missing a file")))
}

/// Reads a SOG file. Returns the splats and whether the scene was trained
/// with anti-aliasing (Mip-Splatting).
pub fn read_sog(data: &[u8]) -> Result<(SplatCloud, bool), IoError> {
    let mut archive = Archive {
        zip: ZipArchive::new(Cursor::new(data))
            .map_err(|e| IoError::Invalid(format!("zip: {e}")))?,
        len: data.len(),
    };
    let meta: serde_json::Value = serde_json::from_slice(&archive.bytes(META)?)
        .map_err(|e| IoError::Invalid(format!("SOG {META}: {e}")))?;
    let parse_error = |e: serde_json::Error| IoError::Invalid(format!("SOG {META}: {e}"));
    match meta.get("version").and_then(|v| v.as_u64()) {
        None => read_v1(
            &mut archive,
            serde_json::from_value(meta).map_err(parse_error)?,
        ),
        Some(2) => read_v2(
            &mut archive,
            serde_json::from_value(meta).map_err(parse_error)?,
        ),
        Some(v) => Err(IoError::Unsupported(format!("SOG version {v}"))),
    }
}

/// Inverse of the symmetric log transform `sign(x) · ln(|x| + 1)`.
fn inverse_log_transform(v: f32) -> f32 {
    (v.abs().exp() - 1.0).copysign(v)
}

fn positions(cloud: &mut SplatCloud, means: &Means, low: &Image, high: &Image, count: usize) {
    for i in 0..count {
        let (l, h) = (low.pixel(i), high.pixel(i));
        cloud.positions.push(std::array::from_fn(|k| {
            let q = (l[k] as u16 | (h[k] as u16) << 8) as f32 / 65535.0;
            inverse_log_transform(means.mins[k] + (means.maxs[k] - means.mins[k]) * q)
        }));
    }
}

/// Unpacks "smallest three": the three kept components (w, x, y, z order,
/// in ±1/√2) in RGB, `252 +` the dropped one's index in alpha. Returns
/// `[w, x, y, z]`.
fn unpack_quat(p: [u8; 4]) -> [f32; 4] {
    let Some(largest) = p[3].checked_sub(252).filter(|&m| m < 4).map(usize::from) else {
        return [1.0, 0.0, 0.0, 0.0];
    };
    let mut q = [0.0f32; 4];
    let mut kept = p[..3]
        .iter()
        .map(|&v| (v as f32 / 255.0 * 2.0 - 1.0) * std::f32::consts::FRAC_1_SQRT_2);
    for (k, c) in q.iter_mut().enumerate() {
        if k != largest {
            *c = kept.next().unwrap();
        }
    }
    let sum: f32 = q.iter().map(|c| c * c).sum();
    q[largest] = (1.0 - sum).max(0.0).sqrt();
    q
}

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// Looks up a codebook entry; an index past its end reads 0.
fn entry(codebook: &[f32], index: u8) -> f32 {
    codebook.get(index as usize).copied().unwrap_or(0.0)
}

/// Pushes the higher-order SH of each splat: the palette entry its label
/// picks, each byte turned to a value by `value`.
fn sh_rest(
    cloud: &mut SplatCloud,
    centroids: &Image,
    labels: &Image,
    count: usize,
    coefficients: usize,
    palette: usize,
    value: impl Fn(u8) -> f32,
) {
    for i in 0..count {
        let [r, g, _, _] = labels.pixel(i);
        let label = r as usize | (g as usize) << 8;
        let (row, column) = (label / PALETTE_ROW, label % PALETTE_ROW * coefficients);
        let start = cloud.sh_rest.len();
        cloud.sh_rest.resize(start + coefficients * 3, 0.0);
        if label >= palette || row >= centroids.height || column + coefficients > centroids.width {
            continue;
        }
        // Channel-major, as in PLY: all red coefficients, then green, then blue.
        let rest = &mut cloud.sh_rest[start..];
        for j in 0..coefficients {
            let p = centroids.pixel(row * centroids.width + column + j);
            for c in 0..3 {
                rest[c * coefficients + j] = value(p[c]);
            }
        }
    }
}

fn read_v2(archive: &mut Archive<'_>, meta: MetaV2) -> Result<(SplatCloud, bool), IoError> {
    let count = meta.count;
    let sh = meta.sh_n.as_ref().filter(|sh| (1..=3).contains(&sh.bands));
    let coefficients = sh.map_or(0, |sh| SH_COEFFICIENTS[sh.bands]);
    let mut names = vec![
        file(&meta.means.files, 0, "means")?,
        file(&meta.means.files, 1, "means")?,
        file(&meta.quats.files, 0, "quats")?,
        file(&meta.scales.files, 0, "scales")?,
        file(&meta.sh0.files, 0, "sh0")?,
    ];
    if let Some(sh) = sh {
        // Labels are checked against the count; centroids hold the palette.
        names.push(file(&sh.files, 1, "shN")?);
        names.push(file(&sh.files, 0, "shN")?);
    }
    let images = archive.images(&names, count, names.len().min(6))?;

    let mut cloud = SplatCloud::with_capacity(count, coefficients * 3);
    positions(&mut cloud, &meta.means, &images[0], &images[1], count);
    for i in 0..count {
        cloud.rotations.push(unpack_quat(images[2].pixel(i)));
        let s = images[3].pixel(i);
        cloud
            .scales
            .push([0, 1, 2].map(|k| entry(&meta.scales.codebook, s[k])));
        let c = images[4].pixel(i);
        cloud
            .sh_dc
            .push([0, 1, 2].map(|k| entry(&meta.sh0.codebook, c[k])));
        cloud.opacities.push(logit(c[3] as f32 / 255.0));
    }
    if let Some(sh) = sh {
        let centroids = &images[6];
        if centroids.width != PALETTE_ROW * coefficients {
            return Err(IoError::Invalid(format!(
                "SOG SH palette is {} pixels wide, not {} for {} bands",
                centroids.width,
                PALETTE_ROW * coefficients,
                sh.bands
            )));
        }
        sh_rest(
            &mut cloud,
            centroids,
            &images[5],
            count,
            coefficients,
            sh.count,
            |b| entry(&sh.codebook, b),
        );
    }
    Ok((cloud, meta.model.as_deref() == Some("antialiased")))
}

fn read_v1(archive: &mut Archive<'_>, meta: MetaV1) -> Result<(SplatCloud, bool), IoError> {
    let count = meta
        .means
        .shape
        .ok_or_else(|| IoError::Invalid("SOG means without a shape".into()))?[0];
    meta.scales.check(3, "scales")?;
    meta.sh0.check(4, "sh0")?;
    let mut names = vec![
        file(&meta.means.files, 0, "means")?,
        file(&meta.means.files, 1, "means")?,
        file(&meta.quats.files, 0, "quats")?,
        file(&meta.scales.files, 0, "scales")?,
        file(&meta.sh0.files, 0, "sh0")?,
    ];
    if let Some(sh) = &meta.sh_n {
        names.push(file(&sh.files, 1, "shN")?);
        names.push(file(&sh.files, 0, "shN")?);
    }
    let images = archive.images(&names, count, names.len().min(6))?;
    let lerp = |min: f32, max: f32, b: u8| min + (max - min) * (b as f32 / 255.0);

    // v1 says the SH bands only by the palette's width.
    let coefficients = match images.get(6).map(|c| c.width) {
        None => 0,
        Some(192) => 3,
        Some(512) => 8,
        Some(960) => 15,
        Some(w) => {
            return Err(IoError::Invalid(format!(
                "SOG SH palette is {w} pixels wide (expected 192, 512 or 960)"
            )));
        }
    };
    let mut cloud = SplatCloud::with_capacity(count, coefficients * 3);
    positions(&mut cloud, &meta.means, &images[0], &images[1], count);
    let (scales, colors) = (&meta.scales, &meta.sh0);
    for i in 0..count {
        cloud.rotations.push(unpack_quat(images[2].pixel(i)));
        let s = images[3].pixel(i);
        cloud
            .scales
            .push([0, 1, 2].map(|k| lerp(scales.mins[k], scales.maxs[k], s[k])));
        let c = images[4].pixel(i);
        cloud
            .sh_dc
            .push([0, 1, 2].map(|k| lerp(colors.mins[k], colors.maxs[k], c[k])));
        cloud
            .opacities
            .push(lerp(colors.mins[3], colors.maxs[3], c[3]));
    }
    if let Some(sh) = &meta.sh_n
        && coefficients > 0
    {
        let centroids = &images[6];
        let palette = centroids.width / coefficients * centroids.height;
        sh_rest(
            &mut cloud,
            centroids,
            &images[5],
            count,
            coefficients,
            palette,
            |b| lerp(sh.mins, sh.maxs, b),
        );
    }
    Ok((cloud, false))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn webp(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        image_webp::WebPEncoder::new(&mut out)
            .encode(rgba, width, height, image_webp::ColorType::Rgba8)
            .unwrap();
        out
    }

    fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// A 2×1 v2 file built by hand from the spec, independent of the writer.
    #[test]
    fn reads_v2_by_the_spec() {
        let mut codebook: Vec<f32> = (0..256).map(|i| i as f32 * 0.01 - 1.0).collect();
        codebook[7] = -4.5;
        let meta = serde_json::json!({
            "version": 2,
            "count": 2,
            "model": "antialiased",
            "means": { "mins": [-1.0, 0.0, 0.0], "maxs": [1.0, 2.0, 0.0], "files": ["l.webp", "u.webp"] },
            "scales": { "codebook": codebook, "files": ["s.webp"] },
            "quats": { "files": ["q.webp"] },
            "sh0": { "codebook": codebook, "files": ["c.webp"] },
            "shN": { "count": 2, "bands": 1, "codebook": codebook, "files": ["cen.webp", "lab.webp"] },
        });
        // Splat 0: x at the bottom of its range, y at the top. Splat 1: x
        // halfway (0x8000 / 65535 of the way), y at 0.
        let low = webp(2, 1, &[0, 0xff, 0, 255, 0x00, 0, 0, 255]);
        let high = webp(2, 1, &[0, 0xff, 0, 255, 0x80, 0, 0, 255]);
        // Splat 0: w dropped, x = y = z ≈ 0. Splat 1: x dropped.
        let quats = webp(2, 1, &[128, 128, 128, 252, 128, 128, 128, 253]);
        let scales = webp(2, 1, &[7, 100, 200, 255, 0, 0, 0, 255]);
        let colors = webp(2, 1, &[100, 150, 7, 255, 0, 0, 0, 0]);
        // Two palette entries of three coefficients, 64 entries per row.
        let mut centroids = vec![0u8; 64 * 3 * 4];
        for j in 0..3u8 {
            // Entry 1, coefficient j: r = 10 + j, g = 20 + j, b = 30 + j.
            let at = (3 + j as usize) * 4;
            centroids[at..at + 4].copy_from_slice(&[10 + j, 20 + j, 30 + j, 255]);
        }
        let centroids = webp(64 * 3, 1, &centroids);
        let labels = webp(2, 1, &[1, 0, 0, 255, 0, 0, 0, 255]);
        let data = zip(&[
            (META, meta.to_string().into_bytes()),
            ("l.webp", low),
            ("u.webp", high),
            ("q.webp", quats),
            ("s.webp", scales),
            ("c.webp", colors),
            ("cen.webp", centroids),
            ("lab.webp", labels),
        ]);
        assert!(is_sog(&data));
        let (cloud, antialiased) = read_sog(&data).unwrap();
        assert!(antialiased);
        let e = std::f32::consts::E;
        let near = |a: f32, b: f32| (a - b).abs() < 1e-2;
        let [x, y, z] = cloud.positions[0];
        assert!(
            near(x, -(e - 1.0)) && near(y, e * e - 1.0) && near(z, 0.0),
            "{x} {y} {z}"
        );
        assert!(
            near(cloud.positions[1][0], 0.0),
            "{}",
            cloud.positions[1][0]
        );
        let r0 = cloud.rotations[0];
        assert!(near(r0[0], 1.0) && near(r0[1], 0.0), "{r0:?}");
        assert!(near(cloud.rotations[1][1], 1.0), "{:?}", cloud.rotations[1]);
        assert_eq!(cloud.scales[0], [-4.5, codebook[100], codebook[200]]);
        assert_eq!(cloud.sh_dc[0], [codebook[100], codebook[150], -4.5]);
        assert!(cloud.opacities[0] > 10.0 && cloud.opacities[1] < -10.0);
        assert_eq!(cloud.sh_rest_count, 9);
        // Channel-major: red coefficients 0..3, then green, then blue.
        let expected = [10, 11, 12, 20, 21, 22, 30, 31, 32].map(|i| codebook[i]);
        assert_eq!(&cloud.sh_rest[..9], &expected);
        assert_eq!(&cloud.sh_rest[9..], &[codebook[0]; 9]);
    }

    #[test]
    fn reads_v1() {
        let meta = serde_json::json!({
            "means": { "shape": [1, 3], "mins": [0.0, 0.0, 0.0], "maxs": [1.0, 1.0, 1.0], "files": ["l.webp", "u.webp"] },
            "scales": { "mins": [-10.0, -10.0, -10.0], "maxs": [0.0, 0.0, 0.0], "files": ["s.webp"] },
            "quats": { "files": ["q.webp"] },
            "sh0": { "mins": [0.0, 0.0, 0.0, -5.0], "maxs": [1.0, 1.0, 1.0, 5.0], "files": ["c.webp"] },
            "shN": { "mins": -1.0, "maxs": 1.0, "files": ["cen.webp", "lab.webp"] },
        });
        let pixel = |p: [u8; 4]| webp(1, 1, &p);
        let data = zip(&[
            (META, meta.to_string().into_bytes()),
            ("l.webp", pixel([0xff, 0, 0, 255])),
            ("u.webp", pixel([0xff, 0, 0, 255])),
            ("q.webp", pixel([128, 128, 128, 252])),
            ("s.webp", pixel([255, 0, 0, 255])),
            ("c.webp", pixel([255, 0, 0, 255])),
            ("cen.webp", webp(192, 1, &[255; 192 * 4])),
            ("lab.webp", pixel([0, 0, 0, 255])),
        ]);
        let (cloud, _) = read_sog(&data).unwrap();
        assert!((cloud.positions[0][0] - (std::f32::consts::E - 1.0)).abs() < 1e-3);
        assert_eq!(cloud.scales[0], [0.0, -10.0, -10.0]);
        assert_eq!(cloud.sh_dc[0], [1.0, 0.0, 0.0]);
        assert_eq!(cloud.opacities[0], 5.0);
        assert_eq!(cloud.sh_rest, vec![1.0; 9]);
    }

    fn test_cloud(n: usize, sh_rest_count: usize) -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(n, sh_rest_count);
        let t = |i: usize, k: f32| (i as f32 * 0.618_034 * k).fract();
        for i in 0..n {
            cloud
                .positions
                .push([t(i, 1.0) * 20.0 - 10.0, t(i, 2.0) * 3.0, -t(i, 3.0) * 50.0]);
            cloud
                .scales
                .push([-3.0 - t(i, 4.0), -4.0 + t(i, 5.0), -2.0]);
            let q = glam::Quat::from_euler(glam::EulerRot::XYZ, t(i, 6.0) * 6.0, 0.3, -t(i, 7.0));
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(t(i, 8.0) * 8.0 - 4.0);
            cloud.sh_dc.push([t(i, 9.0) - 0.5, 1.2, -t(i, 10.0)]);
            // Five distinct SH sets, which a palette holds exactly.
            cloud.sh_rest.extend(
                (0..sh_rest_count).map(|k| ((i % 5) as f32 - 2.0) * 0.05 + k as f32 * 0.001),
            );
        }
        cloud
    }

    fn sigmoid(x: f32) -> f32 {
        1.0 / (1.0 + (-x).exp())
    }

    #[test]
    fn write_then_read() {
        let cloud = test_cloud(3000, 45);
        let mut bytes = Vec::new();
        write_sog(&cloud, true, &mut bytes).unwrap();
        assert!(is_sog(&bytes));
        let (back, antialiased) = read_sog(&bytes).unwrap();
        assert!(antialiased);
        assert_eq!((back.len(), back.sh_rest_count), (cloud.len(), 45));
        // The writer puts splats in Morton order.
        let order = write::morton_order(&cloud.positions);
        let (a, b) = (&cloud, &back);
        for (t, &i) in order.iter().enumerate() {
            let i = i as usize;
            for k in 0..3 {
                // 16 bits over the log range: a few thousandths at |x| = 50.
                assert!(
                    (a.positions[i][k] - b.positions[t][k]).abs() < 5e-3,
                    "position {i}"
                );
                assert!((a.scales[i][k] - b.scales[t][k]).abs() < 0.02, "scale {i}");
                assert!((a.sh_dc[i][k] - b.sh_dc[t][k]).abs() < 0.02, "color {i}");
            }
            let opacity = sigmoid(a.opacities[i]) - sigmoid(b.opacities[t]);
            assert!(opacity.abs() < 0.005, "opacity {i}");
            let dot: f32 = (0..4).map(|k| a.rotations[i][k] * b.rotations[t][k]).sum();
            assert!(dot.abs() > 0.999, "rotation {i}");
            for k in 0..45 {
                let (x, y) = (a.sh_rest[i * 45 + k], b.sh_rest[t * 45 + k]);
                assert!((x - y).abs() < 0.005, "sh {i}/{k}: {x} vs {y}");
            }
        }
    }

    #[test]
    fn writes_without_sh_and_empty() {
        for n in [0, 1, 17] {
            let cloud = test_cloud(n, 0);
            let mut bytes = Vec::new();
            write_sog(&cloud, false, &mut bytes).unwrap();
            let (back, antialiased) = read_sog(&bytes).unwrap();
            assert!(!antialiased);
            assert_eq!((back.len(), back.sh_rest_count), (n, 0));
        }
    }
}
