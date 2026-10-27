//! The built-in file formats, registered like any plugin's: thin adapters
//! over `gw_io`. Splats: 3DGS PLY, SPZ, `.splat`, SOG. Meshes: glTF (read
//! and written as `.glb`), OBJ (read) and PLY (read by content, written as
//! one mesh with vertex colors).

use glam::{Mat3, Mat4};
use gw_core::SplatCloud;
use gw_core::mesh::{FlatMesh, MeshScene};
use gw_io::Format;
use gw_plugin_api::{MeshFormat, Registry, Resolver, SplatFile, SplatFormat};

struct IoFormat {
    format: Format,
    /// [`Format::extension`], as the slice [`SplatFormat::extensions`] returns.
    extension: [&'static str; 1],
}

impl SplatFormat for IoFormat {
    fn name(&self) -> &str {
        self.format.description()
    }

    fn extensions(&self) -> &[&str] {
        &self.extension
    }

    fn sniff(&self, data: &[u8]) -> bool {
        self.format.sniff(data)
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn read(&self, data: &[u8]) -> Result<SplatFile, String> {
        let imported = gw_io::read_format(self.format, data).map_err(|e| e.to_string())?;
        Ok(SplatFile {
            cloud: imported.cloud,
            antialiased: imported.antialiased,
        })
    }

    fn write(
        &self,
        cloud: &SplatCloud,
        antialiased: bool,
        mut out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        gw_io::write(self.format, cloud, antialiased, &mut out).map_err(|e| e.to_string())
    }
}

/// glTF, as `.glb` or `.gltf` with its buffers and images beside it.
struct Gltf;

impl MeshFormat for Gltf {
    fn name(&self) -> &str {
        gw_io::mesh::MeshFormat::Glb.description()
    }

    fn extensions(&self) -> &[&str] {
        &["glb", "gltf"]
    }

    fn sniff(&self, data: &[u8]) -> bool {
        gw_io::mesh::gltf::is_glb(data)
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<MeshScene, String> {
        gw_io::mesh::gltf::read_gltf(data, resolve).map_err(|e| e.to_string())
    }

    fn write(&self, scene: &MeshScene, mut out: &mut dyn std::io::Write) -> Result<(), String> {
        gw_io::mesh::write_scene_glb(scene, &mut out).map_err(|e| e.to_string())
    }
}

/// Wavefront OBJ with its materials (read only).
struct Obj;

impl MeshFormat for Obj {
    fn name(&self) -> &str {
        "Wavefront OBJ"
    }

    fn extensions(&self) -> &[&str] {
        &["obj"]
    }

    fn can_read(&self) -> bool {
        true
    }

    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<MeshScene, String> {
        gw_io::mesh::obj::read_obj(data, resolve).map_err(|e| e.to_string())
    }
}

/// PLY meshes. Splat PLYs share the extension, so files are only read as
/// meshes by content; written with the scene's own axes, so they line up
/// with splat PLYs in other tools.
struct PlyMesh;

impl MeshFormat for PlyMesh {
    fn name(&self) -> &str {
        gw_io::mesh::MeshFormat::Ply.description()
    }

    fn extensions(&self) -> &[&str] {
        &["ply"]
    }

    fn sniff(&self, data: &[u8]) -> bool {
        data.starts_with(b"ply") && !gw_io::ply::is_splat_ply(data) && gw_io::ply::is_mesh_ply(data)
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn writes_y_up(&self) -> bool {
        false
    }

    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<MeshScene, String> {
        gw_io::ply::read_mesh_ply(data, resolve).map_err(|e| e.to_string())
    }

    fn write(&self, scene: &MeshScene, mut out: &mut dyn std::io::Write) -> Result<(), String> {
        let mut flat = FlatMesh::default();
        scene.flatten_into(Mat4::IDENTITY, Mat3::IDENTITY, 1.0, &mut flat);
        gw_io::mesh::write_mesh_ply(&flat, &mut out).map_err(|e| e.to_string())
    }
}

pub(crate) fn register(registry: &mut Registry) {
    for format in Format::ALL {
        registry.register_format(IoFormat {
            format,
            extension: [format.extension()],
        });
    }
    // glTF first: it's offered first when saving.
    registry.register_mesh_format(Gltf);
    registry.register_mesh_format(PlyMesh);
    registry.register_mesh_format(Obj);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gw_core::mesh::{Material, Mesh, Primitive};
    use gw_plugin_api::{Reader, reader_for};

    use super::*;

    fn registry() -> Registry {
        let mut registry = Registry::default();
        register(&mut registry);
        registry
    }

    fn triangle() -> MeshScene {
        let primitive = Primitive::new(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            Arc::new(Material::default()),
        );
        MeshScene::single(Mesh::new("tri", vec![primitive]))
    }

    /// What `registry`'s formats read `data` (named `name`) as: a mesh's
    /// triangle count, or `None` for splats.
    fn read(registry: &Registry, name: &str, data: &[u8]) -> Option<usize> {
        match reader_for(registry.formats(), registry.mesh_formats(), name, data) {
            Some(Reader::Mesh(format)) => {
                let scene = format.read(data, &gw_io::mesh::no_files).unwrap();
                Some(scene.stats().triangles)
            }
            Some(Reader::Splats(_)) => None,
            None => panic!("{name}: no reader"),
        }
    }

    #[test]
    fn meshes_written_are_read_back_and_ply_splats_stay_splats() {
        let registry = registry();
        let writers: Vec<_> = registry
            .mesh_formats()
            .iter()
            .filter(|f| f.can_write())
            .collect();
        assert_eq!(writers.len(), 2, "glTF and PLY");
        for format in writers {
            let mut bytes = Vec::new();
            format.write(&triangle(), &mut bytes).unwrap();
            // Under a misleading name too: by content.
            let ext = format.extensions()[0];
            assert_eq!(
                read(&registry, &format!("t.{ext}"), &bytes),
                Some(1),
                "{}",
                format.name()
            );
            assert_eq!(
                read(&registry, "t.bin", &bytes),
                Some(1),
                "{}",
                format.name()
            );
        }
        let mut splats = gw_core::SplatCloud::with_capacity(1, 0);
        splats.positions.push([0.0; 3]);
        splats.scales.push([0.0; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(0.0);
        splats.sh_dc.push([0.0; 3]);
        let mut bytes = Vec::new();
        gw_io::write_splat_ply(&splats, &mut bytes).unwrap();
        assert_eq!(read(&registry, "s.ply", &bytes), None);
        let obj = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
        assert_eq!(read(&registry, "m.OBJ", obj), Some(1));
    }
}
