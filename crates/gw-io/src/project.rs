//! Project files (`.gwproj`): a whole scene with its layers and editor state,
//! to carry on working in a later session. Design notes in
//! `docs/design/project-files.md`.
//!
//! A project is a zip of stored (uncompressed) entries, so big ones read
//! straight out of the file's bytes and every part is an ordinary file:
//!
//! - `project.json`: the manifest (format version, layers with their
//!   transforms and colour adjustments, the app's own settings);
//! - `splats.ply`: every splat layer's splats in one 3DGS PLY, unbaked, with
//!   two extra properties: `gw_state` (selected/hidden/locked flags) and
//!   `gw_layer` (index into the manifest's layers);
//! - `meshes/<n>.glb`: each mesh layer's scene ([`write_scene_glb`]);
//! - `environment.hdr`: the environment map, if one is loaded.
//!
//! Deleted splats and removed layers aren't saved: like the undo history,
//! they only live as long as the session.

use std::borrow::Cow;
use std::io::{Cursor, Read, Seek, Write};
use std::sync::Arc;

use glam::{Quat, Vec3};
use gw_core::environment::HdrImage;
use gw_core::{
    ColorAdjust, ContactShadowSettings, Document, Layer, LayerContent, SplatCloud, SplatState, Trs,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::IoError;
use crate::mesh::{no_files, write_scene_glb};
use crate::ply::{read_splat_ply_extras, write_splat_ply_rows};

/// The file extension of projects.
pub const EXTENSION: &str = "gwproj";

const MANIFEST: &str = "project.json";
const SPLATS: &str = "splats.ply";
const ENVIRONMENT: &str = "environment.hdr";
/// Identifies the manifest.
const FORMAT: &str = "gausswerk-project";
/// Raised when older versions could no longer read what's written.
const VERSION: u32 = 1;
/// The PLY properties holding the editor state.
const STATE_PROPERTY: &str = "gw_state";
const LAYER_PROPERTY: &str = "gw_layer";
/// The splat flags kept in a project (deletion isn't).
const KEPT_FLAGS: u8 = SplatState::SELECTED | SplatState::HIDDEN | SplatState::LOCKED;

/// A project as read back.
pub struct Project {
    pub document: Document,
    /// `None`: the default sky.
    pub environment: Option<HdrImage>,
    /// What the app saved alongside (camera, lighting, ...): its own business.
    pub settings: Value,
}

/// Whether `data` looks like a project (a zip with a manifest).
pub fn is_project(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04")
        && ZipArchive::new(Cursor::new(data))
            .is_ok_and(|zip| zip.index_for_name(MANIFEST).is_some())
}

/// What a project file is written from. The document is shared rather than
/// copied: big scenes are gigabytes, so whoever saves must not edit it until
/// [`ProjectSave::write`] returns (an `Arc` can't be changed while shared).
/// Deleted splats and removed layers are left out as it's written.
pub struct ProjectSave {
    pub document: Arc<Document>,
    pub environment: Option<Arc<HdrImage>>,
    /// The app's own settings ([`Project::settings`]).
    pub settings: Value,
}

impl ProjectSave {
    /// Writes the project file.
    pub fn write(&self, out: impl Write + Seek) -> Result<(), IoError> {
        let doc = &*self.document;
        let mut zip = ZipWriter::new(out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        // Removed layers are dropped, so the others are renumbered; they're
        // written in the order they're shown, which is how they're read back.
        let mut new_index = vec![None; doc.layers.len()];
        let mut layers = Vec::new();
        let mut meshes = Vec::new();
        for i in doc.layers_in_order() {
            let layer = &doc.layers[i];
            if layer.removed {
                continue;
            }
            let index = layers.len();
            new_index[i] = Some(index as u16);
            let content = match &layer.content {
                LayerContent::Splats => ContentEntry::Splats,
                LayerContent::Mesh(scene) => {
                    let file = format!("meshes/{index}.glb");
                    meshes.push((file.clone(), scene));
                    ContentEntry::Mesh { file }
                }
            };
            layers.push(LayerEntry::new(layer, content));
        }
        let kept: Vec<u32> = (0..doc.splats.len() as u32)
            .filter(|&i| {
                let i = i as usize;
                !doc.state[i].is_deleted() && new_index[doc.layer_of[i] as usize].is_some()
            })
            .collect();
        let active_layer = new_index
            .get(doc.active_layer)
            .copied()
            .flatten()
            .map_or(0, usize::from);

        let has_splats = !kept.is_empty();
        let manifest = Manifest {
            format: FORMAT.into(),
            version: VERSION,
            generator: format!("Gausswerk {}", env!("CARGO_PKG_VERSION")),
            splats: has_splats.then(|| SPLATS.into()),
            layers,
            active_layer,
            environment: self.environment.as_ref().map(|env| EnvironmentEntry {
                file: ENVIRONMENT.into(),
                name: env.name.clone(),
            }),
            settings: self.settings.clone(),
        };
        zip.start_file(MANIFEST, stored).map_err(zip_error)?;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| IoError::Invalid(format!("project manifest: {e}")))?;
        zip.write_all(&json)?;

        if has_splats {
            // Zip entries over 4 GB need the zip64 format, which must be
            // asked for up front.
            let floats = 3
                + 3
                + 3
                + doc.splats.sh_rest_count
                + 1
                + 3
                + 4
                + 2
                + usize::from(doc.splats.filter_3d.is_some());
            let size = (kept.len() as u64) * (floats as u64) * 4 + 4096;
            zip.start_file(SPLATS, stored.large_file(size >= u64::from(u32::MAX)))
                .map_err(zip_error)?;
            let state = |i: usize| f32::from(doc.state[i].0 & KEPT_FLAGS);
            // Kept splats are all in kept layers.
            let layer = |i: usize| f32::from(new_index[doc.layer_of[i] as usize].unwrap_or(0));
            write_splat_ply_rows(
                &doc.splats,
                kept.iter().map(|&i| i as usize),
                &[(STATE_PROPERTY, &state), (LAYER_PROPERTY, &layer)],
                &mut zip,
            )?;
        }
        for (file, scene) in meshes {
            zip.start_file(file, stored).map_err(zip_error)?;
            write_scene_glb(scene, &mut zip)?;
        }
        if let Some(env) = &self.environment {
            zip.start_file(ENVIRONMENT, stored).map_err(zip_error)?;
            let pixels: Vec<image::Rgb<f32>> = env.pixels.iter().map(|&p| image::Rgb(p)).collect();
            // The encoder writes a scanline at a time: buffer it.
            let mut buffered = std::io::BufWriter::new(&mut zip);
            image::codecs::hdr::HdrEncoder::new(&mut buffered)
                .encode(&pixels, env.width as usize, env.height as usize)
                .map_err(|e| IoError::Invalid(format!("environment map: {e}")))?;
            buffered.flush()?;
        }
        zip.finish().map_err(zip_error)?;
        Ok(())
    }
}

/// Reads a project file.
pub fn read_project(data: &[u8]) -> Result<Project, IoError> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(zip_error)?;
    let manifest: Manifest = serde_json::from_slice(&entry(&mut zip, data, MANIFEST)?)
        .map_err(|e| IoError::Invalid(format!("project manifest: {e}")))?;
    if manifest.format != FORMAT {
        return Err(IoError::Invalid("not a Gausswerk project".into()));
    }
    if manifest.version > VERSION {
        return Err(IoError::Unsupported(format!(
            "project made by a newer Gausswerk (format version {}; this one reads up to {VERSION})",
            manifest.version
        )));
    }

    let mut layers = Vec::with_capacity(manifest.layers.len());
    for saved in &manifest.layers {
        let mut layer = match &saved.content {
            ContentEntry::Splats => Layer::new(saved.name.clone()),
            ContentEntry::Mesh { file } => {
                let bytes = entry(&mut zip, data, file)?;
                let scene = crate::mesh::gltf::read_gltf(&bytes, &no_files)
                    .map_err(|e| IoError::Invalid(format!("{file}: {e}")))?;
                Layer::mesh(saved.name.clone(), scene)
            }
        };
        layer.visible = saved.visible;
        layer.transform = saved.transform.to_trs();
        layer.adjust = saved.adjust.to_adjust();
        layer.contact_shadows = saved.contact_shadows.to_settings();
        layer.relit = saved.relit;
        layers.push(layer);
    }
    if layers.is_empty() {
        layers.push(Layer::new("Layer"));
    }

    let (splats, state, layer_of) = match &manifest.splats {
        Some(file) => {
            let bytes = entry(&mut zip, data, file)?;
            let (cloud, mut extras) =
                read_splat_ply_extras(&bytes, &[STATE_PROPERTY, LAYER_PROPERTY])?;
            let n = cloud.len();
            let layer_of: Vec<u16> = match extras.pop().flatten() {
                Some(values) => values.into_iter().map(|v| v as u16).collect(),
                None => vec![0; n],
            };
            let state: Vec<SplatState> = match extras.pop().flatten() {
                Some(values) => values
                    .into_iter()
                    .map(|v| SplatState(v as u8 & KEPT_FLAGS))
                    .collect(),
                None => vec![SplatState::default(); n],
            };
            if let Some(&bad) = layer_of
                .iter()
                .find(|&&l| layers.get(l as usize).is_none_or(Layer::is_mesh))
            {
                return Err(IoError::Invalid(format!(
                    "{file}: splats in layer {bad}, which isn't a splat layer"
                )));
            }
            (cloud, state, layer_of)
        }
        None => (SplatCloud::with_capacity(0, 0), Vec::new(), Vec::new()),
    };

    let mut document = Document::new(splats, "");
    document.state = state;
    document.layer_of = layer_of;
    document.active_layer = manifest.active_layer.min(layers.len() - 1);
    document.layers = layers;

    let environment = match &manifest.environment {
        Some(env) => {
            let bytes = entry(&mut zip, data, &env.file)?;
            let mut image = crate::mesh::read_environment(&env.file, &bytes)?;
            image.name = env.name.clone();
            Some(image)
        }
        None => None,
    };

    Ok(Project {
        document,
        environment,
        settings: manifest.settings,
    })
}

/// The bytes of the zip entry `name`: borrowed straight from `data` if it's
/// stored uncompressed (as projects are written), else decompressed.
fn entry<'a>(
    zip: &mut ZipArchive<Cursor<&'a [u8]>>,
    data: &'a [u8],
    name: &str,
) -> Result<Cow<'a, [u8]>, IoError> {
    let mut file = zip
        .by_name(name)
        .map_err(|e| IoError::Invalid(format!("project entry {name}: {e}")))?;
    // Opening the entry has read its local header, so its start is known.
    if file.compression() == CompressionMethod::Stored
        && let Some(start) = file.data_start()
    {
        let start = start as usize;
        let end = start + file.size() as usize;
        return data
            .get(start..end)
            .map(Cow::Borrowed)
            .ok_or(IoError::Truncated);
    }
    let mut bytes = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut bytes)?;
    Ok(Cow::Owned(bytes))
}

fn zip_error(e: zip::result::ZipError) -> IoError {
    match e {
        zip::result::ZipError::Io(e) => IoError::Io(e),
        e => IoError::Invalid(format!("project: {e}")),
    }
}

/// `project.json`. New fields need `#[serde(default)]` so older projects
/// still read.
#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    #[serde(default)]
    generator: String,
    /// The PLY holding every splat layer's splats; `None` if there are none.
    #[serde(default)]
    splats: Option<String>,
    layers: Vec<LayerEntry>,
    #[serde(default)]
    active_layer: usize,
    #[serde(default)]
    environment: Option<EnvironmentEntry>,
    #[serde(default)]
    settings: Value,
}

#[derive(Serialize, Deserialize)]
struct EnvironmentEntry {
    file: String,
    /// The name of the file it was loaded from.
    name: String,
}

#[derive(Serialize, Deserialize)]
struct LayerEntry {
    name: String,
    #[serde(flatten)]
    content: ContentEntry,
    #[serde(default = "yes")]
    visible: bool,
    #[serde(default)]
    transform: TrsEntry,
    #[serde(default)]
    adjust: AdjustEntry,
    #[serde(default)]
    contact_shadows: ContactShadowsEntry,
    #[serde(default = "yes")]
    relit: bool,
}

fn yes() -> bool {
    true
}

impl LayerEntry {
    fn new(layer: &Layer, content: ContentEntry) -> Self {
        let Trs {
            translation,
            rotation,
            scale,
        } = layer.transform;
        let ColorAdjust {
            hue_deg,
            saturation,
            brightness,
            opacity,
        } = layer.adjust;
        Self {
            name: layer.name.clone(),
            content,
            visible: layer.visible,
            transform: TrsEntry {
                translation: translation.into(),
                rotation: rotation.into(),
                scale: scale.into(),
            },
            adjust: AdjustEntry {
                hue_deg,
                saturation,
                brightness,
                opacity,
            },
            contact_shadows: ContactShadowsEntry::from(layer.contact_shadows),
            relit: layer.relit,
        }
    }
}

/// What a layer holds: `"kind": "splats"` (its splats are those in the PLY
/// with its index) or `"kind": "mesh"` with the scene's file.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum ContentEntry {
    Splats,
    Mesh { file: String },
}

/// [`ContactShadowSettings`]; projects from before them get the defaults.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct ContactShadowsEntry {
    casts: bool,
    receives: bool,
    captured: bool,
}

impl Default for ContactShadowsEntry {
    fn default() -> Self {
        Self::from(ContactShadowSettings::default())
    }
}

impl From<ContactShadowSettings> for ContactShadowsEntry {
    fn from(s: ContactShadowSettings) -> Self {
        Self {
            casts: s.casts,
            receives: s.receives,
            captured: s.captured,
        }
    }
}

impl ContactShadowsEntry {
    fn to_settings(&self) -> ContactShadowSettings {
        ContactShadowSettings {
            casts: self.casts,
            receives: self.receives,
            captured: self.captured,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct TrsEntry {
    translation: [f32; 3],
    /// A quaternion, `[x, y, z, w]`.
    rotation: [f32; 4],
    scale: [f32; 3],
}

impl Default for TrsEntry {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

impl TrsEntry {
    fn to_trs(&self) -> Trs {
        Trs {
            translation: Vec3::from(self.translation),
            // Normalizing a unit quaternion can change its last bits.
            rotation: match Quat::from_array(self.rotation) {
                q if q.is_normalized() => q,
                q => q.normalize(),
            },
            scale: Vec3::from(self.scale),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct AdjustEntry {
    hue_deg: f32,
    saturation: f32,
    brightness: f32,
    opacity: f32,
}

impl Default for AdjustEntry {
    fn default() -> Self {
        let ColorAdjust {
            hue_deg,
            saturation,
            brightness,
            opacity,
        } = ColorAdjust::IDENTITY;
        Self {
            hue_deg,
            saturation,
            brightness,
            opacity,
        }
    }
}

impl AdjustEntry {
    fn to_adjust(&self) -> ColorAdjust {
        ColorAdjust {
            hue_deg: self.hue_deg,
            saturation: self.saturation,
            brightness: self.brightness,
            opacity: self.opacity,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;
    use gw_core::mesh::{Material, Mesh, MeshScene, Primitive};

    fn cloud(n: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, 9);
        for i in 0..n {
            c.positions.push([i as f32, 0.0, 0.0]);
            c.scales.push([-1.0; 3]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(i as f32 * 0.1);
            c.sh_dc.push([0.1, 0.2, i as f32]);
            c.sh_rest.extend((0..9).map(|k| (i * 10 + k) as f32));
        }
        c
    }

    fn mesh_scene() -> MeshScene {
        let p = Primitive::new(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            Arc::new(Material::default()),
        );
        let mut scene = MeshScene::single(Mesh::new("tri", vec![p]));
        scene.nodes[0].visible = false;
        scene
    }

    /// Layers: 0 splats (moved, tinted, added: not captured, not receiving
    /// contact shadows), 1 mesh (hidden), 2 removed splats,
    /// 3 splats (active). Splat 1 is deleted, splat 2 hidden + selected.
    fn document() -> Document {
        let mut doc = Document::new(cloud(6), "first");
        doc.layers[0].transform.translation = Vec3::new(1.0, 2.0, 3.0);
        doc.layers[0].transform.rotation = Quat::from_rotation_y(0.5);
        doc.layers[0].adjust.hue_deg = 30.0;
        doc.layers[0].contact_shadows.captured = false;
        doc.layers[0].contact_shadows.receives = false;
        doc.layers[0].relit = false;
        let mut mesh = Layer::mesh("mesh", mesh_scene());
        mesh.visible = false;
        mesh.transform.scale = Vec3::splat(2.0);
        doc.layers.push(mesh);
        let mut removed = Layer::new("removed");
        removed.removed = true;
        doc.layers.push(removed);
        doc.layers.push(Layer::new("last"));
        doc.layer_of = vec![0, 0, 0, 2, 3, 3];
        doc.state[1].set(SplatState::DELETED, true);
        doc.state[2].set(SplatState::HIDDEN | SplatState::SELECTED, true);
        doc.active_layer = 3;
        doc
    }

    fn round_trip(doc: &Arc<Document>, environment: Option<Arc<HdrImage>>) -> Project {
        let settings = serde_json::json!({ "camera": { "fov": 50 } });
        let mut bytes = Cursor::new(Vec::new());
        let save = ProjectSave {
            document: doc.clone(),
            environment,
            settings,
        };
        save.write(&mut bytes).unwrap();
        let bytes = bytes.into_inner();
        assert!(is_project(&bytes));
        read_project(&bytes).unwrap()
    }

    #[test]
    fn document_round_trips_without_deleted_splats_and_removed_layers() {
        let doc = Arc::new(document());
        let env = Arc::new(HdrImage::new(
            "sky.exr",
            2,
            1,
            vec![[1.0, 0.5, 0.25], [2.0; 3]],
        ));
        let project = round_trip(&doc, Some(env));
        let back = &project.document;

        assert_eq!(back.layers.len(), 3);
        assert_eq!(back.layers[0], doc.layers[0]);
        assert_eq!(back.layers[2], doc.layers[3]);
        assert_eq!(back.active_layer, 2);
        let mesh = &back.layers[1];
        assert_eq!((mesh.name.as_str(), mesh.visible), ("mesh", false));
        assert_eq!(mesh.transform, doc.layers[1].transform);
        let scene = mesh.mesh_scene().unwrap();
        assert!(!scene.nodes[0].visible);
        assert_eq!(scene.stats().triangles, 1);

        // Splats 0, 2, 4, 5 are kept: 1 is deleted, 3 is in the removed layer.
        let kept = [0, 2, 4, 5];
        assert_eq!(back.splats.len(), 4);
        assert_eq!(back.splats.sh_rest_count, 9);
        assert_eq!(back.layer_of, [0, 0, 2, 2]);
        for (j, &i) in kept.iter().enumerate() {
            assert_eq!(back.splats.positions[j], doc.splats.positions[i]);
            assert_eq!(back.splats.sh_dc[j], doc.splats.sh_dc[i]);
            assert_eq!(
                back.splats.sh_rest[j * 9..(j + 1) * 9],
                doc.splats.sh_rest[i * 9..(i + 1) * 9]
            );
            assert_eq!(back.state[j], doc.state[i]);
        }

        let env = project.environment.unwrap();
        assert_eq!(
            (env.name.as_str(), env.width, env.height),
            ("sky.exr", 2, 1)
        );
        // Radiance HDR keeps about 1 % precision.
        assert!((env.pixels[0][1] - 0.5).abs() < 0.01 && (env.pixels[1][0] - 2.0).abs() < 0.02);
        assert_eq!(project.settings["camera"]["fov"], 50);
    }

    #[test]
    fn layers_are_saved_in_the_order_shown() {
        // Shown bottom to top: last, first, mesh (and the removed one).
        let mut doc = document();
        doc.layer_order = vec![3, 0, 2, 1];
        let doc = Arc::new(doc);
        let back = round_trip(&doc, None).document;
        let names: Vec<&str> = back.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["last", "first", "mesh"]);
        assert_eq!(back.layers_in_order(), [0, 1, 2]);
        // Splats follow their layers, and the active one stays active.
        assert_eq!(back.layer_of, [1, 1, 0, 0]);
        assert_eq!(back.layers[back.active_layer].name, "last");
    }

    #[test]
    fn mesh_only_project() {
        let mut layer = Layer::mesh("only", mesh_scene());
        layer.transform = Trs::from_matrix(Mat4::from_translation(Vec3::X));
        let doc = Arc::new(Document::with_layer(layer));
        let project = round_trip(&doc, None);
        assert!(project.document.splats.is_empty());
        assert_eq!(project.document.layers.len(), 1);
        assert!(project.document.layers[0].is_mesh());
        assert!(project.environment.is_none());
    }

    /// Times saving and reopening a real scene as a project:
    /// `GAUSSWERK_TEST_SPLATS=scene.ply cargo test --release -p gw-io -- --ignored real_project --nocapture`
    #[test]
    #[ignore]
    fn real_project_round_trip() {
        let Ok(path) = std::env::var("GAUSSWERK_TEST_SPLATS") else {
            return;
        };
        let data = std::fs::read(&path).unwrap();
        let cloud = crate::read_any(&path, &data).unwrap().cloud;
        drop(data);
        let mut doc = Document::new(cloud, "scene");
        // Delete every tenth splat, so saving compacts.
        for s in doc.state.iter_mut().step_by(10) {
            s.set(SplatState::DELETED, true);
        }
        let live = doc.live_count();
        let file = std::env::temp_dir().join("gausswerk_real_project.gwproj");
        let t = std::time::Instant::now();
        let save = ProjectSave {
            document: Arc::new(doc),
            environment: None,
            settings: Value::Null,
        };
        let out = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
        save.write(out).unwrap();
        let saved = t.elapsed();
        let size = std::fs::metadata(&file).unwrap().len();
        let t = std::time::Instant::now();
        let bytes = std::fs::read(&file).unwrap();
        let project = read_project(&bytes).unwrap();
        let opened = t.elapsed();
        std::fs::remove_file(&file).ok();
        eprintln!(
            "{} splats: saved {saved:.2?} ({:.2} GB), opened {opened:.2?}",
            project.document.splats.len(),
            size as f64 / 1e9
        );
        assert_eq!(project.document.splats.len(), live);
    }

    #[test]
    fn newer_versions_are_refused() {
        let mut bytes = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(&mut bytes);
        zip.start_file(MANIFEST, SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"format": "gausswerk-project", "version": 99, "layers": []}"#)
            .unwrap();
        zip.finish().unwrap();
        let err = read_project(&bytes.into_inner()).err().unwrap();
        assert!(err.to_string().contains("newer"), "{err}");
    }
}
