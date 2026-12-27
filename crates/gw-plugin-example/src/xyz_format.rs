//! A file format: XYZ point clouds, text lines of `x y z` with an optional
//! `r g b` color (0–255, or 0–1). Read as small round splats, so point
//! clouds can be cleaned up like splats; written as the splats' centers and
//! colors, for tools that take point clouds.
//!
//! Once registered, a format is offered by File → Open and Import (by its
//! extension, or [`SplatFormat::sniff`] for content), by dropping a file, and
//! under File → "Save visible splat layers as" if it can write.

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::SplatCloud;
use gw_plugin_api::gw_core::bounds::points_box;
use gw_plugin_api::gw_core::encoding::{rgb_to_sh_dc, sh_dc_to_rgb};
use gw_plugin_api::{Resolver, SourceFile, SplatFile, SplatFormat};

/// Points without a color are this gray.
const GRAY: Vec3 = Vec3::splat(0.7);
/// Pre-sigmoid opacity of the splats made from points: about 95 % opaque.
const OPACITY: f32 = 2.94;

pub struct XyzFormat;

impl SplatFormat for XyzFormat {
    fn name(&self) -> &str {
        "XYZ point cloud"
    }

    fn extensions(&self) -> &[&str] {
        &["xyz"]
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn read(&self, file: &SourceFile, _resolve: Resolver<'_>) -> Result<SplatFile, String> {
        let data = file.bytes()?;
        let text = std::str::from_utf8(&data).map_err(|_| "not a text file")?;
        read_points(text).map(SplatFile::new)
    }

    fn write(
        &self,
        cloud: &SplatCloud,
        _antialiased: bool,
        out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        let io = |e: std::io::Error| e.to_string();
        writeln!(out, "# x y z r g b (Gausswerk)").map_err(io)?;
        for (p, dc) in cloud.positions.iter().zip(&cloud.sh_dc) {
            let rgb = (sh_dc_to_rgb(*dc).clamp(Vec3::ZERO, Vec3::ONE) * 255.0).round();
            writeln!(
                out,
                "{} {} {} {} {} {}",
                p[0], p[1], p[2], rgb.x as u8, rgb.y as u8, rgb.z as u8
            )
            .map_err(io)?;
        }
        Ok(())
    }
}

/// The points of an XYZ file's `text`, as splats.
pub(crate) fn read_points(text: &str) -> Result<SplatCloud, String> {
    let mut points = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let values: Vec<f32> = line
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|v| !v.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| format!("line {}: not numbers", n + 1))?;
        match values[..] {
            [x, y, z] => points.push((Vec3::new(x, y, z), None)),
            [x, y, z, r, g, b, ..] => {
                points.push((Vec3::new(x, y, z), Some(Vec3::new(r, g, b))));
            }
            _ => return Err(format!("line {}: expected x y z [r g b]", n + 1)),
        }
    }
    if points.is_empty() {
        return Err("no points".into());
    }
    // Colors are 0–255 unless every one is within 0–1.
    let scale = if points
        .iter()
        .filter_map(|(_, c)| *c)
        .any(|c| c.max_element() > 1.0)
    {
        1.0 / 255.0
    } else {
        1.0
    };
    let mut cloud = SplatCloud::with_capacity(points.len(), 0);
    let size = splat_size(&points);
    for (position, color) in points {
        let color = color.map_or(GRAY, |c| (c * scale).clamp(Vec3::ZERO, Vec3::ONE));
        cloud.positions.push(position.to_array());
        // Stored as in 3DGS files: log scales, pre-sigmoid opacity.
        cloud.scales.push([size.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(OPACITY);
        cloud.sh_dc.push(rgb_to_sh_dc(color));
    }
    Ok(cloud)
}

/// A splat size (standard deviation) for points this spread out: half the
/// spacing they'd have covering their bounding box's largest face evenly
/// (scans sample surfaces).
fn splat_size(points: &[(Vec3, Option<Vec3>)]) -> f32 {
    let (min, max) = points_box(points.iter().map(|&(p, _)| p));
    let e = max - min;
    let face = (e.x * e.y).max(e.y * e.z).max(e.x * e.z);
    let spacing = (face / points.len() as f32).sqrt();
    if spacing.is_finite() && spacing > 0.0 {
        0.5 * spacing
    } else {
        0.01
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<SplatFile, String> {
        let file = SourceFile::from_bytes("a.xyz", text.as_bytes().to_vec());
        XyzFormat.read(&file, &|_| None)
    }

    #[test]
    fn reads_points_with_and_without_colors_and_writes_them_back() {
        let text = "# a comment\n0 0 0 255 0 0\n1, 0, 0, 0, 255, 0\n0 1 0\n\n1 1 0 0 0 255\n";
        let file = read(text).unwrap();
        let cloud = &file.cloud;
        assert_eq!(cloud.len(), 4);
        assert_eq!(cloud.positions[1], [1.0, 0.0, 0.0]);
        let red = sh_dc_to_rgb(cloud.sh_dc[0]);
        assert!(red.abs_diff_eq(Vec3::X, 1e-5), "{red}");
        // No color: gray.
        assert!(sh_dc_to_rgb(cloud.sh_dc[2]).abs_diff_eq(GRAY, 1e-5));
        // Four points on a unit square: half their spacing of 0.5.
        assert!((cloud.scales[0][0].exp() - 0.25).abs() < 1e-5);

        let mut out = Vec::new();
        XyzFormat.write(cloud, false, &mut out).unwrap();
        let back = read(std::str::from_utf8(&out).unwrap()).unwrap();
        assert_eq!(back.cloud.positions, cloud.positions);
        let rgb = sh_dc_to_rgb(back.cloud.sh_dc[3]);
        assert!(rgb.abs_diff_eq(Vec3::Z, 1e-5), "{rgb}");
    }

    #[test]
    fn says_which_line_is_wrong() {
        let error = read("0 0 0\n1 2\n").err().unwrap();
        assert!(error.contains("line 2"), "{error}");
        assert!(read("").is_err());
    }
}
