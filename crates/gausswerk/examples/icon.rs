//! Writes the application icon (`src/icon.rs`) to `assets/icon.ico` in the
//! sizes Windows and browsers ask for, each in the drawing that suits it, plus
//! `assets/icon.png` (256²):
//!
//! ```sh
//! cargo run -p gausswerk --example icon
//! ```

// The app is a binary crate, so the example includes the module's file
// directly instead of importing it from a library.
#[path = "../src/icon.rs"]
#[allow(dead_code, reason = "the window icon's items are the app's")]
mod icon;

use image::ExtendedColorType;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use std::path::Path;

const SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];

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
    println!("wrote {} and {}", ico.display(), png.display());
    Ok(())
}
