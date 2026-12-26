//! Reading inputs into documents, combining them and writing the result.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::Vec3;
use gw_core::layer::extract_world;
use gw_core::mesh::MeshScene;
use gw_core::{
    ColorAdjust, Document, Edit, History, Layer, LayerChange, LayerContent, Named, NewLayer,
    SplatState, Touch, Trs,
};
use gw_plugin_headless::{
    FileFormat, FileFormats, HeadlessPlugin, HeadlessRegistry, SceneCamera, ViewSettings,
    mesh_file_document, splats_to_write,
};

/// A file read into a document.
pub(crate) struct Scene {
    pub path: PathBuf,
    /// What the file is, e.g. "3DGS PLY".
    pub kind: String,
    pub document: Document,
    /// Trained with anti-aliasing (Mip-Splatting): kept in formats that say so.
    pub antialiased: bool,
    /// A project's camera and view, passed on when the output is a project
    /// too, as its lighting and environment map are with the document.
    pub camera: Option<SceneCamera>,
    pub view: Option<ViewSettings>,
}

/// The file formats of the plugins that need no window, for want of which
/// `gwcli` can't load the others.
fn formats() -> FileFormats {
    let mut registry = HeadlessRegistry::default();
    gw_plugin_formats::plugin().register(&mut registry);
    registry.formats
}

/// Reads a splat file or project, with the format the app would. Of a glTF,
/// its splats: a layer for each, stood upright, and no meshes.
pub(crate) fn read(path: &Path) -> Result<Scene, String> {
    let in_file = |e: String| format!("{}: {e}", path.display());
    let data = Arc::new(std::fs::read(path).map_err(|e| in_file(e.to_string()))?);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let beside = |file: &str| std::fs::read(path.with_file_name(file)).ok();
    let formats = formats();
    let scene = |kind: &str, document: Document| Scene {
        path: path.to_owned(),
        kind: kind.to_owned(),
        document,
        antialiased: false,
        camera: None,
        view: None,
    };
    match formats.reader_for(&name, &data) {
        Some(FileFormat::Splats(format)) => {
            let file = format.read_from(Some(path), Arc::clone(&data), &beside);
            let file = file.map_err(in_file)?;
            Ok(Scene {
                antialiased: file.antialiased,
                ..scene(format.name(), Document::new(file.cloud, stem(path)))
            })
        }
        Some(FileFormat::Mesh(format)) => {
            let file = format.read_from(Some(path), Arc::clone(&data), &beside);
            let mut file = file.map_err(in_file)?;
            if file.splats.is_empty() {
                return Err(in_file(
                    "a mesh; gwcli reads splat files and projects".into(),
                ));
            }
            file.scene = MeshScene::default();
            let up = gw_core::UpAxis::default();
            let document = mesh_file_document(&stem(path), file, up).map_err(in_file)?;
            Ok(scene(format.name(), document))
        }
        Some(FileFormat::Project(format)) => {
            let read = format.read(&data, &beside).map_err(in_file)?;
            for what in &read.left_out {
                eprintln!("warning: {}: {what}", path.display());
            }
            let document = Arc::into_inner(read.document)
                .ok_or_else(|| in_file("its format kept the scene".into()))?;
            // The app keeps its anti-aliasing switch in the view settings.
            let antialiased = read.view.as_ref().is_some_and(|v| v.mip_filter)
                || document.splats().filter_3d.is_some();
            Ok(Scene {
                antialiased,
                camera: read.camera,
                view: read.view,
                ..scene(format.name(), document)
            })
        }
        None => {
            let supported = formats.readable_extensions().join(", .");
            Err(in_file(format!(
                "unknown file type (supported: .{supported})"
            )))
        }
    }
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
    let formats = formats();
    let format = match formats.writer_for(&name) {
        Some(FileFormat::Splats(format)) => format,
        Some(FileFormat::Project(format)) => {
            let splats = scene.document.live_count();
            let mut view = scene.view;
            // A splat file says it's anti-aliased in itself, a project in the
            // app's view settings.
            if scene.antialiased {
                view.get_or_insert_default().mip_filter = true;
            }
            let scene = gw_plugin_headless::Scene {
                camera: scene.camera,
                view,
                ..gw_plugin_headless::Scene::new(scene.document)
            };
            gw_io::atomic::write_file(path, |out| format.write(&scene, out)).map_err(in_file)?;
            return Ok(format!("{} splats", count(splats)));
        }
        Some(FileFormat::Mesh(_)) | None => {
            let splats = formats.splats.iter().filter(|f| f.can_write());
            let projects = formats.projects.iter().filter(|f| f.can_write());
            let mut endings: Vec<&str> = splats
                .map(|f| f.suffix())
                .chain(projects.flat_map(|f| f.extensions().iter().copied()))
                .collect();
            endings.sort_unstable();
            endings.dedup();
            return Err(in_file(format!(
                "unknown output format (use .{})",
                endings.join(", .")
            )));
        }
    };
    let doc = &scene.document;
    let cloud = splats_to_write(&**format, doc);
    let antialiased = scene.antialiased || cloud.filter_3d.is_some();
    gw_io::atomic::write_file(path, |out| format.write(&cloud, antialiased, out))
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

    /// glTF is Y-up, so a scene's splats are turned on their way into one and
    /// back out of it.
    #[test]
    fn glb_splats_are_written_y_up_and_read_upright() {
        let mut cloud = gw_core::SplatCloud::with_capacity(1, 0);
        cloud.positions.push([1.0, 2.0, 3.0]);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(0.0);
        cloud.sh_dc.push([0.0; 3]);
        let path = std::env::temp_dir().join(format!("gwcli-up-{}.glb", std::process::id()));
        let scene = Scene {
            path: path.clone(),
            kind: String::new(),
            document: Document::new(cloud, "scan"),
            antialiased: false,
            camera: None,
            view: None,
        };
        let up = scene.document.up_axis();
        write(scene, &path).unwrap();
        let in_file = gw_io::read_any("a.glb", &std::fs::read(&path).unwrap()).unwrap();
        let read = read(&path);
        std::fs::remove_file(&path).unwrap();
        let turned = up.to_y_up() * Vec3::new(1.0, 2.0, 3.0);
        assert!(Vec3::from(in_file.cloud.positions[0]).abs_diff_eq(turned, 1e-5));
        let (positions, _) = world_positions(&read.unwrap().document, 1);
        assert!(Vec3::from(positions[0]).abs_diff_eq(Vec3::new(1.0, 2.0, 3.0), 1e-5));
    }
}
