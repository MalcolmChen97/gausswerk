//! Pictures of the scene saved as image files: PNG (with transparency) and
//! JPEG, from rows of 8-bit sRGB RGBA pixels with straight alpha, as the
//! renderer reads them back (`gw_core::views::ShownView`).

use std::io::Write;

use image::ImageEncoder as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};

use crate::IoError;

/// An image file format for pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFormat {
    /// Lossless, with transparency.
    Png,
    /// Lossy and small, without transparency: what's see-through is laid
    /// over black. `quality` is 1–100.
    Jpeg { quality: u8 },
}

impl PictureFormat {
    /// The file extension, without its dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg { .. } => "jpg",
        }
    }

    /// What its files are called in save dialogs.
    pub fn description(self) -> &'static str {
        match self {
            Self::Png => "PNG image",
            Self::Jpeg { .. } => "JPEG image",
        }
    }

    /// Whether its pictures can be see-through.
    pub fn has_alpha(self) -> bool {
        matches!(self, Self::Png)
    }
}

/// Writes `width` × `height` pixels of `rgba` (8-bit sRGB, straight
/// alpha, rows top first) to `out` (a `&mut` writer works too) as
/// `format`.
pub fn write_picture(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: PictureFormat,
    out: impl Write,
) -> Result<(), IoError> {
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(IoError::Invalid(format!(
            "{} bytes of pixels for {width} × {height}",
            rgba.len()
        )));
    }
    let failed = |e: image::ImageError| IoError::Invalid(e.to_string());
    match format {
        // Adaptive filtering suits the smooth gradients renders have.
        PictureFormat::Png => {
            PngEncoder::new_with_quality(out, CompressionType::Default, FilterType::Adaptive)
                .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
                .map_err(failed)
        }
        PictureFormat::Jpeg { quality } => {
            let rgb: Vec<u8> = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let a = u16::from(p[3]);
                    // Over black, rounded.
                    [0, 1, 2].map(|k| ((u16::from(p[k]) * a + 127) / 255) as u8)
                })
                .collect();
            JpegEncoder::new_with_quality(out, quality.clamp(1, 100))
                .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
                .map_err(failed)
        }
    }
}

#[cfg(test)]
mod tests {
    use PictureFormat as Format;

    use super::*;

    /// A 3 × 2 picture: red, green, blue over white, black, see-through.
    fn pixels() -> Vec<u8> {
        [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
            [0, 0, 0, 255],
            [10, 20, 30, 0],
        ]
        .concat()
    }

    #[test]
    fn png_keeps_every_pixel() {
        let mut bytes = Vec::new();
        write_picture(3, 2, &pixels(), Format::Png, &mut bytes).unwrap();
        let read = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(read.dimensions(), (3, 2));
        assert_eq!(read.into_raw(), pixels());
    }

    #[test]
    fn jpeg_lays_what_is_see_through_over_black() {
        let mut bytes = Vec::new();
        write_picture(3, 2, &pixels(), Format::Jpeg { quality: 95 }, &mut bytes).unwrap();
        let read = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(read.dimensions(), (3, 2));
        // Lossy, and colors bleed between neighbours at this size: only
        // the see-through corner, which has to come out dark.
        let corner = read.get_pixel(2, 1);
        assert!(corner.0.iter().all(|&c| c < 60), "{corner:?}");
    }

    #[test]
    fn the_wrong_number_of_pixels_is_refused() {
        let mut bytes = Vec::new();
        assert!(write_picture(4, 2, &pixels(), Format::Png, &mut bytes).is_err());
    }
}
