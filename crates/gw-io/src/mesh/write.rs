//! Mesh exporters: PLY and binary glTF (GLB), with vertex colors. Both
//! write a [`FlatMesh`], so textures and the node hierarchy aren't kept.

use std::io::Write;

use glam::Vec3;
use gw_core::mesh::FlatMesh;

/// Mesh file formats that can be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshFormat {
    /// Binary PLY with normals and 8-bit sRGB vertex colors.
    Ply,
    /// Binary glTF (Y up, as glTF requires), with linear vertex colors.
    Glb,
}

impl MeshFormat {
    pub const ALL: [MeshFormat; 2] = [Self::Glb, Self::Ply];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Ply => "ply",
            Self::Glb => "glb",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Ply => "PLY mesh",
            Self::Glb => "glTF binary (.glb)",
        }
    }

    /// The format matching `name`'s extension.
    pub fn from_name(name: &str) -> Option<Self> {
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        Self::ALL.into_iter().find(|f| f.extension() == ext)
    }
}

/// Writes `mesh` in `format`.
pub fn write_mesh(
    format: MeshFormat,
    mesh: &FlatMesh,
    out: &mut impl Write,
) -> std::io::Result<()> {
    match format {
        MeshFormat::Ply => write_mesh_ply(mesh, out),
        MeshFormat::Glb => write_glb(mesh, out),
    }
}

fn to_srgb8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// Binary little-endian PLY: positions, normals, sRGB RGBA colors, triangles.
pub fn write_mesh_ply(mesh: &FlatMesh, out: &mut impl Write) -> std::io::Result<()> {
    let header = format!(
        "ply\nformat binary_little_endian 1.0\ncomment Written by Gausswerk\n\
         element vertex {}\n\
         property float x\nproperty float y\nproperty float z\n\
         property float nx\nproperty float ny\nproperty float nz\n\
         property uchar red\nproperty uchar green\nproperty uchar blue\nproperty uchar alpha\n\
         element face {}\nproperty list uchar int vertex_indices\nend_header\n",
        mesh.positions.len(),
        mesh.indices.len() / 3
    );
    out.write_all(header.as_bytes())?;
    let mut block: Vec<u8> = Vec::with_capacity(1 << 20);
    for i in 0..mesh.positions.len() {
        for v in mesh.positions[i].iter().chain(&mesh.normals[i]) {
            block.extend(v.to_le_bytes());
        }
        block.extend(mesh.colors[i].map(to_srgb8));
        if block.len() >= 1 << 20 {
            out.write_all(&block)?;
            block.clear();
        }
    }
    for t in mesh.indices.as_chunks::<3>().0 {
        block.push(3);
        for &i in t {
            block.extend((i as i32).to_le_bytes());
        }
        if block.len() >= 1 << 20 {
            out.write_all(&block)?;
            block.clear();
        }
    }
    out.write_all(&block)
}

/// Binary glTF 2.0: one mesh with one primitive (positions, normals,
/// COLOR_0, 32-bit indices) and a rough, non-metallic material.
pub fn write_glb(mesh: &FlatMesh, out: &mut impl Write) -> std::io::Result<()> {
    let n = mesh.positions.len();
    let (min, max) = mesh
        .positions
        .iter()
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), &p| {
            (lo.min(p.into()), hi.max(p.into()))
        });
    let (min, max) = if n == 0 {
        (Vec3::ZERO, Vec3::ZERO)
    } else {
        (min, max)
    };

    // One buffer: positions, normals, colors, indices, one view each.
    let mut bin: Vec<u8> = Vec::with_capacity(n * 40 + mesh.indices.len() * 4);
    let mut views = Vec::new();
    let mut view = |bin: &mut Vec<u8>, data: &[u8], target: u32| {
        let offset = bin.len();
        bin.extend_from_slice(data);
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{},"target":{target}}}"#,
            data.len()
        ));
    };
    const ARRAY_BUFFER: u32 = 34962;
    const ELEMENT_ARRAY_BUFFER: u32 = 34963;
    view(
        &mut bin,
        bytemuck::cast_slice(&mesh.positions),
        ARRAY_BUFFER,
    );
    view(&mut bin, bytemuck::cast_slice(&mesh.normals), ARRAY_BUFFER);
    view(&mut bin, bytemuck::cast_slice(&mesh.colors), ARRAY_BUFFER);
    view(
        &mut bin,
        bytemuck::cast_slice(&mesh.indices),
        ELEMENT_ARRAY_BUFFER,
    );
    // Chunks are padded to 4 bytes.
    bin.resize(bin.len().next_multiple_of(4), 0);

    const FLOAT: u32 = 5126;
    const UNSIGNED_INT: u32 = 5125;
    let json = format!(
        concat!(
            r#"{{"asset":{{"version":"2.0","generator":"Gausswerk"}},"#,
            r#""scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0,"name":"Mesh"}}],"#,
            r#""meshes":[{{"name":"Mesh","primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"COLOR_0":2}},"indices":3,"material":0}}]}}],"#,
            r#""materials":[{{"name":"Vertex colors","pbrMetallicRoughness":{{"metallicFactor":0,"roughnessFactor":0.9}}}}],"#,
            r#""accessors":["#,
            r#"{{"bufferView":0,"componentType":{float},"count":{n},"type":"VEC3","min":[{},{},{}],"max":[{},{},{}]}},"#,
            r#"{{"bufferView":1,"componentType":{float},"count":{n},"type":"VEC3"}},"#,
            r#"{{"bufferView":2,"componentType":{float},"count":{n},"type":"VEC4"}},"#,
            r#"{{"bufferView":3,"componentType":{uint},"count":{indices},"type":"SCALAR"}}"#,
            r#"],"bufferViews":[{views}],"buffers":[{{"byteLength":{len}}}]}}"#,
        ),
        min.x,
        min.y,
        min.z,
        max.x,
        max.y,
        max.z,
        float = FLOAT,
        uint = UNSIGNED_INT,
        n = n,
        indices = mesh.indices.len(),
        views = views.join(","),
        len = bin.len(),
    );
    let mut json = json.into_bytes();
    // The JSON chunk is padded with spaces.
    json.resize(json.len().next_multiple_of(4), b' ');

    let total = 12 + 8 + json.len() + 8 + bin.len();
    out.write_all(b"glTF")?;
    out.write_all(&2u32.to_le_bytes())?;
    out.write_all(&(total as u32).to_le_bytes())?;
    out.write_all(&(json.len() as u32).to_le_bytes())?;
    out.write_all(b"JSON")?;
    out.write_all(&json)?;
    out.write_all(&(bin.len() as u32).to_le_bytes())?;
    out.write_all(b"BIN\0")?;
    out.write_all(&bin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::no_files;

    fn triangle() -> FlatMesh {
        FlatMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            colors: vec![
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 1.0],
            ],
            indices: vec![0, 1, 2],
        }
    }

    fn only_primitive(scene: &gw_core::mesh::MeshScene) -> gw_core::mesh::Primitive {
        let mesh = scene.nodes.iter().find_map(|n| n.mesh.clone()).unwrap();
        mesh.primitives[0].clone()
    }

    #[test]
    fn glb_reads_back() {
        let mut bytes = Vec::new();
        write_glb(&triangle(), &mut bytes).unwrap();
        let scene = crate::mesh::gltf::read_gltf(&bytes, &no_files).unwrap();
        let p = only_primitive(&scene);
        assert_eq!(p.positions, triangle().positions);
        assert_eq!(p.indices, [0, 1, 2]);
        assert_eq!(p.colors.unwrap()[1], [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn ply_reads_back() {
        let mut bytes = Vec::new();
        write_mesh_ply(&triangle(), &mut bytes).unwrap();
        assert!(crate::ply::is_mesh_ply(&bytes) && !crate::ply::is_splat_ply(&bytes));
        let scene = crate::ply::read_mesh_ply(&bytes, &no_files).unwrap();
        let p = only_primitive(&scene);
        assert_eq!(p.positions, triangle().positions);
        assert_eq!(p.indices, [0, 1, 2]);
        let c = p.colors.unwrap()[2];
        assert!(c[0] < 1e-3 && c[2] > 0.99, "{c:?}");
    }
}
