//! Reading and writing files: splat formats, meshes, projects, COLMAP
//! captures with their priors, pictures and videos. Saves are atomic.

pub mod atomic;
pub mod capture;
pub mod colmap;
pub mod ksplat;
pub mod mesh;
mod named;
pub mod picture;
pub mod ply;
pub mod project;
pub mod sog;
pub mod splat;
pub mod spz;
pub mod video;

use std::fmt;
use std::io::{BufRead, Cursor, Read, Seek, SeekFrom};

use gw_core::SplatCloud;
use gw_core::mesh::MeshScene;

pub use self::mesh::{Resolver, is_environment, read_environment};
pub use self::named::{is_network_path, read_named};
use self::ply::PlyKind;
pub use self::ply::{PlyError, read_splat_ply, write_splat_ply};

/// The size of `file`, in bytes, which is left at its start.
pub(crate) fn size_of(file: &mut impl Seek) -> std::io::Result<u64> {
    let size = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    Ok(size)
}

/// The first `length` bytes of `file`, which is left at its start: fewer if
/// it's shorter.
pub(crate) fn head(file: &mut (impl Read + Seek), length: u64) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    file.rewind()?;
    file.by_ref().take(length).read_to_end(&mut head)?;
    file.rewind()?;
    Ok(head)
}

/// Whether `file` is a zip with an entry called `name`.
pub(crate) fn is_zip_with(mut file: impl Read + Seek, name: &str) -> bool {
    head(&mut file, 4).is_ok_and(|head| head == b"PK\x03\x04")
        && zip::ZipArchive::new(file).is_ok_and(|zip| zip.index_for_name(name).is_some())
}

/// Room to reserve for a zip entry that says it unpacks to `size` bytes,
/// from an archive of `archive_size`: no more than deflate makes of that
/// many bytes (about 1032 to 1), and at most 256 MB, so a broken or hostile
/// size doesn't reserve gigabytes up front. A bigger entry still reads; its
/// buffer grows as it does.
pub(crate) fn zip_entry_capacity(size: u64, archive_size: u64) -> usize {
    let most = archive_size.saturating_mul(1032).min(256 << 20);
    size.min(most) as usize
}

#[derive(Debug)]
pub enum IoError {
    Ply(PlyError),
    Io(std::io::Error),
    Truncated,
    Invalid(String),
    Unsupported(String),
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ply(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Truncated => write!(f, "file is truncated"),
            Self::Invalid(msg) => write!(f, "invalid file: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported: {msg}"),
        }
    }
}

impl std::error::Error for IoError {}

impl From<std::io::Error> for IoError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<PlyError> for IoError {
    fn from(e: PlyError) -> Self {
        Self::Ply(e)
    }
}

/// Splat file formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// 3DGS PLY: lossless, view-dependent color.
    Ply,
    /// Niantic SPZ: compressed and quantized, about 10× smaller than PLY.
    Spz,
    /// antimatter15's `.splat`: compact, no view-dependent color.
    Splat,
    /// PlayCanvas SOG: WebP images in a zip, about 15–20× smaller than PLY.
    Sog,
    /// PlayCanvas's compressed PLY: quantized in chunks of 256 splats, about
    /// 4× smaller than PLY. Read as PLY is (the reader tells by the header);
    /// files are often named `.compressed.ply`.
    CompressedPly,
    /// GaussianSplats3D's `.ksplat`, read only: quantized in spatial
    /// buckets, at one of three compression levels.
    Ksplat,
    /// Binary glTF with `KHR_gaussian_splatting` primitives: read as all of
    /// a file's splats, each placed by its node, in the file's Y-up space
    /// (its meshes left out); written as one splat primitive.
    GltfSplats,
}

impl Format {
    pub const ALL: [Format; 7] = [
        Self::Ply,
        Self::Spz,
        Self::Splat,
        Self::Sog,
        Self::CompressedPly,
        Self::Ksplat,
        Self::GltfSplats,
    ];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Ply => "ply",
            Self::Spz => "spz",
            Self::Splat => "splat",
            Self::Sog => "sog",
            Self::CompressedPly => "ply",
            Self::Ksplat => "ksplat",
            Self::GltfSplats => "glb",
        }
    }

    /// Whether [`write()`] writes it (all but `.ksplat` do).
    pub fn can_write(self) -> bool {
        self != Self::Ksplat
    }

    /// The end of the file names [`Format::from_name`] takes for this
    /// format: its extension, or `compressed.ply` (as splat-transform
    /// takes it) for compressed PLY, whose extension is plain PLY's.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::CompressedPly => "compressed.ply",
            format => format.extension(),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Ply => "3DGS PLY",
            Self::Spz => "SPZ (compressed)",
            Self::Splat => ".splat (no view-dependent color)",
            Self::Sog => "SOG (PlayCanvas, compressed)",
            Self::CompressedPly => "Compressed PLY (PlayCanvas)",
            Self::Ksplat => ".ksplat (GaussianSplats3D)",
            Self::GltfSplats => "glTF splats (.glb)",
        }
    }

    /// The format of a file name, by its [`Format::suffix`].
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let compressed = Self::CompressedPly;
        if name.ends_with(&format!(".{}", compressed.suffix())) {
            return Some(compressed);
        }
        let ext = name.rsplit_once('.')?.1;
        Self::ALL.into_iter().find(|f| f.extension() == ext)
    }

    /// Whether `file` is in this format by its content (`.splat` files have
    /// no header to tell).
    pub fn sniff(self, mut file: impl BufRead + Seek) -> bool {
        let head = head(&mut file, 4).unwrap_or_default();
        match self {
            // One whose header is broken too: reading it says how.
            Self::Ply => {
                head.starts_with(b"ply") && PlyKind::of(file) != Some(PlyKind::CompressedSplats)
            }
            Self::Spz => spz::is_spz(&head),
            Self::Splat => false,
            Self::Sog => sog::is_sog(file),
            Self::CompressedPly => {
                head.starts_with(b"ply") && PlyKind::of(file) == Some(PlyKind::CompressedSplats)
            }
            Self::Ksplat => ksplat::is_ksplat(file),
            Self::GltfSplats => mesh::gltf::is_glb(&head),
        }
    }
}

/// A file read from disk.
pub struct Imported {
    pub cloud: SplatCloud,
    /// The file says the scene was trained with anti-aliasing (Mip-Splatting).
    pub antialiased: bool,
}

/// Reads a splat file, picking the format by content where possible and by
/// file name otherwise.
pub fn read_any(name: &str, data: &[u8]) -> Result<Imported, IoError> {
    let format = Format::ALL
        .into_iter()
        .find(|f| f.sniff(Cursor::new(data)))
        .or_else(|| Format::from_name(name))
        .ok_or_else(|| {
            IoError::Unsupported(format!(
                "unknown file type (supported: {})",
                Format::ALL
                    .map(|f| format!(".{}", f.extension()))
                    .join(", ")
            ))
        })?;
    read_format(format, data)
}

/// Reads `file`, a 3DGS or compressed PLY of `size` bytes, without holding
/// a 3DGS PLY whole.
pub fn read_ply(file: impl BufRead, size: u64) -> Result<Imported, IoError> {
    let ply = ply::SplatPly::from_reader(file, size)?;
    Ok(Imported {
        antialiased: ply.antialiased(),
        cloud: ply.read(&[])?.0,
    })
}

/// Reads a splat file in `format`.
pub fn read_format(format: Format, data: &[u8]) -> Result<Imported, IoError> {
    Ok(match format {
        Format::Ply | Format::CompressedPly => read_ply(data, data.len() as u64)?,
        Format::Spz => {
            let (cloud, antialiased) = spz::read_spz(data)?;
            Imported { cloud, antialiased }
        }
        Format::Splat => Imported {
            cloud: splat::read_splat(data)?,
            antialiased: false,
        },
        Format::Sog => {
            let (cloud, antialiased) = sog::read_sog(data)?;
            Imported { cloud, antialiased }
        }
        Format::Ksplat => Imported {
            cloud: ksplat::read_ksplat(data)?,
            antialiased: false,
        },
        Format::GltfSplats => Imported {
            cloud: gltf_splats(data)?,
            antialiased: false,
        },
    })
}

/// A glTF's splats as one cloud, each part placed by its node.
fn gltf_splats(data: &[u8]) -> Result<SplatCloud, IoError> {
    let file = mesh::gltf::read_gltf_file(data, &mesh::no_files)?;
    let mut parts = file.splats.into_iter().map(|mut placed| {
        if placed.transform != glam::Mat4::IDENTITY {
            let all: Vec<u32> = (0..placed.cloud.len() as u32).collect();
            let mut splats = placed.cloud.columns_mut();
            gw_core::transform::transform_splats(&mut splats, &all, placed.transform);
        }
        placed.cloud
    });
    let mut cloud = parts
        .next()
        .ok_or_else(|| IoError::Invalid("glTF has no splats".into()))?;
    for part in parts {
        cloud.append(&part);
    }
    Ok(cloud)
}

/// What a file holds.
pub enum Content {
    Splats(Imported),
    Mesh(MeshScene),
    /// A whole project ([`project`]).
    Project(Box<project::Project>),
}

/// Mesh file extensions (PLY files can hold splats or a mesh).
pub const MESH_EXTENSIONS: [&str; 3] = ["obj", "gltf", "glb"];

/// Every extension [`read_file`] reads.
pub const ALL_EXTENSIONS: [&str; 9] = [
    project::EXTENSION,
    "ply",
    "spz",
    "splat",
    "sog",
    "ksplat",
    "obj",
    "gltf",
    "glb",
];

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

/// Reads a splat or mesh file, by content where possible and by file name
/// otherwise. `resolve` fetches files it refers to (materials, textures,
/// glTF buffers); see [`Resolver`].
pub fn read_file(name: &str, data: &[u8], resolve: Resolver) -> Result<Content, IoError> {
    if let Some(content) = read_scene_file(name, data, resolve) {
        return content;
    }
    read_any(name, data)
        .map(Content::Splats)
        .map_err(|e| match e {
            IoError::Unsupported(_) => IoError::Unsupported(format!(
                "unknown file type (supported: {})",
                ALL_EXTENSIONS.map(|e| format!(".{e}")).join(", ")
            )),
            e => e,
        })
}

/// Reads a project or a mesh file; `None` for anything else.
fn read_scene_file(name: &str, data: &[u8], resolve: Resolver) -> Option<Result<Content, IoError>> {
    let ext = extension(name);
    if ext == project::EXTENSION || project::is_project(Cursor::new(data)) {
        return Some(
            project::read_project(Cursor::new(data)).map(|p| Content::Project(Box::new(p))),
        );
    }
    if mesh::gltf::is_glb(data) || ext == "gltf" || ext == "glb" {
        return Some(mesh::gltf::read_gltf(data, resolve).map(Content::Mesh));
    }
    if ext == "obj" {
        return Some(mesh::obj::read_obj(data, resolve).map(|f| Content::Mesh(f.scene)));
    }
    if PlyKind::of(Cursor::new(data)) == Some(PlyKind::Mesh) {
        return Some(ply::read_mesh_ply(data, resolve).map(|f| Content::Mesh(f.scene)));
    }
    None
}

/// Writes `cloud` in `format`, if it [`Format::can_write`]. `antialiased` is
/// recorded where the format can store it (PLY, compressed or not, SPZ, SOG).
pub fn write(
    format: Format,
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl std::io::Write,
) -> Result<(), IoError> {
    match format {
        Format::Ply => write_splat_ply(cloud, antialiased, out)?,
        Format::Spz => spz::write_spz(cloud, antialiased, out)?,
        Format::Splat => splat::write_splat(cloud, out)?,
        Format::Sog => sog::write_sog(cloud, antialiased, out)?,
        Format::CompressedPly => ply::write_compressed_ply(cloud, antialiased, out)?,
        Format::Ksplat => {
            return Err(IoError::Unsupported(
                ".ksplat files can't be written".into(),
            ));
        }
        Format::GltfSplats => mesh::write_splats_glb(cloud, out)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ply_round_trip_through_write_and_read_any() {
        let mut cloud = SplatCloud::with_capacity(2, 3);
        for i in 0..2 {
            cloud.positions.push([i as f32, 2.0, 3.0]);
            cloud.scales.push([-1.0, -2.0, -3.0]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.25);
            cloud.sh_dc.push([0.1, 0.2, 0.3]);
            cloud.sh_rest.extend([0.4, 0.5, 0.6]);
        }
        cloud.filter_3d = Some(vec![0.01, 0.02].into());
        let mut bytes = Vec::new();
        write(Format::Ply, &cloud, false, &mut bytes).unwrap();
        let back = read_any("x.ply", &bytes).unwrap();
        assert!(back.antialiased);
        let b = back.cloud;
        assert_eq!(b.positions, cloud.positions);
        assert_eq!(b.scales, cloud.scales);
        assert_eq!(b.sh_rest, cloud.sh_rest);
        assert_eq!(b.filter_3d, cloud.filter_3d);
    }

    #[test]
    fn files_say_whether_the_scene_is_antialiased() {
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([1.0, 2.0, 3.0]);
        cloud.scales.push([-1.0, -2.0, -3.0]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(0.25);
        cloud.sh_dc.push([0.1, 0.2, 0.3]);
        for (format, name) in [
            (Format::Ply, "x.ply"),
            (Format::CompressedPly, "x.compressed.ply"),
            (Format::Spz, "x.spz"),
            (Format::Sog, "x.sog"),
        ] {
            for antialiased in [false, true] {
                let mut bytes = Vec::new();
                write(format, &cloud, antialiased, &mut bytes).unwrap();
                let back = read_any(name, &bytes).unwrap();
                assert_eq!(back.antialiased, antialiased, "{name}");
            }
        }
    }

    #[test]
    fn formats_from_names() {
        assert_eq!(Format::from_name("a/b.SPZ"), Some(Format::Spz));
        assert_eq!(Format::from_name("scene.splat"), Some(Format::Splat));
        assert_eq!(Format::from_name("noext"), None);
        assert_eq!(Format::from_name("a.ply"), Some(Format::Ply));
        assert_eq!(
            Format::from_name("a.Compressed.PLY"),
            Some(Format::CompressedPly)
        );
    }
}
