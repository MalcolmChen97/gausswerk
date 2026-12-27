//! A project format: several XYZ point clouds as layers, with a camera.
//! Text: an `XYZ scene` header, an optional
//! `camera ex ey ez tx ty tz up` line (eye, target, up axis `+Y`, `-Y`, `+Z`
//! or `-Z`), then for each layer a `layer <name>` line and its points as
//! [`crate::XyzFormat`] reads them (`x y z [r g b]`, in world space).
//!
//! Once registered with `register_project_format`, it opens like a
//! `.gwproj` (File → Open and dropped files replace the scene), and File →
//! "Export scene as" writes it. A project format gets the whole scene (all
//! layers, the camera, view and lighting settings) instead of one cloud or
//! mesh; this one keeps the splat layers' points and the camera.

use std::fmt::Write as _;

use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::encoding::sh_dc_to_rgb;
use gw_plugin_api::gw_core::{Document, Layer, LayerContent, SplatState, UpAxis};
use gw_plugin_api::{ProjectFormat, Resolver, Scene, SceneCamera, SourceFile, WriteSeek};

use crate::xyz_format::read_points;

const HEADER: &str = "XYZ scene";

pub struct XyzSceneFormat;

/// How the file names the up axes.
const UP_NAMES: [(UpAxis, &str); 4] = [
    (UpAxis::PosY, "+Y"),
    (UpAxis::NegY, "-Y"),
    (UpAxis::PosZ, "+Z"),
    (UpAxis::NegZ, "-Z"),
];

impl ProjectFormat for XyzSceneFormat {
    fn name(&self) -> &str {
        "XYZ scene"
    }

    fn extensions(&self) -> &[&str] {
        &["xyzs"]
    }

    fn sniff(&self, file: &SourceFile) -> bool {
        file.starts_with(HEADER.as_bytes())
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    /// The points are all in the file, so `_resolve` goes unused.
    fn read(&self, file: &SourceFile, _resolve: Resolver<'_>) -> Result<Scene, String> {
        let data = file.bytes()?;
        let text = std::str::from_utf8(&data).map_err(|_| "not a text file")?;
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(HEADER) {
            return Err("no XYZ scene header".into());
        }
        let mut camera = None;
        let mut up_axis = UpAxis::default();
        // Each layer's name and its points' lines, as an XYZ file.
        let mut layers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if let Some(rest) = line.strip_prefix("camera ") {
                let (read, up) = read_camera(rest)?;
                camera = Some(read);
                up_axis = up;
            } else if let Some(name) = line.strip_prefix("layer ") {
                layers.push((name.trim().to_owned(), String::new()));
            } else if let Some((_, points)) = layers.last_mut() {
                points.push_str(line);
                points.push('\n');
            } else if !line.trim().is_empty() {
                return Err("points before the first `layer` line".into());
            }
        }
        let mut document: Option<Document> = None;
        for (name, points) in layers {
            let cloud = read_points(&points).map_err(|e| format!("layer {name}: {e}"))?;
            let Some(doc) = &mut document else {
                document = Some(Document::new(cloud, name));
                continue;
            };
            // A layer of its own, shown on top (the end of the order the
            // Layers panel shows them in). The document keeps each splat's
            // state and layer itself.
            doc.add_layer(Layer::new(name), cloud, SplatState::default(), usize::MAX);
        }
        let mut document = document.ok_or("no layers")?;
        document.set_up_axis(up_axis);
        Ok(Scene {
            camera,
            ..Scene::new(document)
        })
    }

    fn write(&self, scene: &Scene, out: &mut dyn WriteSeek) -> Result<(), String> {
        let doc = &*scene.document;
        let mut text = format!("{HEADER}\n");
        if let Some(camera) = &scene.camera {
            let [ex, ey, ez] = camera.eye(doc.up_axis()).to_array();
            let [tx, ty, tz] = camera.target.to_array();
            let up = UP_NAMES.iter().find(|(axis, _)| *axis == doc.up_axis());
            let up = up.map_or("-Y", |(_, name)| name);
            writeln!(text, "camera {ex} {ey} {ez} {tx} {ty} {tz} {up}").unwrap();
        }
        for &i in doc.layer_order() {
            let layer = &doc.layers()[i];
            // Removed layers stay in the document for undo; meshes aren't
            // points.
            if layer.removed || !matches!(layer.content, LayerContent::Splats) {
                continue;
            }
            writeln!(text, "layer {}", layer.name).unwrap();
            let to_world = doc.layer_matrix(i);
            for j in doc.layer_indices(i) {
                let j = j as usize;
                if doc.states()[j].is_deleted() {
                    continue;
                }
                let p = to_world.transform_point3(Vec3::from(doc.splats().positions[j]));
                let rgb = sh_dc_to_rgb(doc.splats().sh_dc[j]).clamp(Vec3::ZERO, Vec3::ONE) * 255.0;
                let rgb = rgb.round().as_uvec3();
                writeln!(
                    text,
                    "{} {} {} {} {} {}",
                    p.x, p.y, p.z, rgb.x, rgb.y, rgb.z
                )
                .unwrap();
            }
        }
        out.write_all(text.as_bytes()).map_err(|e| e.to_string())
    }
}

/// `ex ey ez tx ty tz up` as a camera and the scene's up axis.
fn read_camera(line: &str) -> Result<(SceneCamera, UpAxis), String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let [numbers @ .., up] = &words[..] else {
        return Err("camera: expected eye, target and up".into());
    };
    let numbers: Vec<f32> = numbers
        .iter()
        .map(|w| w.parse())
        .collect::<Result<_, _>>()
        .map_err(|_| "camera: not numbers")?;
    let [ex, ey, ez, tx, ty, tz] = numbers[..] else {
        return Err("camera: expected eye, target and up".into());
    };
    let up = UP_NAMES
        .iter()
        .find(|(_, name)| name == up)
        .ok_or_else(|| format!("camera: unknown up axis {up}"))?
        .0;
    let fov = 50f32.to_radians();
    let eye = Vec3::new(ex, ey, ez);
    let camera = SceneCamera::looking_from(eye, Vec3::new(tx, ty, tz), up, fov);
    Ok((camera, up))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = "XYZ scene
camera 0 -2 5 0 0 0 -Y
layer Red
0 0 0 255 0 0
1 0 0 255 0 0
layer Blue
0 1 0 0 0 255
";

    fn read(text: &str) -> Result<Scene, String> {
        let file = SourceFile::from_bytes("a.xyzs", text.as_bytes().to_vec());
        XyzSceneFormat.read(&file, &|_| None)
    }

    fn error(text: &str) -> String {
        read(text).err().expect("an error")
    }

    #[test]
    fn layers_and_the_camera_are_read_and_written_back() {
        let scene = read(SCENE).unwrap();
        let doc = &*scene.document;
        assert_eq!(doc.layers().len(), 2);
        assert_eq!(doc.layers()[1].name, "Blue");
        assert_eq!(doc.layer_of(), [0, 0, 1]);
        let camera = scene.camera.as_ref().unwrap();
        assert_eq!(doc.up_axis(), UpAxis::NegY);
        let eye = camera.eye(doc.up_axis());
        assert!(eye.abs_diff_eq(Vec3::new(0.0, -2.0, 5.0), 1e-4), "{eye}");

        let mut written = std::io::Cursor::new(Vec::new());
        XyzSceneFormat.write(&scene, &mut written).unwrap();
        let written = SourceFile::from_bytes("b.xyzs", written.into_inner());
        assert!(XyzSceneFormat.sniff(&written));
        let again = XyzSceneFormat.read(&written, &|_| None).unwrap();
        assert_eq!(again.document.layer_of(), doc.layer_of());
        assert_eq!(again.document.splats().positions, doc.splats().positions);
        let eye = again.camera.unwrap().eye(again.document.up_axis());
        assert!(eye.abs_diff_eq(Vec3::new(0.0, -2.0, 5.0), 1e-4), "{eye}");
    }

    #[test]
    fn says_what_is_wrong() {
        assert!(error("XYZ\n").contains("header"));
        assert!(error("XYZ scene\n").contains("no layers"));
        let early = error("XYZ scene\n0 0 0\n");
        assert!(early.contains("before the first"), "{early}");
        let up = error("XYZ scene\ncamera 0 0 1 0 0 0 up\nlayer A\n0 0 0\n");
        assert!(up.contains("up axis"), "{up}");
    }
}
