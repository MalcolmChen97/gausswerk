//! Importers and exporters for splat formats (PLY, .splat, .spz, ...) and meshes (glTF, OBJ).

pub mod capture;
pub mod colmap;
pub mod mesh;
pub mod ply;
pub mod project;
pub mod splat;
pub mod spz;

use std::fmt;

use gw_core::SplatCloud;
use gw_core::mesh::MeshScene;

pub use mesh::{Resolver, is_environment, read_environment};

pub use ply::{PlyError, read_splat_ply, write_splat_ply};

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
}

impl Format {
    pub const ALL: [Format; 3] = [Self::Ply, Self::Spz, Self::Splat];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Ply => "ply",
            Self::Spz => "spz",
            Self::Splat => "splat",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Ply => "3DGS PLY",
            Self::Spz => "SPZ (compressed)",
            Self::Splat => ".splat (no view-dependent color)",
        }
    }

    /// The format of a file name, by its extension.
    pub fn from_name(name: &str) -> Option<Self> {
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        Self::ALL.into_iter().find(|f| f.extension() == ext)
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
    let format = if data.starts_with(b"ply") {
        Format::Ply
    } else if spz::is_spz(data) {
        Format::Spz
    } else {
        Format::from_name(name).ok_or_else(|| {
            IoError::Unsupported(format!(
                "unknown file type (supported: {})",
                Format::ALL
                    .map(|f| format!(".{}", f.extension()))
                    .join(", ")
            ))
        })?
    };
    Ok(match format {
        Format::Ply => {
            let cloud = read_splat_ply(data)?;
            Imported {
                antialiased: cloud.filter_3d.is_some(),
                cloud,
            }
        }
        Format::Spz => {
            let (cloud, antialiased) = spz::read_spz(data)?;
            Imported { cloud, antialiased }
        }
        Format::Splat => Imported {
            cloud: splat::read_splat(data)?,
            antialiased: false,
        },
    })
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
pub const ALL_EXTENSIONS: [&str; 7] = [
    project::EXTENSION,
    "ply",
    "spz",
    "splat",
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
    let ext = extension(name);
    if ext == project::EXTENSION || project::is_project(data) {
        return Ok(Content::Project(Box::new(project::read_project(data)?)));
    }
    if mesh::gltf::is_glb(data) || ext == "gltf" || ext == "glb" {
        return Ok(Content::Mesh(mesh::gltf::read_gltf(data, resolve)?));
    }
    if ext == "obj" {
        return Ok(Content::Mesh(mesh::obj::read_obj(data, resolve)?));
    }
    if data.starts_with(b"ply") && !ply::is_splat_ply(data) && ply::is_mesh_ply(data) {
        return Ok(Content::Mesh(ply::read_mesh_ply(data, resolve)?));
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

/// Writes `cloud` in `format`. `antialiased` is recorded where the format
/// can store it (SPZ).
pub fn write(
    format: Format,
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl std::io::Write,
) -> Result<(), IoError> {
    match format {
        Format::Ply => write_splat_ply(cloud, out)?,
        Format::Spz => spz::write_spz(cloud, antialiased, out)?,
        Format::Splat => splat::write_splat(cloud, out)?,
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
        cloud.filter_3d = Some(vec![0.01, 0.02]);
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
    fn formats_from_names() {
        assert_eq!(Format::from_name("a/b.SPZ"), Some(Format::Spz));
        assert_eq!(Format::from_name("scene.splat"), Some(Format::Splat));
        assert_eq!(Format::from_name("noext"), None);
    }
}
