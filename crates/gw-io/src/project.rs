//! Project files (`.gwproj`): a whole scene with its layers and editor state,
//! to carry on working in a later session.
//!
//! A project is a zip of stored (uncompressed) entries, so big ones read
//! straight out of the file's bytes and every part is an ordinary file:
//!
//! - `project.json`: the manifest (format version, layers with their
//!   transforms and colour adjustments, the app's own settings);
//! - `splats/<n>.ply`: splat layer *n*'s splats as a 3DGS PLY, unbaked, with
//!   only the SH bands the layer uses (all splats in a document share the
//!   widest layer's layout, padded with zeros) and an extra property
//!   `gw_state` (selected/hidden/locked flags). Format version 1 had one
//!   `splats.ply` for all layers, padded, with `gw_layer` naming the layer;
//!   it still reads;
//! - `meshes/<n>.glb`: each mesh layer's scene ([`write_scene_glb`]), its
//!   hidden faces too;
//! - `meshes/<n>.faces`: which of its faces are selected, hidden and locked,
//!   if any are ([`faces`]);
//! - `environment.hdr`: the document's environment map, if it has one.
//!
//! The manifest also holds the kept measurements and the saved views, in
//! world space.
//!
//! Deleted splats and removed layers aren't saved: like the undo history,
//! they only live as long as the session.

mod faces;

use std::borrow::Cow;
use std::io::{Cursor, Read, Seek, Write};
use std::sync::Arc;

use glam::{Quat, Vec3};
use gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_core::crop::{Crop, CropShape, CropVolume};
use gw_core::faces::FaceStates;
use gw_core::measure::{MeasureKind, Measurement};
use gw_core::plugin_data::PluginData;
use gw_core::saved_view::{SavedView, ViewPose};
use gw_core::{
    ColorAdjust, ContactShadowSettings, Document, DocumentParts, Layer, LayerContent, SplatCloud,
    SplatState, StateFlags, Trs, sh_bands,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::IoError;
use crate::mesh::{no_files, write_scene_glb};
use crate::ply::{SplatPly, write_splat_ply_rows};

/// The file extension of projects.
pub const EXTENSION: &str = "gwproj";

const MANIFEST: &str = "project.json";
const ENVIRONMENT: &str = "environment.hdr";
/// Identifies the manifest.
const FORMAT: &str = "gausswerk-project";
/// Raised when older versions could no longer read what's written.
const VERSION: u32 = 2;
/// The PLY properties holding the editor state.
const STATE_PROPERTY: &str = "gw_state";
const LAYER_PROPERTY: &str = "gw_layer";
/// The splat flags kept in a project (deletion isn't).
const KEPT_FLAGS: StateFlags = SplatState::SELECTED
    .union(SplatState::HIDDEN)
    .union(SplatState::LOCKED);

/// A project as read back. The document holds its environment map
/// ([`gw_core::Snapshot::environment`]).
pub struct Project {
    pub document: Document,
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
    /// The app's own settings ([`Project::settings`]).
    pub settings: Value,
}

impl ProjectSave {
    /// Writes the project file.
    pub fn write(&self, out: impl Write + Seek) -> Result<(), IoError> {
        let doc = &*self.document;
        let mut zip = ZipWriter::new(out);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        // Each kept layer's kept splats, in index order.
        let mut rows: Vec<Vec<u32>> = vec![Vec::new(); doc.layers().len()];
        for (i, (state, &layer)) in doc.states().iter().zip(doc.layer_of()).enumerate() {
            let layer = usize::from(layer);
            if !state.is_deleted() && !doc.layers()[layer].removed {
                rows[layer].push(i as u32);
            }
        }

        // Removed layers are dropped, so the others are renumbered; they're
        // written in the order they're shown, which is how they're read back.
        let mut new_index = vec![None; doc.layers().len()];
        let mut layers = Vec::new();
        let mut splat_files = Vec::new();
        let mut meshes = Vec::new();
        let mut face_files = Vec::new();
        for &i in doc.layer_order() {
            let layer = &doc.layers()[i];
            if layer.removed {
                continue;
            }
            let index = layers.len();
            new_index[i] = Some(index as u16);
            let content = match &layer.content {
                LayerContent::Splats => {
                    let file = (!rows[i].is_empty()).then(|| format!("splats/{index}.ply"));
                    if let Some(file) = &file {
                        splat_files.push((file.clone(), i));
                    }
                    ContentEntry::Splats { file }
                }
                LayerContent::Mesh(scene) => {
                    let file = format!("meshes/{index}.glb");
                    meshes.push((file.clone(), scene));
                    let faces = faces::write(doc.faces(), i, scene).map(|bytes| {
                        let file = format!("meshes/{index}.faces");
                        face_files.push((file.clone(), bytes));
                        file
                    });
                    ContentEntry::Mesh { file, faces }
                }
            };
            layers.push(LayerEntry::new(layer, content));
        }
        let active_layer = new_index
            .get(doc.active_layer())
            .copied()
            .flatten()
            .map_or(0, usize::from);

        let manifest = Manifest {
            format: FORMAT.into(),
            version: VERSION,
            generator: format!("Gausswerk {}", env!("CARGO_PKG_VERSION")),
            splats: None,
            layers,
            active_layer,
            units_per_meter: doc.units_per_meter(),
            environment: doc.environment().map(|env| EnvironmentEntry {
                file: ENVIRONMENT.into(),
                name: env.name.clone(),
            }),
            settings: self.settings.clone(),
            plugin_data: doc.plugin_data().clone(),
            measurements: doc
                .measurements()
                .iter()
                .map(MeasurementEntry::from)
                .collect(),
            views: doc.views().iter().map(ViewEntry::from).collect(),
            paths: doc.paths().iter().map(PathEntry::from).collect(),
        };
        zip.start_file(MANIFEST, stored).map_err(zip_error)?;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| IoError::Invalid(format!("project manifest: {e}")))?;
        zip.write_all(&json)?;

        // All splats share the widest layer's SH layout; each file keeps only
        // the bands its layer uses.
        let bands = if splat_files.is_empty() {
            Vec::new()
        } else {
            sh_bands::layer_bands(doc)
        };
        let state = |i: usize| f32::from(doc.states()[i].bits() & KEPT_FLAGS.bits());
        for (file, layer) in splat_files {
            let rows = &rows[layer];
            let sh_rest_count = 3 * sh_bands::coefficients(bands[layer]);
            let floats = 3 + 3 + 3 + sh_rest_count + 1 + 3 + 4 + 1;
            let floats = floats + usize::from(doc.splats().filter_3d.is_some());
            // Zip entries over 4 GB need the zip64 format, which must be
            // asked for up front.
            let size = (rows.len() as u64) * (floats as u64) * 4 + 4096;
            zip.start_file(file, stored.large_file(size >= u64::from(u32::MAX)))
                .map_err(zip_error)?;
            write_splat_ply_rows(
                doc.splats(),
                rows.iter().map(|&i| i as usize),
                sh_rest_count,
                &[(STATE_PROPERTY, &state)],
                &mut zip,
            )?;
        }
        for (file, scene) in meshes {
            zip.start_file(file, stored).map_err(zip_error)?;
            write_scene_glb(scene, &mut zip)?;
        }
        for (file, bytes) in face_files {
            zip.start_file(file, stored).map_err(zip_error)?;
            zip.write_all(&bytes)?;
        }
        if let Some(env) = doc.environment() {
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
    let mut face_states = FaceStates::default();
    for saved in &manifest.layers {
        let mut layer = match &saved.content {
            ContentEntry::Splats { .. } => Layer::new(saved.name.clone()),
            ContentEntry::Mesh { file, faces } => {
                let bytes = entry(&mut zip, data, file)?;
                let scene = crate::mesh::gltf::read_gltf(&bytes, &no_files)
                    .map_err(|e| IoError::Invalid(format!("{file}: {e}")))?;
                if let Some(faces) = faces {
                    let bytes = entry(&mut zip, data, faces)?;
                    faces::read(&bytes, faces, layers.len(), &scene, &mut face_states)?;
                }
                Layer::mesh(saved.name.clone(), scene)
            }
        };
        layer.visible = saved.visible;
        layer.transform = saved.transform.to_trs();
        layer.adjust = saved.adjust.to_adjust();
        layer.contact_shadows = saved.contact_shadows.to_settings();
        layer.relit = saved.relit;
        layer.light_baked = saved.light_baked;
        layer.crop = saved.crop.as_ref().and_then(CropEntry::to_crop);
        layer.plugin_data = saved.plugin_data.clone();
        if let Some(root) = &saved.capture {
            let frame = saved.capture_frame.as_ref().map(FrameEntry::to_similarity);
            layer.capture = read_capture(root, frame);
        }
        layers.push(layer);
    }
    if layers.is_empty() {
        layers.push(Layer::new("Layer"));
    }

    // The splat files: each layer's own, or (format version 1) one shared
    // file whose splats name their layer in `gw_layer`.
    let mut files: Vec<(&str, Option<u16>)> = Vec::new();
    if let Some(file) = &manifest.splats {
        files.push((file, None));
    }
    for (index, saved) in manifest.layers.iter().enumerate() {
        if let ContentEntry::Splats { file: Some(file) } = &saved.content {
            files.push((file, Some(index as u16)));
        }
    }
    let bytes = files
        .iter()
        .map(|(file, _)| entry(&mut zip, data, file))
        .collect::<Result<Vec<_>, _>>()?;
    let plys = bytes
        .iter()
        .map(|b| SplatPly::parse(b))
        .collect::<Result<Vec<_>, _>>()?;

    // One cloud in the widest file's SH layout, read straight into.
    let total = plys.iter().map(SplatPly::len).sum();
    let sh_rest_count = plys.iter().map(SplatPly::sh_rest_count).max().unwrap_or(0);
    let mut splats = SplatCloud::with_capacity(total, sh_rest_count);
    if plys.iter().any(SplatPly::has_filter_3d) {
        splats.filter_3d = Some(Vec::with_capacity(total));
    }
    let mut state = Vec::with_capacity(total);
    let mut layer_of = Vec::with_capacity(total);
    for (ply, &(file, layer)) in plys.iter().zip(&files) {
        let mut extras = ply.read_into(&mut splats, &[STATE_PROPERTY, LAYER_PROPERTY])?;
        let (start, n) = (layer_of.len(), ply.len());
        match (layer, extras.pop().flatten()) {
            (Some(layer), _) => layer_of.extend(std::iter::repeat_n(layer, n)),
            (None, Some(values)) => layer_of.extend(values.into_iter().map(|v| v as u16)),
            (None, None) => layer_of.extend(std::iter::repeat_n(0, n)),
        }
        match extras.pop().flatten() {
            Some(values) => {
                state.extend(
                    values
                        .into_iter()
                        .map(|v| SplatState::from_bits(v as u8 & KEPT_FLAGS.bits())),
                );
            }
            None => state.extend(std::iter::repeat_n(SplatState::default(), n)),
        }
        if let Some(&bad) = layer_of[start..]
            .iter()
            .find(|&&l| layers.get(l as usize).is_none_or(Layer::is_mesh))
        {
            return Err(IoError::Invalid(format!(
                "{file}: splats in layer {bad}, which isn't a splat layer"
            )));
        }
    }

    // Layers are saved in the order they're shown, so that's their order.
    let mut document = Document::from_parts(DocumentParts {
        splats,
        states: state,
        layer_of,
        layers,
        layer_order: Vec::new(),
        faces: face_states,
        active_layer: manifest.active_layer,
        units_per_meter: manifest
            .units_per_meter
            .filter(|u| u.is_finite() && *u > 0.0),
        plugin_data: manifest.plugin_data.clone(),
        measurements: manifest.measurements(),
        views: manifest.views(),
        paths: manifest.paths(),
    })
    .map_err(|e| IoError::Invalid(e.to_string()))?;
    // Captures were read before the splats; check them against them now.
    for index in 0..document.layers().len() {
        let Some(capture) = &document.layers()[index].capture else {
            continue;
        };
        let centers = gw_core::capture::layer_centers(&document, index, 4_000_000);
        let alignment = capture.alignment(&centers);
        // Just made, so not shared yet: `get_mut` gives the capture back.
        if let Some(capture) = document.layer_mut(index).capture.as_mut()
            && let Some(capture) = Arc::get_mut(&mut capture.0)
        {
            capture.alignment = alignment;
        }
    }

    if let Some(env) = &manifest.environment {
        let bytes = entry(&mut zip, data, &env.file)?;
        let mut image = crate::mesh::read_environment(&env.file, &bytes)?;
        image.name = env.name.clone();
        document.set_environment(Some(Arc::new(image)));
    }

    Ok(Project {
        document,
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
        // Sizes come from the file: checked, never trusted.
        let end = usize::try_from(file.size())
            .ok()
            .and_then(|size| start.checked_add(size));
        return end
            .and_then(|end| data.get(start..end))
            .map(Cow::Borrowed)
            .ok_or(IoError::Truncated);
    }
    let mut bytes = Vec::with_capacity(crate::zip_entry_capacity(file.size(), data.len()));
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
    /// Format version 1's PLY holding every splat layer's splats (each with
    /// `gw_layer`); later versions give each layer its own file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    splats: Option<String>,
    layers: Vec<LayerEntry>,
    #[serde(default)]
    active_layer: usize,
    /// World units per meter, if the user set the scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    units_per_meter: Option<f32>,
    #[serde(default)]
    environment: Option<EnvironmentEntry>,
    #[serde(default)]
    settings: Value,
    /// Plugins' data about the scene (`Document::plugin_data`).
    #[serde(default, skip_serializing_if = "PluginData::is_empty")]
    plugin_data: PluginData,
    /// The kept measurements (`Document::measurements`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    measurements: Vec<MeasurementEntry>,
    /// The saved views (`Document::views`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    views: Vec<ViewEntry>,
    /// The camera paths (`Document::paths`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paths: Vec<PathEntry>,
}

impl Manifest {
    /// The kept measurements this version can use.
    fn measurements(&self) -> Vec<Measurement> {
        self.measurements
            .iter()
            .filter_map(MeasurementEntry::to_measurement)
            .collect()
    }

    /// The saved views that make a view.
    fn views(&self) -> Vec<SavedView> {
        self.views.iter().filter_map(ViewEntry::to_view).collect()
    }

    /// The camera paths that make a path.
    fn paths(&self) -> Vec<CameraPath> {
        self.paths.iter().filter_map(PathEntry::to_path).collect()
    }
}

/// A camera as in `ViewPose`, its field of view in degrees.
#[derive(Serialize, Deserialize)]
struct PoseEntry {
    eye: [f32; 3],
    target: [f32; 3],
    fov_y_degrees: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    orthographic: bool,
}

impl From<&ViewPose> for PoseEntry {
    fn from(pose: &ViewPose) -> Self {
        Self {
            eye: pose.eye.to_array(),
            target: pose.target.to_array(),
            fov_y_degrees: pose.fov_y.to_degrees(),
            orthographic: pose.orthographic,
        }
    }
}

impl PoseEntry {
    fn to_pose(&self) -> ViewPose {
        ViewPose {
            eye: Vec3::from(self.eye),
            target: Vec3::from(self.target),
            fov_y: self.fov_y_degrees.to_radians(),
            orthographic: self.orthographic,
        }
    }
}

/// A saved view: its name and visibility, and its camera's fields beside
/// them.
#[derive(Serialize, Deserialize)]
struct ViewEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    #[serde(flatten)]
    pose: PoseEntry,
}

impl From<&SavedView> for ViewEntry {
    fn from(v: &SavedView) -> Self {
        Self {
            name: v.name.clone(),
            visible: v.visible,
            pose: PoseEntry::from(&v.pose),
        }
    }
}

impl ViewEntry {
    /// `None` for one that doesn't make a view.
    fn to_view(&self) -> Option<SavedView> {
        let view = SavedView {
            name: self.name.clone(),
            visible: self.visible,
            pose: self.pose.to_pose(),
        };
        view.is_valid().then_some(view)
    }
}

/// A camera path, with its keys' cameras' fields beside their times.
#[derive(Serialize, Deserialize)]
struct PathEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    /// Seconds.
    duration: f32,
    keys: Vec<KeyEntry>,
}

#[derive(Serialize, Deserialize)]
struct KeyEntry {
    /// Seconds from the path's start.
    time: f32,
    #[serde(flatten)]
    pose: PoseEntry,
    /// `stop` or `linear`; none for smooth. A name, so one a later
    /// version adds reads as smooth rather than failing the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    motion: Option<String>,
}

impl KeyEntry {
    fn motion_name(motion: KeyMotion) -> Option<String> {
        match motion {
            KeyMotion::Smooth => None,
            KeyMotion::Stop => Some("stop".into()),
            KeyMotion::Linear => Some("linear".into()),
        }
    }

    fn motion(&self) -> KeyMotion {
        match self.motion.as_deref() {
            Some("stop") => KeyMotion::Stop,
            Some("linear") => KeyMotion::Linear,
            _ => KeyMotion::Smooth,
        }
    }
}

impl From<&CameraPath> for PathEntry {
    fn from(p: &CameraPath) -> Self {
        Self {
            name: p.name.clone(),
            visible: p.visible,
            duration: p.duration,
            keys: p
                .keys
                .iter()
                .map(|k| KeyEntry {
                    time: k.time,
                    pose: PoseEntry::from(&k.pose),
                    motion: KeyEntry::motion_name(k.motion),
                })
                .collect(),
        }
    }
}

impl PathEntry {
    /// `None` for one that doesn't make a path.
    fn to_path(&self) -> Option<CameraPath> {
        let keys = self.keys.iter().map(|k| PathKey {
            motion: k.motion(),
            ..PathKey::new(k.time, k.pose.to_pose())
        });
        let path = CameraPath {
            name: self.name.clone(),
            visible: self.visible,
            duration: self.duration,
            keys: keys.collect(),
        };
        path.is_valid().then_some(path)
    }
}

/// A kept measurement. Its kind is a name, so one a later version adds is
/// left out rather than failing the project.
#[derive(Serialize, Deserialize)]
struct MeasurementEntry {
    name: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    visible: bool,
    /// `distance` (a chain of `points`) or `plane` (the plane's point,
    /// then the targets, with `normal`).
    kind: String,
    points: Vec<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normal: Option<[f32; 3]>,
}

impl From<&Measurement> for MeasurementEntry {
    fn from(m: &Measurement) -> Self {
        let (kind, normal) = match &m.kind {
            MeasureKind::Distance { .. } => ("distance", None),
            MeasureKind::FromPlane { normal, .. } => ("plane", Some(normal.to_array())),
        };
        Self {
            name: m.name.clone(),
            visible: m.visible,
            kind: kind.into(),
            points: m.points().iter().map(|p| p.to_array()).collect(),
            normal,
        }
    }
}

impl MeasurementEntry {
    /// `None` for a kind this version doesn't know or an unusable one.
    fn to_measurement(&self) -> Option<Measurement> {
        let points: Vec<Vec3> = self.points.iter().map(|&p| Vec3::from(p)).collect();
        let kind = match self.kind.as_str() {
            "distance" => MeasureKind::Distance { points },
            "plane" => {
                let (&point, targets) = points.split_first()?;
                MeasureKind::FromPlane {
                    point,
                    normal: Vec3::from(self.normal?).try_normalize()?,
                    targets: targets.to_vec(),
                }
            }
            _ => return None,
        };
        let m = Measurement {
            name: self.name.clone(),
            visible: self.visible,
            kind,
        };
        m.is_valid().then_some(m)
    }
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    light_baked: bool,
    /// The folder of the capture attached to the layer, re-read on opening
    /// (natively; the data isn't saved in the project).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture: Option<String>,
    /// Where the capture sits in the layer (`Capture::frame`), if moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_frame: Option<FrameEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crop: Option<CropEntry>,
    /// Plugins' data about the layer (`Layer::plugin_data`).
    #[serde(default, skip_serializing_if = "PluginData::is_empty")]
    plugin_data: PluginData,
}

fn yes() -> bool {
    true
}

/// For `skip_serializing_if`, which hands over a reference.
#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's signature")]
fn is_yes(b: &bool) -> bool {
    *b
}

/// Re-reads a layer's capture from its folder and moves it into its saved
/// frame. A capture that can't be read (moved, or on the web, where there
/// are no folders) leaves the layer without one rather than failing the
/// project.
fn read_capture(
    root: &str,
    frame: Option<gw_core::capture::Similarity>,
) -> Option<gw_core::capture::CaptureRef> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    let progress = gw_core::progress::Progress::default();
    match crate::capture::read_capture(std::path::Path::new(root), progress.span(0.0, 1.0)) {
        Ok(capture) => Some(gw_core::capture::CaptureRef::new(match frame {
            Some(frame) => capture.moved(&frame),
            None => capture,
        })),
        Err(e) => {
            log::warn!("capture {root} not attached: {e}");
            None
        }
    }
}

impl LayerEntry {
    fn new(layer: &Layer, content: ContentEntry) -> Self {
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
            transform: layer.transform.into(),
            adjust: AdjustEntry {
                hue_deg,
                saturation,
                brightness,
                opacity,
            },
            contact_shadows: ContactShadowsEntry::from(layer.contact_shadows),
            relit: layer.relit,
            light_baked: layer.light_baked,
            capture: layer.capture.as_ref().map(|c| c.root.clone()),
            capture_frame: layer
                .capture
                .as_ref()
                .filter(|c| c.frame != gw_core::capture::Similarity::IDENTITY)
                .map(|c| FrameEntry::from(c.frame)),
            crop: layer.crop.as_ref().and_then(CropEntry::new),
            plugin_data: layer.plugin_data.clone(),
        }
    }
}

/// What a layer holds: `"kind": "splats"` with the PLY of its splats (none
/// if it has none, or in format version 1, where they're in the shared file)
/// or `"kind": "mesh"` with the scene's file and its faces' flags (none if no
/// face has one). Versions without face flags read projects with them,
/// leaving them out.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum ContentEntry {
    Splats {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    Mesh {
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        faces: Option<String>,
    },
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

impl From<Trs> for TrsEntry {
    fn from(t: Trs) -> Self {
        Self {
            translation: t.translation.into(),
            rotation: t.rotation.into(),
            scale: t.scale.into(),
        }
    }
}

/// A capture's frame (`gw_core::capture::Similarity`), in f64: it moves
/// millions of points.
#[derive(Serialize, Deserialize)]
struct FrameEntry {
    scale: f64,
    /// A quaternion, `[x, y, z, w]`.
    rotation: [f64; 4],
    translation: [f64; 3],
}

impl From<gw_core::capture::Similarity> for FrameEntry {
    fn from(s: gw_core::capture::Similarity) -> Self {
        Self {
            scale: s.scale,
            rotation: s.rotation.into(),
            translation: s.translation.into(),
        }
    }
}

impl FrameEntry {
    fn to_similarity(&self) -> gw_core::capture::Similarity {
        gw_core::capture::Similarity {
            scale: self.scale,
            rotation: glam::DQuat::from_array(self.rotation).normalize(),
            translation: glam::DVec3::from_array(self.translation),
        }
    }
}

/// A layer's crop (`gw_core::crop::Crop`). Its first volume is in the
/// entry itself, as when a crop had only one, the others in `more`.
#[derive(Serialize, Deserialize)]
struct CropEntry {
    #[serde(flatten)]
    first: CropVolumeEntry,
    /// Written by versions whose crop was turned on and off as a whole:
    /// `false` turns every volume off.
    #[serde(default = "yes", skip_serializing)]
    enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more: Vec<CropVolumeEntry>,
}

/// A crop volume (`gw_core::crop::CropVolume`).
#[derive(Serialize, Deserialize)]
struct CropVolumeEntry {
    /// `"box"` or `"sphere"`.
    shape: String,
    volume: TrsEntry,
    /// Cuts away what's inside.
    #[serde(default, rename = "invert")]
    cut: bool,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    enabled: bool,
}

impl From<&CropVolume> for CropVolumeEntry {
    fn from(v: &CropVolume) -> Self {
        Self {
            shape: v.shape.label().to_lowercase(),
            volume: v.volume.into(),
            cut: v.cut,
            enabled: v.enabled,
        }
    }
}

impl CropVolumeEntry {
    /// `None` for a shape this version doesn't know or an unusable volume.
    fn to_volume(&self) -> Option<CropVolume> {
        let shape = CropShape::ALL
            .into_iter()
            .find(|s| s.label().eq_ignore_ascii_case(&self.shape))?;
        let volume = self.volume.to_trs();
        volume.is_valid().then_some(CropVolume {
            shape,
            volume,
            cut: self.cut,
            enabled: self.enabled,
        })
    }
}

impl CropEntry {
    /// `None` for a crop without volumes.
    fn new(c: &Crop) -> Option<Self> {
        let (first, more) = c.volumes.split_first()?;
        Some(Self {
            first: first.into(),
            enabled: true,
            more: more.iter().map(CropVolumeEntry::from).collect(),
        })
    }

    /// Leaves out volumes this version can't use; `None` if none are left
    /// (the layer then just isn't cropped).
    fn to_crop(&self) -> Option<Crop> {
        let volumes: Vec<CropVolume> = std::iter::once(&self.first)
            .chain(&self.more)
            .filter_map(CropVolumeEntry::to_volume)
            .map(|v| CropVolume {
                enabled: v.enabled && self.enabled,
                ..v
            })
            .collect();
        (!volumes.is_empty()).then_some(Crop { volumes })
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
    use gw_core::Touch;
    use gw_core::environment::HdrImage;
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
    /// contact shadows, not relit, light baked in), 1 mesh (hidden), 2 removed splats,
    /// 3 splats (active). Splat 1 is deleted, splat 2 hidden + selected.
    fn document() -> Document {
        let mut doc = Document::new(cloud(6), "first");
        doc.layer_mut(0).transform.translation = Vec3::new(1.0, 2.0, 3.0);
        doc.layer_mut(0).transform.rotation = Quat::from_rotation_y(0.5);
        doc.layer_mut(0).adjust.hue_deg = 30.0;
        doc.layer_mut(0).contact_shadows.captured = false;
        doc.layer_mut(0).contact_shadows.receives = false;
        doc.layer_mut(0).relit = false;
        doc.layer_mut(0).light_baked = true;
        let mut crop = Crop::around(CropShape::Sphere, Vec3::ZERO, Vec3::ONE);
        crop.volumes.push(CropVolume {
            cut: true,
            enabled: false,
            ..CropVolume::around(CropShape::Box, Vec3::ZERO, Vec3::splat(0.5))
        });
        doc.layer_mut(0).crop = Some(crop);
        let mut mesh = Layer::mesh("mesh", mesh_scene());
        mesh.visible = false;
        mesh.transform.scale = Vec3::splat(2.0);
        doc.add_layer(
            mesh,
            SplatCloud::default(),
            SplatState::default(),
            usize::MAX,
        );
        let mut removed = Layer::new("removed");
        removed.removed = true;
        doc.add_layer(
            removed,
            SplatCloud::default(),
            SplatState::default(),
            usize::MAX,
        );
        doc.add_layer(
            Layer::new("last"),
            SplatCloud::default(),
            SplatState::default(),
            usize::MAX,
        );
        doc.move_to_layer(&[3], 2);
        doc.move_to_layer(&[4, 5], 3);
        doc.set_flags(&[1], SplatState::DELETED, true);
        doc.set_flags(&[2], SplatState::HIDDEN | SplatState::SELECTED, true);
        doc.set_active_layer(3);
        doc.set_units_per_meter(Some(0.25));
        doc.layer_mut(0)
            .plugin_data
            .insert("example/note".into(), "the porch".into());
        doc.plugin_data_mut()
            .insert("example/n".into(), "{\"a\":1}".into());
        *doc.measurements_mut() = vec![
            Measurement {
                name: "Doorway".into(),
                visible: false,
                kind: MeasureKind::Distance {
                    points: vec![Vec3::ZERO, Vec3::new(0.0, 2.1, 0.0)],
                },
            },
            Measurement {
                name: "Counter height".into(),
                visible: true,
                kind: MeasureKind::FromPlane {
                    point: Vec3::new(1.0, 0.0, 1.0),
                    normal: Vec3::Y,
                    targets: vec![Vec3::new(1.5, 0.9, 1.0)],
                },
            },
        ];
        *doc.views_mut() = vec![
            SavedView {
                name: "Porch".into(),
                visible: true,
                pose: ViewPose {
                    eye: Vec3::new(4.0, 1.6, 3.0),
                    target: Vec3::new(0.0, 1.0, 0.0),
                    fov_y: 0.8,
                    orthographic: false,
                },
            },
            SavedView {
                name: "Plan".into(),
                visible: false,
                pose: ViewPose {
                    eye: Vec3::new(0.0, 10.0, 0.0),
                    target: Vec3::ZERO,
                    fov_y: 0.5,
                    orthographic: true,
                },
            },
        ];
        let porch = doc.views()[0].pose;
        *doc.paths_mut() = vec![CameraPath {
            name: "Fly-through".into(),
            visible: true,
            duration: 4.0,
            keys: vec![
                PathKey::new(0.0, porch),
                PathKey {
                    motion: KeyMotion::Linear,
                    ..PathKey::new(2.5, doc.views()[1].pose)
                },
            ],
        }];
        doc
    }

    fn round_trip(doc: &Arc<Document>) -> Project {
        let settings = serde_json::json!({ "camera": { "fov": 50 } });
        let mut bytes = Cursor::new(Vec::new());
        let save = ProjectSave {
            document: doc.clone(),
            settings,
        };
        save.write(&mut bytes).unwrap();
        let bytes = bytes.into_inner();
        assert!(is_project(&bytes));
        read_project(&bytes).unwrap()
    }

    #[test]
    fn captures_are_read_again_from_their_folder() {
        let dir = std::env::temp_dir().join(format!("gw_project_capture_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::capture::tests::write_dataset(&dir);
        let progress = gw_core::progress::Progress::default();
        let capture = crate::capture::read_capture(&dir, progress.span(0.0, 1.0)).unwrap();
        let mut doc = document();
        doc.layer_mut(3).capture = Some(gw_core::capture::CaptureRef::new(capture));
        let doc = Arc::new(doc);

        // Removed layers aren't saved, so the layer comes back as index 2.
        let last = |p: &Project| {
            p.document
                .layers()
                .iter()
                .find(|l| l.name == "last")
                .unwrap()
                .clone()
        };
        let read = round_trip(&doc);
        let layer = last(&read);
        let capture = layer.capture.as_ref().expect("capture re-read");
        assert_eq!(capture.root, dir.to_string_lossy());
        assert_eq!(capture.views.len(), 12);
        // Checked against the layer's splats, which aren't where its points are.
        assert!(capture.alignment.is_some_and(|a| !a.is_good()));
        assert!(read.document.layers()[0].capture.is_none());
        assert_eq!(capture.frame, gw_core::capture::Similarity::IDENTITY);

        // A capture moved into another frame comes back moved.
        let frame = gw_core::capture::Similarity {
            scale: 2.0,
            rotation: glam::DQuat::from_rotation_x(std::f64::consts::FRAC_PI_2),
            translation: glam::DVec3::new(1.0, 2.0, 3.0),
        };
        let mut moved = document();
        let original = layer.capture.clone().unwrap();
        moved.layer_mut(3).capture =
            Some(gw_core::capture::CaptureRef::new(original.moved(&frame)));
        let read = round_trip(&Arc::new(moved));
        let capture = last(&read).capture.unwrap();
        assert!(capture.frame.abs_diff_eq(&frame, 1e-12, 1e-12, 1e-12));
        let want = original.moved(&frame);
        // (JSON may round the frame's last bit.)
        let (got, wanted) = (capture.views[3].pose, want.views[3].pose);
        assert!(got.rotation.abs_diff_eq(wanted.rotation, 1e-12));
        assert!((got.translation - wanted.translation).length() < 1e-9);
        for (a, b) in capture.points.positions.iter().zip(&want.points.positions) {
            assert!((*a - *b).length() < 1e-5);
        }

        // A capture that's gone leaves the layer without one.
        std::fs::remove_dir_all(&dir).unwrap();
        let read = round_trip(&doc);
        assert!(last(&read).capture.is_none());
    }

    #[test]
    fn a_crop_from_before_crops_had_several_volumes_reads() {
        let json = r#"{"shape": "sphere", "invert": true,
            "volume": {"translation": [1, 2, 3], "rotation": [0, 0, 0, 1], "scale": [2, 2, 2]}}"#;
        let entry: CropEntry = serde_json::from_str(json).unwrap();
        let crop = entry.to_crop().unwrap();
        assert!(crop.is_on());
        assert_eq!(crop.volumes.len(), 1);
        let v = crop.volumes[0];
        assert!(v.cut && v.shape == CropShape::Sphere);
        assert_eq!(v.volume.translation, Vec3::new(1.0, 2.0, 3.0));
        // And a crop of one volume is written as before.
        let written = serde_json::to_value(CropEntry::new(&crop).unwrap()).unwrap();
        assert!(written.get("more").is_none() && written["invert"] == true);
        // A crop turned off as a whole has every volume off.
        let json = r#"{"shape": "box", "enabled": false,
            "volume": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            "more": [{"shape": "sphere",
                "volume": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}}]}"#;
        let entry: CropEntry = serde_json::from_str(json).unwrap();
        let crop = entry.to_crop().unwrap();
        assert_eq!(crop.volumes.len(), 2);
        assert!(!crop.is_on());
    }

    #[test]
    fn document_round_trips_without_deleted_splats_and_removed_layers() {
        let mut doc = document();
        doc.set_environment(Some(Arc::new(HdrImage::new(
            "sky.exr",
            2,
            1,
            vec![[1.0, 0.5, 0.25], [2.0; 3]],
        ))));
        let doc = Arc::new(doc);
        let project = round_trip(&doc);
        let back = &project.document;

        assert_eq!(back.layers().len(), 3);
        assert_eq!(back.layers()[0], doc.layers()[0]);
        assert_eq!(back.layers()[2], doc.layers()[3]);
        assert_eq!(back.active_layer(), 2);
        assert_eq!(back.units_per_meter(), Some(0.25));
        assert_eq!(back.plugin_data(), doc.plugin_data());
        assert_eq!(back.measurements(), doc.measurements());
        let mesh = &back.layers()[1];
        assert_eq!((mesh.name.as_str(), mesh.visible), ("mesh", false));
        assert_eq!(mesh.transform, doc.layers()[1].transform);
        let scene = mesh.mesh_scene().unwrap();
        assert!(!scene.nodes[0].visible);
        assert_eq!(scene.stats().triangles, 1);

        // Splats 0, 2, 4, 5 are kept: 1 is deleted, 3 is in the removed layer.
        let kept = [0, 2, 4, 5];
        assert_eq!(back.splats().len(), 4);
        assert_eq!(back.splats().sh_rest_count, 9);
        assert_eq!(back.layer_of(), [0, 0, 2, 2]);
        for (j, &i) in kept.iter().enumerate() {
            assert_eq!(back.splats().positions[j], doc.splats().positions[i]);
            assert_eq!(back.splats().sh_dc[j], doc.splats().sh_dc[i]);
            assert_eq!(
                back.splats().sh_rest[j * 9..(j + 1) * 9],
                doc.splats().sh_rest[i * 9..(i + 1) * 9]
            );
            assert_eq!(back.states()[j], doc.states()[i]);
        }

        let env = back.environment().unwrap();
        assert_eq!(
            (env.name.as_str(), env.width, env.height),
            ("sky.exr", 2, 1)
        );
        // Radiance HDR keeps about 1 % precision.
        assert!((env.pixels[0][1] - 0.5).abs() < 0.01 && (env.pixels[1][0] - 2.0).abs() < 0.02);
        assert_eq!(project.settings["camera"]["fov"], 50);
    }

    #[test]
    fn saved_views_and_camera_paths_round_trip() {
        let doc = Arc::new(document());
        let back = round_trip(&doc).document;
        assert_eq!(back.views().len(), 2);
        for (a, b) in back.views().iter().zip(doc.views()) {
            assert_eq!(
                (&a.name, a.visible, a.pose.orthographic),
                (&b.name, b.visible, b.pose.orthographic)
            );
            assert!(a.pose.eye == b.pose.eye && a.pose.target == b.pose.target);
            // Kept in degrees in the file.
            assert!((a.pose.fov_y - b.pose.fov_y).abs() < 1e-6);
        }
        assert_eq!(back.paths().len(), 1);
        let (a, b) = (&back.paths()[0], &doc.paths()[0]);
        assert_eq!((&a.name, a.keys.len(), a.duration), (&b.name, 2, 4.0));
        for (a, b) in a.keys.iter().zip(&b.keys) {
            assert_eq!((a.time, a.motion), (b.time, b.motion));
            assert_eq!(
                (a.pose.eye, a.pose.orthographic),
                (b.pose.eye, b.pose.orthographic)
            );
            assert!((a.pose.fov_y - b.pose.fov_y).abs() < 1e-6);
        }
    }

    #[test]
    fn layers_are_saved_in_the_order_shown() {
        // Shown bottom to top: last, first, mesh (and the removed one).
        let mut doc = document();
        doc.set_layer_order(vec![3, 0, 2, 1]);
        let doc = Arc::new(doc);
        let back = round_trip(&doc).document;
        let names: Vec<&str> = back.layers().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["last", "first", "mesh"]);
        assert_eq!(back.layer_order(), [0, 1, 2]);
        // Splats follow their layers, and the active one stays active.
        assert_eq!(back.layer_of(), [0, 0, 1, 1]);
        assert_eq!(back.layers()[back.active_layer()].name, "last");
    }

    fn written(doc: &Arc<Document>) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        let save = ProjectSave {
            document: doc.clone(),
            settings: Value::Null,
        };
        save.write(&mut bytes).unwrap();
        bytes.into_inner()
    }

    /// The SH rest coefficients per splat of a project's splat file.
    fn file_sh_rest_count(bytes: &[u8], file: &str) -> usize {
        let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let ply = entry(&mut zip, bytes, file).unwrap();
        SplatPly::parse(&ply).unwrap().sh_rest_count()
    }

    #[test]
    fn layers_keep_only_the_sh_bands_they_use() {
        // Layer 0 is SH 1, but its splat with SH 3 is deleted; layer 1 is
        // SH 0, layer 2 SH 3. They share an SH-3 layout.
        let mut c = cloud(5);
        c.set_sh_rest_count(45);
        c.sh_rest[45 + 44] = 7.0;
        for i in [2, 3] {
            c.sh_rest[i * 45..(i + 1) * 45].fill(0.0);
        }
        c.sh_rest[4 * 45 + 14] = 5.0;
        let mut doc = Document::new(c, "sh1");
        doc.add_layer(
            Layer::new("sh0"),
            SplatCloud::default(),
            SplatState::default(),
            usize::MAX,
        );
        doc.add_layer(
            Layer::new("sh3"),
            SplatCloud::default(),
            SplatState::default(),
            usize::MAX,
        );
        doc.move_to_layer(&[2, 3], 1);
        doc.move_to_layer(&[4], 2);
        doc.set_flags(&[1], SplatState::DELETED, true);
        let doc = Arc::new(doc);
        let bytes = written(&doc);
        assert_eq!(file_sh_rest_count(&bytes, "splats/0.ply"), 9);
        assert_eq!(file_sh_rest_count(&bytes, "splats/1.ply"), 0);
        assert_eq!(file_sh_rest_count(&bytes, "splats/2.ply"), 45);

        // Read back into the widest layout, padded with zeros.
        let back = read_project(&bytes).unwrap().document;
        assert_eq!(back.splats().sh_rest_count, 45);
        assert_eq!(back.layer_of(), [0, 1, 1, 2]);
        for (j, i) in [0, 2, 3, 4].into_iter().enumerate() {
            assert_eq!(back.splats().positions[j], doc.splats().positions[i]);
            assert_eq!(
                back.splats().sh_rest[j * 45..(j + 1) * 45],
                doc.splats().sh_rest[i * 45..(i + 1) * 45],
                "splat {i}"
            );
        }

        // Without the SH-3 layer, the layout shrinks to SH 1.
        let mut doc = Arc::into_inner(doc).unwrap();
        doc.layer_mut(2).removed = true;
        let back = read_project(&written(&Arc::new(doc))).unwrap().document;
        assert_eq!(back.splats().sh_rest_count, 9);
        let first: Vec<f32> = (0..9).map(|k| k as f32).collect();
        assert_eq!(back.splats().sh_rest[..9], first[..]);
    }

    #[test]
    fn version_1_projects_with_one_splat_file_still_read() {
        // Splats 0 and 2 in layer 1, 1 in layer 0 (hidden).
        let c = cloud(3);
        let layer = |i: usize| [1.0, 0.0, 1.0][i];
        let state = |i: usize| [0.0, f32::from(SplatState::HIDDEN.bits()), 0.0][i];
        let mut bytes = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(&mut bytes);
        zip.start_file(MANIFEST, SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            br#"{"format": "gausswerk-project", "version": 1, "splats": "splats.ply",
                "layers": [{"name": "a", "kind": "splats"}, {"name": "b", "kind": "splats"}],
                "active_layer": 1}"#,
        )
        .unwrap();
        zip.start_file("splats.ply", SimpleFileOptions::default())
            .unwrap();
        write_splat_ply_rows(
            &c,
            0..3,
            9,
            &[(STATE_PROPERTY, &state), (LAYER_PROPERTY, &layer)],
            &mut zip,
        )
        .unwrap();
        zip.finish().unwrap();

        let back = read_project(&bytes.into_inner()).unwrap().document;
        assert_eq!(back.layers().len(), 2);
        assert_eq!(back.active_layer(), 1);
        assert_eq!(back.layer_of(), [1, 0, 1]);
        assert_eq!(
            back.states().iter().map(|s| s.bits()).collect::<Vec<_>>(),
            [0, SplatState::HIDDEN.bits(), 0]
        );
        assert_eq!(back.splats().sh_rest, c.sh_rest);
    }

    #[test]
    fn mesh_only_project() {
        let mut layer = Layer::mesh("only", mesh_scene());
        layer.transform = Trs::from_matrix(Mat4::from_translation(Vec3::X));
        let doc = Arc::new(Document::with_layer(layer));
        let project = round_trip(&doc);
        assert!(project.document.splats().is_empty());
        assert_eq!(project.document.layers().len(), 1);
        assert!(project.document.layers()[0].is_mesh());
        assert!(project.document.environment().is_none());
        let bytes = written(&doc);
        let zip = ZipArchive::new(Cursor::new(&bytes[..])).unwrap();
        assert!(zip.index_for_name("meshes/0.faces").is_none(), "no flags");
    }

    /// `n` separate triangles at height `z`.
    fn strip(n: usize, z: f32) -> Primitive {
        let positions = (0..n)
            .flat_map(|i| {
                let x = i as f32;
                [[x, 0.0, z], [x + 1.0, 0.0, z], [x, 1.0, z]]
            })
            .collect();
        let indices = (0..3 * n as u32).collect();
        Primitive::new(positions, None, indices, Arc::new(Material::default()))
    }

    /// The triangles of `words` (one bit each).
    fn triangles(words: &[u32]) -> Vec<usize> {
        (0..words.len() * 32)
            .filter(|t| words[t / 32] >> (t % 32) & 1 != 0)
            .collect()
    }

    /// A scene whose nodes aren't in the order the GLB reads them back in
    /// (depth first: `a`, `c`, `b`), with a primitive left out of it for
    /// having no triangles: its faces' flags come back on the same faces.
    #[test]
    fn face_flags_round_trip() {
        use gw_core::faces::{FaceFlag, PlacedPrimitive};
        use gw_core::mesh::MeshNode;
        let mut scene = MeshScene::default();
        let node = |name, parent, primitives| {
            let mut node = MeshNode::new(name, parent, Mat4::IDENTITY);
            node.mesh = Some(Arc::new(Mesh::new(name, primitives)));
            node
        };
        scene.nodes.push(node("a", None, vec![strip(40, 0.0)]));
        scene
            .nodes
            .push(node("b", None, vec![strip(0, 1.0), strip(3, 1.0)]));
        scene.nodes.push(node("c", Some(0), vec![strip(5, 2.0)]));
        let id = |node: usize, p: usize| scene.nodes[node].mesh.as_ref().unwrap().primitives[p].id;
        let key = |node, p| PlacedPrimitive {
            layer: 0,
            node,
            primitive: id(node, p),
        };
        // By node name, primitive and flag: the triangles flagged.
        let flagged = [
            ("a", 0, FaceFlag::Selected, vec![1, 33]),
            ("b", 1, FaceFlag::Locked, vec![2]),
            ("c", 0, FaceFlag::Hidden, vec![0, 4]),
        ];
        let mut doc = Document::with_layer(Layer::mesh("mesh", scene.clone()));
        for (name, p, flag, tris) in &flagged {
            let node = scene.nodes.iter().position(|n| n.name == *name).unwrap();
            let mut words = vec![0u32; 2];
            tris.iter().for_each(|&t| words[t / 32] |= 1 << (t % 32));
            doc.faces_mut().set(*flag, key(node, *p), words);
        }
        let doc = Arc::new(doc);

        let back = round_trip(&doc).document;
        let scene = back.layers()[0].mesh_scene().unwrap();
        let names: Vec<&str> = scene.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["a", "c", "b"], "read back depth first");
        let mut found = 0;
        for (node, n) in scene.nodes.iter().enumerate() {
            for (p, primitive) in n.mesh.as_ref().unwrap().primitives.iter().enumerate() {
                for flag in [FaceFlag::Selected, FaceFlag::Hidden, FaceFlag::Locked] {
                    let key = PlacedPrimitive {
                        layer: 0,
                        node,
                        primitive: primitive.id,
                    };
                    let Some(bits) = back.faces().get(flag).get(&key) else {
                        continue;
                    };
                    // "b" lost its empty primitive: its second is now its first.
                    let saved_p = if n.name == "b" { p + 1 } else { p };
                    let expected = flagged
                        .iter()
                        .find(|(name, sp, f, _)| *name == n.name && *sp == saved_p && *f == flag);
                    assert_eq!(
                        Some(triangles(&bits.words)),
                        expected.map(|e| e.3.clone()),
                        "{} {p} {flag:?}",
                        n.name
                    );
                    found += 1;
                }
            }
        }
        assert_eq!(found, flagged.len());
    }

    #[test]
    fn broken_face_flags_are_refused() {
        use gw_core::faces::{FaceFlag, FaceStates, PlacedPrimitive};
        let scene = MeshScene::single(Mesh::new("m", vec![strip(4, 0.0)]));
        let mut states = FaceStates::default();
        let key = PlacedPrimitive {
            layer: 0,
            node: 0,
            primitive: scene.nodes[0].mesh.as_ref().unwrap().primitives[0].id,
        };
        states.set(FaceFlag::Hidden, key, vec![0b10]);
        let bytes = faces::write(&states, 0, &scene).unwrap();
        let read = |bytes: &[u8], scene: &MeshScene| {
            faces::read(bytes, "f", 0, scene, &mut FaceStates::default())
        };
        assert!(read(&bytes, &scene).is_ok());
        assert!(matches!(
            read(&bytes[..bytes.len() - 4], &scene),
            Err(IoError::Truncated)
        ));
        let other = MeshScene::single(Mesh::new("m", vec![strip(5, 0.0)]));
        assert!(matches!(read(&bytes, &other), Err(IoError::Invalid(_))));
    }

    /// Times saving and reopening a real scene as a project. A `.gwproj`
    /// (any version) is opened and saved again as it is; another splat file
    /// becomes one layer with every tenth splat deleted, so saving compacts:
    /// `GAUSSWERK_TEST_SPLATS=scene.ply cargo test --release -p gw-io -- --ignored real_project --nocapture`
    #[test]
    #[ignore]
    fn real_project_round_trip() {
        let Ok(path) = std::env::var("GAUSSWERK_TEST_SPLATS") else {
            return;
        };
        let data = std::fs::read(&path).unwrap();
        let (doc, settings) = if is_project(&data) {
            let t = std::time::Instant::now();
            let project = read_project(&data).unwrap();
            eprintln!(
                "opened {path} ({:.2} GB) in {:.2?}",
                data.len() as f64 / 1e9,
                t.elapsed()
            );
            (project.document, project.settings)
        } else {
            let cloud = crate::read_any(&path, &data).unwrap().cloud;
            let mut doc = Document::new(cloud, "scene");
            for s in doc.edit_states(Touch::All).iter_mut().step_by(10) {
                s.set(SplatState::DELETED, true);
            }
            (doc, Value::Null)
        };
        drop(data);
        let mut doc = doc;
        // `GAUSSWERK_TEST_SH3_LAYER=n`: layer n gets SH 3 and pads the rest.
        if let Some(layer) = std::env::var("GAUSSWERK_TEST_SH3_LAYER")
            .ok()
            .and_then(|l| l.parse::<u16>().ok())
        {
            doc.set_sh_rest_count(45);
            let rows: Vec<u32> = (0..doc.len() as u32)
                .filter(|&i| doc.layer_of()[i as usize] == layer)
                .collect();
            let mut splats = doc.edit_splats(&rows).splats;
            for &i in &rows {
                splats.sh_rest_of(i as usize).fill(0.01);
            }
        }
        let live = doc.live_count();
        let t = std::time::Instant::now();
        let bands = sh_bands::layer_bands(&doc);
        eprintln!(
            "{live} splats, SH rest {}, layer bands {bands:?} in {:.2?}",
            doc.splats().sh_rest_count,
            t.elapsed()
        );

        let file = std::env::temp_dir().join("gausswerk_real_project.gwproj");
        let t = std::time::Instant::now();
        let save = ProjectSave {
            document: Arc::new(doc),
            settings,
        };
        let out = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
        save.write(out).unwrap();
        let saved = t.elapsed();
        drop(save);
        let size = std::fs::metadata(&file).unwrap().len();
        let t = std::time::Instant::now();
        let bytes = std::fs::read(&file).unwrap();
        let project = read_project(&bytes).unwrap();
        let opened = t.elapsed();
        std::fs::remove_file(&file).ok();
        eprintln!(
            "{} splats: saved {saved:.2?} ({:.2} GB), opened {opened:.2?}",
            project.document.splats().len(),
            size as f64 / 1e9
        );
        assert_eq!(project.document.splats().len(), live);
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
