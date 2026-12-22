//! Reading inputs into documents, combining them and writing the result.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::Vec3;
use gw_core::layer::{extract_world, flatten};
use gw_core::{
    ColorAdjust, Document, Edit, History, Layer, LayerChange, LayerContent, Named, NewLayer,
    SplatState, Touch, Trs,
};
use gw_io::Format;
use gw_io::project::{self, ProjectSave};
use serde_json::Value;

/// A file read into a document.
pub(crate) struct Scene {
    pub path: PathBuf,
    /// What the file is, e.g. "3DGS PLY".
    pub kind: String,
    pub document: Document,
    /// Trained with anti-aliasing (Mip-Splatting): kept in formats that say so.
    pub antialiased: bool,
    /// A project's app settings (camera, lighting, ...), passed on when the
    /// output is a project too, as its environment map is with the document.
    pub settings: Value,
}

/// Reads a splat file or project.
pub(crate) fn read(path: &Path) -> Result<Scene, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let in_file = |e: gw_io::IoError| format!("{}: {e}", path.display());
    if project::is_project(&data) {
        let project = project::read_project(&data).map_err(in_file)?;
        for what in &project.left_out {
            eprintln!("warning: {}: {what}", path.display());
        }
        // The app keeps its anti-aliasing switch in the view settings.
        let antialiased = project.settings["view"]["mip_filter"].as_bool() == Some(true)
            || project.document.splats().filter_3d.is_some();
        return Ok(Scene {
            path: path.to_owned(),
            kind: "Gausswerk project".into(),
            document: project.document,
            antialiased,
            settings: project.settings,
        });
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    // A GLB's splats are read, as glTF splats.
    let mesh_ext =
        |e: &str| gw_io::MESH_EXTENSIONS.contains(&e) && e != Format::GltfSplats.extension();
    if ext.is_some_and(|e| mesh_ext(&e))
        || gw_io::ply::is_mesh_ply(&data) && !gw_io::ply::is_splat_ply(&data)
    {
        return Err(format!(
            "{}: a mesh; gwcli reads splat files and projects",
            path.display()
        ));
    }
    let kind = Format::ALL
        .into_iter()
        .find(|f| f.sniff(&data))
        .or_else(|| Format::from_name(&name))
        .map_or("splats", |f| f.description());
    let imported = gw_io::read_any(&name, &data).map_err(in_file)?;
    Ok(Scene {
        path: path.to_owned(),
        kind: kind.into(),
        document: Document::new(imported.cloud, stem(path)),
        antialiased: imported.antialiased,
        settings: Value::Null,
    })
}

/// Reads `path` to process it. Nothing selects here, so a selection saved
/// in a project is cleared: steps that work on the selection (like
/// decimate) would otherwise only touch that.
pub(crate) fn read_for_edit(path: &Path) -> Result<Scene, String> {
    let mut scene = read(path)?;
    for state in scene.document.edit_states(Touch::All) {
        state.set(SplatState::SELECTED, false);
    }
    Ok(scene)
}

/// Adds the visible layers of `other` to `into` as layers of their own,
/// their transforms and color adjustments baked in.
pub(crate) fn merge(into: &mut Scene, other: Scene) -> Result<(), String> {
    let doc = &other.document;
    for &index in doc.layer_order() {
        let layer = &doc.layers()[index];
        if !layer.is_shown() {
            continue;
        }
        let name = if doc.layers().len() == 1 {
            stem(&other.path)
        } else {
            layer.name.clone()
        };
        let (content, settings) = match &layer.content {
            // Mesh scenes are cheap to copy and keep their transform.
            LayerContent::Mesh(scene) => (
                NewLayer::Mesh(scene.clone()),
                LayerChange::settings_of(layer),
            ),
            LayerContent::Splats => {
                let indices: Vec<u32> = (0..doc.splats().len() as u32)
                    .filter(|&i| {
                        doc.layer_of()[i as usize] as usize == index && doc.is_drawn(i as usize)
                    })
                    .collect();
                if indices.is_empty() {
                    continue;
                }
                let baked = Layer {
                    transform: Trs::IDENTITY,
                    adjust: ColorAdjust::IDENTITY,
                    crop: None,
                    // In the old layer space: wrong once the transform is baked.
                    capture: None,
                    ..layer.clone()
                };
                let cloud = extract_world(doc, &indices);
                (NewLayer::Splats(cloud), LayerChange::settings_of(&baked))
            }
        };
        let added = into.document.layers().len();
        let mut edits = vec![Edit::AddLayer {
            name: name.clone(),
            content,
            settings,
            select: false,
        }];
        edits.extend(
            layer
                .plugin_data
                .iter()
                .map(|(key, value)| Edit::SetPluginData {
                    key: key.clone(),
                    layer: Some(added),
                    value: Some(value.clone()),
                }),
        );
        let named = Named::new(format!("Import {name}"), Edit::Batch(edits), &into.document);
        History::default()
            .apply(&mut into.document, named)
            .map_err(|e| format!("{}: layer {name}: {e}", other.path.display()))?;
    }
    into.antialiased |= other.antialiased;
    Ok(())
}

/// Writes `scene` to `path` (atomically: an error leaves what was there),
/// in the format its extension names. Projects keep the layers; splat
/// formats get what's visible, flattened. Returns a note for the log.
pub(crate) fn write(scene: Scene, path: &Path) -> Result<String, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let in_file = |e: String| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| in_file(e.to_string()))?;
    }
    let doc = &scene.document;
    if name
        .to_ascii_lowercase()
        .ends_with(&format!(".{}", project::EXTENSION))
    {
        let splats = doc.live_count();
        let mut settings = scene.settings;
        // A splat file says it's anti-aliased in itself, a project in the
        // app's view settings (which fill in defaults for what's missing).
        let objects = |v: &Value| v.is_null() || v.is_object();
        if scene.antialiased && objects(&settings) && objects(&settings["view"]) {
            settings["view"]["mip_filter"] = Value::Bool(true);
        }
        // `ProjectSave` shares the document (the app keeps showing it while
        // saving); here it's simply handed over.
        let save = ProjectSave {
            document: Arc::new(scene.document),
            settings,
        };
        gw_io::atomic::write_file(path, |out| save.write(out).map_err(|e| e.to_string()))
            .map_err(in_file)?;
        return Ok(format!("{} splats", count(splats)));
    }
    let format = Format::from_name(&name).ok_or_else(|| {
        format!(
            "{}: unknown output format (use .{} or .{})",
            path.display(),
            Format::ALL
                .into_iter()
                .filter(|f| f.can_write())
                .map(|f| f.suffix())
                .collect::<Vec<_>>()
                .join(", ."),
            project::EXTENSION
        )
    })?;
    let cloud = flatten(doc);
    let antialiased = scene.antialiased || cloud.filter_3d.is_some();
    gw_io::atomic::write_file(path, |out| {
        gw_io::write(format, &cloud, antialiased, out).map_err(|e| e.to_string())
    })
    .map_err(in_file)?;
    let meshes = doc
        .layers()
        .iter()
        .filter(|l| l.is_shown() && l.is_mesh())
        .count();
    let mut note = format!("{} splats", count(cloud.len()));
    if meshes > 0 {
        note += &format!(" ({meshes} mesh layers left out: save as .gwproj to keep them)");
    }
    Ok(note)
}

/// World-space positions of the drawn splats: every `step`th one, and the
/// exact bounds of all of them.
pub(crate) fn world_positions(
    doc: &Document,
    step: usize,
) -> (Vec<[f32; 3]>, Option<(Vec3, Vec3)>) {
    let matrices: Vec<_> = (0..doc.layers().len())
        .map(|l| doc.layer_matrix(l))
        .collect();
    let mut sample = Vec::new();
    let mut bounds: Option<(Vec3, Vec3)> = None;
    let mut drawn = 0usize;
    for i in 0..doc.splats().len() {
        if !doc.is_drawn(i) {
            continue;
        }
        let local = Vec3::from(doc.splats().positions[i]);
        let p = matrices[usize::from(doc.layer_of()[i])].transform_point3(local);
        if !p.is_finite() {
            continue;
        }
        bounds = Some(bounds.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))));
        if drawn.is_multiple_of(step.max(1)) {
            sample.push(p.to_array());
        }
        drawn += 1;
    }
    (sample, bounds)
}

/// Center and radius of the bulk of the drawn splats (2nd–98th percentile
/// per axis, so floaters don't count).
pub(crate) fn bulk(doc: &Document) -> Option<(Vec3, f32)> {
    // A sample is plenty for percentiles.
    let step = (doc.splats().len() / 200_000).max(1);
    gw_core::bounds::robust_bounds(&world_positions(doc, step).0)
}

/// The file name without its extension.
pub(crate) fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// `n` with thousands separators: 1,234,567.
pub(crate) fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_get_thousands_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }
}
