//! Writes the application icon (`src/icon.rs`) to `assets/icon.ico` in the
//! sizes Windows and browsers ask for, each in the drawing that suits it,
//! `assets/icon.png` (256²), and `assets/icon.icns` for the macOS app bundle:
//!
//! ```sh
//! cargo run -p gausswerk --example icon
//! ```

// The app is a binary crate, so the example includes the module's file
// directly instead of importing it from a library.
#[path = "../src/icon.rs"]
#[allow(dead_code, reason = "the window icon's items are the app's")]
mod icon;

use std::path::Path;

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

const SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];

/// The macOS icon's entries: their types, each a PNG of this many pixels a
/// side (the `@2x` ones twice their points).
const ICNS: [(&[u8; 4], u32); 10] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
    (b"ic14", 512),
    (b"ic09", 512),
    (b"ic10", 1024),
];

/// How much of a macOS icon's side its square takes: Apple's icon grid
/// leaves a margin round it (824 of 1024), which the Dock and Finder
/// expect, so an icon without one looks bigger than the others.
const MAC_SQUARE: f32 = 824.0 / 1024.0;

fn main() -> image::ImageResult<()> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    std::fs::create_dir_all(&assets)?;

    let images: Vec<(u32, Vec<u8>)> = SIZES.iter().map(|&s| (s, icon::rgba(s))).collect();
    let frames = images
        .iter()
        .map(|(s, rgba)| IcoFrame::as_png(rgba, *s, *s, ExtendedColorType::Rgba8))
        .collect::<Result<Vec<_>, _>>()?;
    let ico = assets.join("icon.ico");
    IcoEncoder::new(std::fs::File::create(&ico)?).encode_images(&frames)?;

    let png = assets.join("icon.png");
    let (size, rgba) = images.last().unwrap();
    image::save_buffer(&png, rgba, *size, *size, ExtendedColorType::Rgba8)?;

    let icns = assets.join("icon.icns");
    std::fs::write(&icns, icns_file()?)?;
    println!(
        "wrote {}, {} and {}",
        ico.display(),
        png.display(),
        icns.display()
    );
    Ok(())
}

/// The icon in `size` × `size` RGBA8 pixels as macOS wants it: the square
/// in the middle, a margin of nothing round it.
fn mac_rgba(size: u32) -> Vec<u8> {
    let inner = (size as f32 * MAC_SQUARE).round() as u32;
    let square = icon::rgba(inner);
    let offset = ((size - inner) / 2) as usize;
    let (size, inner) = (size as usize, inner as usize);
    let mut out = vec![0; size * size * 4];
    for y in 0..inner {
        let to = ((y + offset) * size + offset) * 4;
        out[to..to + inner * 4].copy_from_slice(&square[y * inner * 4..(y + 1) * inner * 4]);
    }
    out
}

/// An ICNS file: "icns" and its length, then each entry's type, its length
/// (with these 8 bytes) and its PNG, lengths big-endian.
fn icns_file() -> image::ImageResult<Vec<u8>> {
    let mut entries = Vec::new();
    for (kind, size) in ICNS {
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(
            &mac_rgba(size),
            size,
            size,
            ExtendedColorType::Rgba8,
        )?;
        entries.extend_from_slice(kind);
        entries.extend_from_slice(&(png.len() as u32 + 8).to_be_bytes());
        entries.extend_from_slice(&png);
    }
    let mut file = b"icns".to_vec();
    file.extend_from_slice(&(entries.len() as u32 + 8).to_be_bytes());
    file.extend_from_slice(&entries);
    Ok(file)
}
