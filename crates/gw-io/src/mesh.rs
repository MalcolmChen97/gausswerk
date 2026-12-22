//! Mesh import (OBJ, glTF/GLB; PLY in [`crate::ply`]) and export (PLY, GLB,
//! whole scenes as GLB), and decoding the images they and environment maps
//! use.

pub mod gltf;
mod gltf_splats;
mod gltf_write;
pub mod obj;
mod write;

use std::sync::Arc;

use gw_core::color::srgb_to_linear;
use gw_core::environment::HdrImage;
use gw_core::mesh::Texture;

pub use self::gltf_splats::write_splats_glb;
pub(crate) use self::gltf_write::read_back_places;
pub use self::gltf_write::{write_file_glb, write_scene_glb};
pub use self::write::{MeshFormat, write_glb, write_mesh, write_mesh_ply};
use crate::IoError;

/// Fetches a file that another file refers to (an OBJ's material library, a
/// glTF's buffers, textures), by the path written in the referring file.
/// Natively that's relative to the referring file's folder; on the web it
/// can only be one of the other files the user picked or dropped.
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// A resolver that finds nothing, for files read without their neighbours.
pub fn no_files(_: &str) -> Option<Vec<u8>> {
    None
}

/// Largest texture side kept: WebGPU guarantees 8192, and more is rarely
/// worth the memory.
const MAX_TEXTURE_SIZE: u32 = 8192;

/// The texture called `name` from its file's `bytes`. If it wasn't found
/// (`None`) or doesn't read, that goes in `left_out` ([`MeshFile::left_out`])
/// and the mesh goes without it.
///
/// [`MeshFile::left_out`]: gw_core::mesh::MeshFile::left_out
pub(crate) fn read_texture(
    name: &str,
    bytes: Option<Vec<u8>>,
    left_out: &mut Vec<String>,
) -> Option<Arc<Texture>> {
    let why = match bytes.map(|bytes| decode_texture(name, &bytes)) {
        Some(Ok(texture)) => return Some(texture),
        // It names the texture.
        Some(Err(IoError::Invalid(why))) => why,
        Some(Err(e)) => format!("texture {name}: {e}"),
        None => format!("texture {name} not found"),
    };
    left_out.push(why);
    None
}

/// Decodes a PNG or JPEG image into an RGBA8 texture.
pub fn decode_texture(name: &str, bytes: &[u8]) -> Result<Arc<Texture>, IoError> {
    let image = image::load_from_memory(bytes)
        .map_err(|e| IoError::Invalid(format!("texture {name}: {e}")))?;
    let image = if image.width().max(image.height()) > MAX_TEXTURE_SIZE {
        image.resize(
            MAX_TEXTURE_SIZE,
            MAX_TEXTURE_SIZE,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let rgba = image.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(Arc::new(Texture::new(name, w, h, rgba.into_raw())))
}

/// File extensions of environment maps.
pub const ENVIRONMENT_EXTENSIONS: [&str; 2] = ["hdr", "exr"];

/// Whether `name` looks like an environment map (by its extension).
pub fn is_environment(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ENVIRONMENT_EXTENSIONS
            .iter()
            .any(|e| e.eq_ignore_ascii_case(ext))
    })
}

/// Decodes an equirectangular environment map: Radiance HDR or OpenEXR (in
/// linear light), or an ordinary PNG/JPEG panorama (sRGB, converted).
pub fn read_environment(name: &str, bytes: &[u8]) -> Result<HdrImage, IoError> {
    let format = image::guess_format(bytes)
        .map_err(|e| IoError::Invalid(format!("environment map {name}: {e}")))?;
    let linear = matches!(
        format,
        image::ImageFormat::Hdr | image::ImageFormat::OpenExr
    );
    let image = image::load_from_memory_with_format(bytes, format)
        .map_err(|e| IoError::Invalid(format!("environment map {name}: {e}")))?;
    let rgb = image.into_rgb32f();
    let (w, h) = rgb.dimensions();
    let pixels = rgb
        .pixels()
        .map(|p| {
            let c = p.0.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
            if linear { c } else { c.map(srgb_to_linear) }
        })
        .collect();
    Ok(HdrImage::new(name, w, h, pixels))
}

/// Decodes a `data:` URI's payload (base64 or percent-encoded).
pub(crate) fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let (meta, payload) = uri.strip_prefix("data:")?.split_once(',')?;
    if meta.ends_with(";base64") {
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .ok()
    } else {
        Some(percent_decode(payload).into_bytes())
    }
}

/// Undoes `%XX` escapes, as in URIs (`my%20texture.png`).
pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PNG of `w`×`h` pixels of one color.
    pub(crate) fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decodes_textures_and_uris() {
        let t = decode_texture("t.png", &png(2, 3, [10, 20, 30, 255])).unwrap();
        assert_eq!((t.width, t.height), (2, 3));
        assert_eq!(&t.pixels[..4], &[10, 20, 30, 255]);
        assert_eq!(percent_decode("a%20b.png"), "a b.png");
        assert_eq!(
            decode_data_uri("data:application/octet-stream;base64,AAEC").unwrap(),
            [0, 1, 2]
        );
    }

    #[test]
    fn ldr_environment_is_linearized() {
        let env = read_environment("sky.png", &png(4, 2, [255, 128, 0, 255])).unwrap();
        let [r, g, b] = env.pixels[0];
        assert!((r - 1.0).abs() < 1e-4 && (g - 0.2158).abs() < 1e-3 && b == 0.0);
        assert!(is_environment("studio.HDR") && !is_environment("mesh.obj"));
    }
}
