//! Project files (`.gwproj`): a whole scene with its layers and editor state,
//! to carry on working in a later session.
//!
//! A project is a zip of stored (uncompressed) entries, so the splats of a big
//! one are read straight from the file, a piece at a time, and every part is
//! an ordinary file:
//!
//! - `project.json`: the manifest (format version, layers with their
//!   transforms and colour adjustments, the app's own settings), its entries
//!   in `manifest.rs`;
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
mod manifest;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::sync::Arc;

use gw_core::capture::{LostCapture, Similarity};
use gw_core::faces::FaceStates;
use gw_core::{
    Document, DocumentParts, Layer, LayerContent, SplatCloud, SplatState, StateFlags, sh_bands,
};
use serde_json::Value;
use zip::read::ZipFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use self::manifest::{
    ContentEntry, CropEntry, EnvironmentEntry, FrameEntry, LayerEntry, Manifest, MeasurementEntry,
    PathEntry, ViewEntry, read_capture, up_axis_name,
};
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
    /// What the project has that isn't here (captures that weren't read),
    /// a short line each.
    pub left_out: Vec<String>,
}

/// Whether `file` looks like a project (a zip with a manifest).
pub fn is_project(file: impl Read + Seek) -> bool {
    crate::is_zip_with(file, MANIFEST)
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
            up_axis: up_axis_name(doc.up_axis()),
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

/// Sets the parts of `layer` that `saved` has besides its name and content.
/// A capture that isn't read goes in `left_out`.
fn set_parts(layer: &mut Layer, saved: &LayerEntry, left_out: &mut Vec<String>) {
    layer.visible = saved.visible;
    layer.transform = saved.transform.to_trs();
    layer.adjust = saved.adjust.to_adjust();
    layer.contact_shadows = saved.contact_shadows.to_settings();
    layer.relit = saved.relit;
    if saved.captured_light.is_finite() && saved.captured_light > 0.0 {
        layer.captured_light = saved.captured_light;
    }
    layer.light_baked = saved.light_baked;
    layer.crop = saved.crop.as_ref().and_then(CropEntry::to_crop);
    layer.plugin_data = saved.plugin_data.clone();
    if let Some(root) = &saved.capture {
        let frame = saved.capture_frame.as_ref();
        let saved_capture = LostCapture {
            root: root.clone(),
            frame: frame.map_or(Similarity::IDENTITY, FrameEntry::to_similarity),
        };
        match read_capture(&saved.name, saved_capture, left_out) {
            Ok(capture) => layer.capture = Some(capture),
            Err(lost) => layer.lost_capture = Some(lost),
        }
    }
}

/// Reads a project file. Buffered, as a zip's directory is read a few bytes at
/// a time.
pub fn read_project(mut file: impl BufRead + Seek) -> Result<Project, IoError> {
    let file_size = crate::size_of(&mut file)?;
    let mut zip = Zip {
        archive: ZipArchive::new(file).map_err(zip_error)?,
        file_size,
    };
    let manifest: Manifest = serde_json::from_slice(&zip.entry(MANIFEST)?)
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
    let mut left_out = Vec::new();
    for saved in &manifest.layers {
        let mut layer = match &saved.content {
            ContentEntry::Splats { .. } => Layer::new(saved.name.clone()),
            ContentEntry::Mesh { file, faces } => {
                let bytes = zip.entry(file)?;
                let scene = crate::mesh::gltf::read_gltf(&bytes, &no_files)
                    .map_err(|e| IoError::Invalid(format!("{file}: {e}")))?;
                if let Some(faces) = faces {
                    let bytes = zip.entry(faces)?;
                    faces::read(&bytes, faces, layers.len(), &scene, &mut face_states)?;
                }
                Layer::mesh(saved.name.clone(), scene)
            }
        };
        set_parts(&mut layer, saved, &mut left_out);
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
    let entries = files
        .iter()
        .map(|(file, _)| zip.splats(file))
        .collect::<Result<Vec<_>, _>>()?;

    // One cloud in the widest file's SH layout, read straight into. Its size
    // takes every file's header, so each file is opened twice.
    let (mut total, mut sh_rest_count, mut filter_3d) = (0, 0, false);
    for entry in &entries {
        let ply = zip.ply(entry)?;
        total += ply.len();
        sh_rest_count = sh_rest_count.max(ply.sh_rest_count());
        filter_3d |= ply.has_filter_3d();
    }
    let mut splats = SplatCloud::with_capacity(total, sh_rest_count);
    if filter_3d {
        splats.filter_3d = Some(Vec::with_capacity(total).into());
    }
    let mut state = Vec::with_capacity(total);
    let mut layer_of = Vec::with_capacity(total);
    for (entry, &(file, layer)) in entries.iter().zip(&files) {
        let ply = zip.ply(entry)?;
        let (start, n) = (layer_of.len(), ply.len());
        let mut extras = ply.read_into(&mut splats, &[STATE_PROPERTY, LAYER_PROPERTY])?;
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
        up_axis: manifest.up_axis(),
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
        let bytes = zip.entry(&env.file)?;
        let mut image = crate::mesh::read_environment(&env.file, &bytes)?;
        image.name = env.name.clone();
        document.set_environment(Some(Arc::new(image)));
    }

    Ok(Project {
        document,
        settings: manifest.settings,
        left_out,
    })
}

/// A project file being read.
struct Zip<R> {
    archive: ZipArchive<R>,
    file_size: u64,
}

/// A splat file in a project.
enum SplatEntry {
    /// Stored as it is, at this index: read from the project a piece at a time.
    Stored(usize),
    /// Compressed (a project zipped again by another tool), so unpacked whole.
    Unpacked(Vec<u8>),
}

impl<R: Read + Seek> Zip<R> {
    /// The entry `name`, whole.
    fn entry(&mut self, name: &str) -> Result<Vec<u8>, IoError> {
        let archive_size = self.file_size;
        let mut file = self.open(name)?;
        let capacity = crate::zip_entry_capacity(file.size(), archive_size);
        let mut bytes = Vec::with_capacity(capacity);
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn open(&mut self, name: &str) -> Result<ZipFile<'_, R>, IoError> {
        self.archive
            .by_name(name)
            .map_err(|e| IoError::Invalid(format!("project entry {name}: {e}")))
    }

    /// The splat file `name`, for [`Self::ply`].
    fn splats(&mut self, name: &str) -> Result<SplatEntry, IoError> {
        if self.open(name)?.compression() == CompressionMethod::Stored
            && let Some(index) = self.archive.index_for_name(name)
        {
            return Ok(SplatEntry::Stored(index));
        }
        self.entry(name).map(SplatEntry::Unpacked)
    }

    /// Reads the header of a splat file, whose splats are read from what this
    /// returns. (Its reader is a trait object: the two kinds of entry are read
    /// from different types.)
    fn ply<'a>(
        &'a mut self,
        entry: &'a SplatEntry,
    ) -> Result<SplatPly<Box<dyn BufRead + 'a>>, IoError> {
        let file_size = self.file_size;
        let (reader, size): (Box<dyn BufRead + 'a>, u64) = match entry {
            SplatEntry::Unpacked(bytes) => (Box::new(&bytes[..]), bytes.len() as u64),
            SplatEntry::Stored(index) => {
                // Raw: without the zip's checksum, which takes a while over
                // gigabytes.
                let file = self.archive.by_index_raw(*index).map_err(zip_error)?;
                // Sizes come from the file: checked, never trusted.
                let size = file.compressed_size().min(file_size);
                (Box::new(BufReader::new(file)), size)
            }
        };
        Ok(SplatPly::from_reader(reader, size)?)
    }
}

fn zip_error(e: zip::result::ZipError) -> IoError {
    match e {
        zip::result::ZipError::Io(e) => IoError::Io(e),
        e => IoError::Invalid(format!("project: {e}")),
    }
}

#[cfg(test)]
mod tests;
