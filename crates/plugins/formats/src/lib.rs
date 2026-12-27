//! The built-in file formats, registered like any plugin's: thin adapters
//! over `gw_io`. Splats: 3DGS PLY, SPZ, `.splat`, SOG, compressed PLY,
//! `.ksplat` (read), glTF (written). Meshes: glTF, with its splats (read,
//! and written as `.glb`), OBJ (read) and PLY (read by content, written as
//! one mesh with vertex colors).
//! Projects: `.gwproj`; glTF scenes, meshes and splats (written).

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

use std::sync::Arc;

use glam::{Mat3, Mat4, Vec3};
use gw_core::SplatCloud;
use gw_core::lighting::LightingSettings;
use gw_core::mesh::{FlatMesh, MeshFile, MeshScene};
use gw_io::Format;
use gw_io::ply::PlyKind;
use gw_io::project::{Project, ProjectSave};
use gw_plugin_headless::serde::{Deserialize, Serialize};
use gw_plugin_headless::{
    FileFormats, HeadlessPlugin, HeadlessRegistry, MeshFormat, ProjectFormat, Resolver, Scene,
    SceneCamera, SourceFile, SplatFile, SplatFormat, ViewSettings, WriteSeek, glam, gw_core,
    serde_json,
};

/// The File Formats plugin.
pub struct FormatsPlugin;

/// The plugin, as the app and `gwcli` register it: the app's build script
/// calls `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl HeadlessPlugin {
    FormatsPlugin
}

impl HeadlessPlugin for FormatsPlugin {
    fn id(&self) -> &str {
        "gausswerk.formats"
    }

    fn name(&self) -> &str {
        "File Formats"
    }

    fn register(&self, registry: &mut HeadlessRegistry) {
        register(&mut registry.formats);
    }
}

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

    fn suffix(&self) -> &str {
        self.format.suffix()
    }

    fn sniff(&self, file: &SourceFile) -> bool {
        file.open().is_ok_and(|file| self.format.sniff(file))
    }

    /// glTF's splats are read by [`Gltf`], the mesh format, which keeps
    /// them apart and places them by their nodes, beside the file's meshes.
    fn can_read(&self) -> bool {
        self.format != Format::GltfSplats
    }

    fn can_write(&self) -> bool {
        self.format.can_write()
    }

    fn writes_y_up(&self) -> bool {
        self.format == Format::GltfSplats
    }

    /// PLY is read a part at a time, as its files are the big ones: the others
    /// are compressed.
    fn read(&self, file: &SourceFile, _resolve: Resolver<'_>) -> Result<SplatFile, String> {
        let imported = match self.format {
            Format::Ply | Format::CompressedPly => gw_io::read_ply(file.open()?, file.size()),
            format => gw_io::read_format(format, &file.bytes()?),
        };
        let imported = imported.map_err(|e| e.to_string())?;
        // Every field, not `..SplatFile::new`: a field added to the API
        // should stop this building until the formats say what they read.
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

    fn sniff(&self, file: &SourceFile) -> bool {
        gw_io::mesh::gltf::is_glb(&file.head(4))
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn read(&self, file: &SourceFile, resolve: Resolver<'_>) -> Result<MeshFile, String> {
        gw_io::mesh::gltf::read_gltf_file(&file.bytes()?, resolve).map_err(|e| e.to_string())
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

    fn read(&self, file: &SourceFile, resolve: Resolver<'_>) -> Result<MeshFile, String> {
        gw_io::mesh::obj::read_obj(&file.bytes()?, resolve).map_err(|e| e.to_string())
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

    fn sniff(&self, file: &SourceFile) -> bool {
        (file.open()).is_ok_and(|file| PlyKind::of(file) == Some(PlyKind::Mesh))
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

    fn read(&self, file: &SourceFile, resolve: Resolver<'_>) -> Result<MeshFile, String> {
        gw_io::ply::read_mesh_ply(&file.bytes()?, resolve).map_err(|e| e.to_string())
    }

    fn write(&self, scene: &MeshScene, mut out: &mut dyn std::io::Write) -> Result<(), String> {
        let mut flat = FlatMesh::default();
        scene.flatten_into(Mat4::IDENTITY, Mat3::IDENTITY, 1.0, &mut flat);
        gw_io::mesh::write_mesh_ply(&flat, &mut out).map_err(|e| e.to_string())
    }
}

/// Gausswerk's own projects (`gw_io::project`): everything, to carry on
/// working later. The app saves with this one (File → Save Project).
pub struct GwProject;

/// What a project keeps besides the document (`gw_io::project` stores it as
/// opaque JSON). Fields added later need defaults, so older projects still
/// open.
#[derive(Serialize, Deserialize, Default)]
#[serde(crate = "gw_plugin_headless::serde", default)]
struct ProjectSettings {
    camera: Option<CameraSettings>,
    view: Option<ViewSettings>,
    lighting: Option<LightingSettings>,
}

/// A [`SceneCamera`] as saved.
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_headless::serde")]
struct CameraSettings {
    target: [f32; 3],
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_degrees: f32,
    orthographic: bool,
    fly_speed: f32,
}

impl CameraSettings {
    fn new(camera: &SceneCamera) -> Self {
        Self {
            target: camera.target.into(),
            yaw: camera.yaw,
            pitch: camera.pitch,
            distance: camera.distance,
            fov_degrees: camera.fov_y.to_degrees(),
            orthographic: camera.orthographic,
            fly_speed: camera.fly_speed,
        }
    }

    /// The camera, unless what's saved can't be one.
    fn camera(&self) -> Option<SceneCamera> {
        let target = Vec3::from(self.target);
        let finite = target.is_finite()
            && self.distance.is_finite()
            && self.distance > 0.0
            && self.yaw.is_finite()
            && self.pitch.is_finite();
        // Every field, with no `..`: one added to the API should stop this
        // building until projects save it (as `ProjectSettings` below).
        finite.then(|| SceneCamera {
            target,
            yaw: self.yaw,
            pitch: self.pitch,
            distance: self.distance,
            fov_y: self.fov_degrees.to_radians(),
            orthographic: self.orthographic,
            fly_speed: self.fly_speed,
        })
    }
}

impl ProjectFormat for GwProject {
    fn name(&self) -> &str {
        "Gausswerk project"
    }

    fn extensions(&self) -> &[&str] {
        &[gw_io::project::EXTENSION]
    }

    fn sniff(&self, file: &SourceFile) -> bool {
        file.open().is_ok_and(gw_io::project::is_project)
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    /// Projects hold every file they need.
    fn read(&self, file: &SourceFile, _resolve: Resolver<'_>) -> Result<Scene, String> {
        let Project {
            mut document,
            settings,
            left_out,
        } = gw_io::project::read_project(file.open()?).map_err(|e| e.to_string())?;
        // Projects of 0.8 and before have one captured light, the scene's.
        let captured_light = settings["lighting"]["captured_light"].as_f64();
        if let Some(light) = captured_light.map(|l| l as f32).filter(|l| *l > 0.0) {
            for i in 0..document.layers().len() {
                document.layer_mut(i).captured_light = light;
            }
        }
        // Settings that don't parse (from a newer version, say) are left
        // out rather than refusing the scene.
        let settings: ProjectSettings = serde_json::from_value(settings).unwrap_or_default();
        if let Some(lighting) = settings.lighting {
            document.set_lighting(lighting);
        }
        // Every field, with no `..Scene::new`: one added to the API should
        // stop this building until projects save it.
        Ok(Scene {
            document: Arc::new(document),
            camera: settings.camera.as_ref().and_then(CameraSettings::camera),
            view: settings.view,
            left_out,
        })
    }

    fn write(&self, scene: &Scene, out: &mut dyn WriteSeek) -> Result<(), String> {
        let settings = ProjectSettings {
            camera: scene.camera.as_ref().map(CameraSettings::new),
            view: scene.view.clone(),
            lighting: Some(scene.document.lighting().clone()),
        };
        let save = ProjectSave {
            document: Arc::clone(&scene.document),
            settings: serde_json::to_value(&settings)
                .map_err(|e| format!("the project settings: {e}"))?,
        };
        save.write(out).map_err(|e| e.to_string())
    }
}

/// glTF of the whole scene, for other tools (written only: the glTF mesh
/// format reads such files): the visible mesh layers' node trees and each
/// visible splat layer as a splat primitive (`KHR_gaussian_splatting`),
/// each layer under a node with its transform, the scene stood Y-up.
/// Colors are baked in; what glTF has no place for (crop volumes, lighting,
/// the camera) is left out.
struct GltfScene;

impl ProjectFormat for GltfScene {
    fn name(&self) -> &str {
        "glTF scene (.glb)"
    }

    fn extensions(&self) -> &[&str] {
        &["glb"]
    }

    fn can_write(&self) -> bool {
        true
    }

    fn write(&self, scene: &Scene, mut out: &mut dyn WriteSeek) -> Result<(), String> {
        let doc = &scene.document;
        let root = Mat4::from_quat(doc.up_axis().to_y_up());
        let file = MeshFile {
            scene: gw_core::layer::export_meshes(doc, root),
            splats: gw_core::layer::export_splats(doc, root),
            ..MeshFile::default()
        };
        gw_io::mesh::write_file_glb(&file, &mut out).map_err(|e| e.to_string())
    }
}

pub(crate) fn register(formats: &mut FileFormats) {
    for format in Format::ALL {
        formats.register_format(IoFormat {
            format,
            extension: [format.extension()],
        });
    }
    // glTF first: it's offered first when saving.
    formats.register_mesh_format(Gltf);
    formats.register_mesh_format(PlyMesh);
    formats.register_mesh_format(Obj);
    formats.register_project_format(GwProject);
    formats.register_project_format(GltfScene);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gw_core::UpAxis;
    use gw_core::mesh::{Material, Mesh, Primitive};
    use gw_plugin_headless::FileFormat;

    use super::*;

    fn formats() -> FileFormats {
        let mut formats = FileFormats::default();
        register(&mut formats);
        formats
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

    /// What `formats` read `data` (named `name`) as: a mesh's
    /// triangle count, or `None` for splats.
    fn read(formats: &FileFormats, name: &str, data: &[u8]) -> Option<usize> {
        let file = SourceFile::from_bytes(name, data.to_vec());
        match formats.reader_for(&file) {
            Some(FileFormat::Mesh(format)) => {
                let file = format.read(&file, &gw_io::mesh::no_files).unwrap();
                Some(file.scene.stats().triangles)
            }
            Some(FileFormat::Splats(_)) => None,
            Some(FileFormat::Project(_)) => panic!("{name}: read as a project"),
            None => panic!("{name}: no reader"),
        }
    }

    #[test]
    fn meshes_written_are_read_back_and_ply_splats_stay_splats() {
        let formats = formats();
        let writers: Vec<_> = formats.meshes.iter().filter(|f| f.can_write()).collect();
        assert_eq!(writers.len(), 2, "glTF and PLY");
        for format in writers {
            let mut bytes = Vec::new();
            format.write(&triangle(), &mut bytes).unwrap();
            // Under a misleading name too: by content.
            let ext = format.extensions()[0];
            assert_eq!(
                read(&formats, &format!("t.{ext}"), &bytes),
                Some(1),
                "{}",
                format.name()
            );
            assert_eq!(
                read(&formats, "t.bin", &bytes),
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
        assert_eq!(read(&formats, "s.ply", &bytes), None);
        let obj = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
        assert_eq!(read(&formats, "m.OBJ", obj), Some(1));
    }

    #[test]
    fn projects_keep_the_camera_and_settings() {
        let mut doc = gw_core::Document::with_layer(gw_core::Layer::mesh("Tri", triangle()));
        let lighting = LightingSettings {
            sun: true,
            exposure: 1.5,
            ..LightingSettings::default()
        };
        doc.set_lighting(lighting.clone());
        doc.set_up_axis(UpAxis::PosZ);
        let camera = SceneCamera {
            orthographic: true,
            fly_speed: 2.5,
            ..SceneCamera::looking_from(Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO, UpAxis::PosZ, 0.7)
        };
        let view = ViewSettings {
            max_sh_degree: 1,
            grid: false,
            ..Default::default()
        };
        let scene = Scene {
            camera: Some(camera.clone()),
            view: Some(view),
            ..Scene::new(doc)
        };
        let mut bytes = std::io::Cursor::new(Vec::new());
        GwProject.write(&scene, &mut bytes).unwrap();
        // By content, whatever the name.
        let file = SourceFile::from_bytes("scene.zip", bytes.into_inner());
        let formats = formats();
        let Some(FileFormat::Project(format)) = formats.reader_for(&file) else {
            panic!("not read as a project");
        };
        let read = format.read(&file, &gw_io::mesh::no_files).unwrap();
        assert_eq!(read.document.layers()[0].name, "Tri");
        let got = read.camera.unwrap();
        let up = read.document.up_axis();
        assert_eq!(up, UpAxis::PosZ);
        assert!(got.eye(up).abs_diff_eq(camera.eye(up), 1e-4));
        assert_eq!((got.orthographic, got.fly_speed), (true, 2.5));
        assert!((got.fov_y - 0.7).abs() < 1e-5);
        let got = read.view.unwrap();
        assert_eq!((got.max_sh_degree, got.grid), (1, false));
        assert_eq!(*read.document.lighting(), lighting);
        assert!(read.document.environment().is_none());
    }

    #[test]
    fn a_project_with_the_scenes_captured_light_gives_it_to_its_layers() {
        let mut splats = SplatCloud::with_capacity(1, 0);
        splats.positions.push([0.0; 3]);
        splats.scales.push([0.0; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(0.0);
        splats.sh_dc.push([0.0; 3]);
        let save = ProjectSave {
            document: Arc::new(gw_core::Document::new(splats, "scan")),
            settings: serde_json::json!({ "lighting": { "relight": true, "captured_light": 2.0 } }),
        };
        let mut bytes = std::io::Cursor::new(Vec::new());
        save.write(&mut bytes).unwrap();
        let file = SourceFile::from_bytes("a.gwproj", bytes.into_inner());
        let read = GwProject.read(&file, &gw_io::mesh::no_files).unwrap();
        assert_eq!(read.document.layers()[0].captured_light, 2.0);
        assert!(read.document.lighting().relight);
    }

    #[test]
    fn glb_splats_save_y_up_and_read_back_through_the_gltf_mesh_format() {
        let formats = formats();
        let splats = formats
            .splats
            .iter()
            .find(|f| f.writes_y_up())
            .expect("glTF splats");
        assert_eq!(splats.extensions(), ["glb"]);
        assert!(splats.can_write() && !splats.can_read());
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([1.0, 2.0, 3.0]);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(0.0);
        cloud.sh_dc.push([0.0; 3]);
        let mut bytes = Vec::new();
        splats.write(&cloud, false, &mut bytes).unwrap();
        let file = SourceFile::from_bytes("s.glb", bytes);
        let Some(FileFormat::Mesh(format)) = formats.reader_for(&file) else {
            panic!("not read as a glTF");
        };
        let file = format.read(&file, &gw_io::mesh::no_files).unwrap();
        assert_eq!(file.scene.stats().meshes, 0);
        assert_eq!(file.splats[0].cloud.positions, cloud.positions);
    }
}
