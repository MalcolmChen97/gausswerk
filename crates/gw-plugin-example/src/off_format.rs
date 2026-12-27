//! A mesh format: OFF (Object File Format), text with an `OFF` header, the
//! vertex and face counts, then a line per vertex (`x y z`) and per face
//! (`n i0 i1 …`, a polygon of `n` corners). Polygons are split into
//! triangles; colors aren't read or written.
//!
//! Once registered with `register_mesh_format`, it's offered like the
//! built-in glTF, OBJ and PLY meshes: by File → Open and Import (by its
//! extension, or [`MeshFormat::sniff`] for content), by dropping a file, and
//! under File → "Save visible mesh layers as" if it can write.

use std::sync::Arc;

use gw_plugin_api::glam::{Mat3, Mat4};
use gw_plugin_api::gw_core::mesh::{FlatMesh, Material, Mesh, MeshFile, MeshScene, Primitive};
use gw_plugin_api::{MeshFormat, Resolver, SourceFile};

pub struct OffFormat;

impl MeshFormat for OffFormat {
    fn name(&self) -> &str {
        "OFF mesh"
    }

    fn extensions(&self) -> &[&str] {
        &["off"]
    }

    fn sniff(&self, file: &SourceFile) -> bool {
        file.starts_with(b"OFF\n") || file.starts_with(b"OFF\r\n")
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    /// OFF files refer to no other files, so `_resolve` goes unused.
    fn read(&self, file: &SourceFile, _resolve: Resolver<'_>) -> Result<MeshFile, String> {
        let data = file.bytes()?;
        let text = std::str::from_utf8(&data).map_err(|_| "not a text file")?;
        // Numbers, with comments and blank lines left out.
        let mut lines = text
            .lines()
            .map(|line| line.split('#').next().unwrap_or("").trim())
            .filter(|line| !line.is_empty());
        if lines.next() != Some("OFF") {
            return Err("no OFF header".into());
        }
        let numbers = |line: Option<&str>, what: &str| -> Result<Vec<f32>, String> {
            let line = line.ok_or_else(|| format!("the file ends before {what}"))?;
            line.split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|_| format!("{what}: not numbers"))
        };
        let counts = numbers(lines.next(), "the counts")?;
        let [vertices, faces, ..] = counts[..] else {
            return Err("expected the vertex and face counts".into());
        };
        let (vertices, faces) = (vertices as usize, faces as usize);
        let mut positions = Vec::with_capacity(vertices);
        for n in 0..vertices {
            match numbers(lines.next(), &format!("vertex {n}"))?[..] {
                [x, y, z, ..] => positions.push([x, y, z]),
                _ => return Err(format!("vertex {n}: expected x y z")),
            }
        }
        let mut indices = Vec::new();
        for n in 0..faces {
            let face = numbers(lines.next(), &format!("face {n}"))?;
            let corners = face.first().copied().unwrap_or(0.0) as usize;
            let Some(corners) = face.get(1..=corners).filter(|c| c.len() >= 3) else {
                return Err(format!("face {n}: expected n and n ≥ 3 vertex indices"));
            };
            // A fan from the first corner: right for convex polygons.
            for k in 1..corners.len() - 1 {
                indices.extend([corners[0], corners[k], corners[k + 1]].map(|i| i as u32));
            }
        }
        // `Primitive::new` works out normals and drops faces with indices out
        // of range.
        let primitive = Primitive::new(positions, None, indices, Arc::new(Material::default()));
        let mesh = Mesh::new("OFF mesh", vec![primitive]);
        Ok(MeshFile::new(MeshScene::single(mesh)))
    }

    fn write(&self, scene: &MeshScene, out: &mut dyn std::io::Write) -> Result<(), String> {
        // One list of triangles, with the nodes' transforms applied.
        let mut flat = FlatMesh::default();
        scene.flatten_into(Mat4::IDENTITY, Mat3::IDENTITY, 1.0, &mut flat);
        let mut text = format!(
            "OFF\n{} {} 0\n",
            flat.positions.len(),
            flat.indices.len() / 3
        );
        for [x, y, z] in &flat.positions {
            text += &format!("{x} {y} {z}\n");
        }
        for [a, b, c] in flat.indices.as_chunks::<3>().0 {
            text += &format!("3 {a} {b} {c}\n");
        }
        out.write_all(text.as_bytes()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<MeshScene, String> {
        let file = SourceFile::from_bytes("a.off", text.as_bytes().to_vec());
        OffFormat.read(&file, &|_| None).map(|file| file.scene)
    }

    #[test]
    fn polygons_become_triangles_and_are_written_back() {
        let square = "OFF
# a unit square, as one polygon
4 1 0
0 0 0
1 0 0
1 1 0
0 1 0
4 0 1 2 3
";
        let scene = read(square).unwrap();
        assert_eq!(scene.stats().triangles, 2);
        let mut written = Vec::new();
        OffFormat.write(&scene, &mut written).unwrap();
        let again = read(std::str::from_utf8(&written).unwrap()).unwrap();
        assert!(OffFormat.sniff(&SourceFile::from_bytes("b.txt", written)));
        assert_eq!(again.stats().triangles, 2);
        assert_eq!(again.stats().vertices, 4);
    }

    #[test]
    fn says_what_is_wrong() {
        assert!(read("PLY\n").unwrap_err().contains("header"));
        let short = read("OFF\n3 1 0\n0 0 0\n").unwrap_err();
        assert!(short.contains("vertex 1"), "{short}");
        let face = read("OFF\n3 1 0\n0 0 0\n1 0 0\n0 1 0\n2 0 1\n").unwrap_err();
        assert!(face.contains("face 0"), "{face}");
    }
}
