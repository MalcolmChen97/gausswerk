//! Between files and a document's layers: the layers a mesh file's content
//! goes in, and the splats a splat format is handed to write. The app and
//! `gwcli` share it, so that a file opens and saves alike in both.

use glam::{Mat3, Mat4};
use gw_core::layer::flatten;
use gw_core::mesh::{MeshFile, MeshScene, PlacedSplats};
use gw_core::transform::transform_splats;
use gw_core::{
    Document, Edit, History, Layer, LayerChange, Named, NewLayer, SplatCloud, Trs, UpAxis,
};

use crate::SplatFormat;

/// Everything visible in `doc` as `format` is to write it
/// ([`SplatFormat::write`]): in world space, turned Y-up if the format is.
pub fn splats_to_write(format: &dyn SplatFormat, doc: &Document) -> SplatCloud {
    let mut cloud = flatten(doc);
    if format.writes_y_up() {
        transform_all(&mut cloud, Mat4::from_quat(doc.up_axis().to_y_up()));
    }
    cloud
}

/// A mesh layer named `name` for a file's scene, stood upright in a scene
/// with `up` up: mesh formats are Y-up.
pub fn mesh_layer(name: &str, scene: MeshScene, up: UpAxis) -> Layer {
    let mut layer = Layer::mesh(name, scene);
    layer.transform.rotation = up.to_y_up().inverse();
    layer
}

/// The edit adding what a mesh file holds to a scene with `up` up: a mesh
/// layer for its meshes and a splat layer for each of its splats, those
/// the file has no name for named `name`.
pub fn mesh_file_edit(name: &str, file: MeshFile, up: UpAxis) -> Edit {
    let layers = mesh_file_layers(name, file, up);
    let mut edits: Vec<Edit> = layers.into_iter().map(add_layer).collect();
    match edits.len() {
        1 => edits.remove(0),
        _ => Edit::Batch(edits),
    }
}

/// A document of what a mesh file holds, in the layers [`mesh_file_edit`]
/// adds, for a scene with `up` up. Setting the document's up axis is left
/// to the caller.
pub fn mesh_file_document(name: &str, file: MeshFile, up: UpAxis) -> Result<Document, String> {
    let mut layers = mesh_file_layers(name, file, up);
    let (first, content) = layers.remove(0);
    let mut doc = match content {
        NewLayer::Splats(cloud) => {
            let mut doc = Document::new(cloud, "");
            *doc.layer_mut(0) = first;
            doc
        }
        NewLayer::Mesh(_) => Document::with_layer(first),
    };
    if !layers.is_empty() {
        let edits = Edit::Batch(layers.into_iter().map(add_layer).collect());
        let named = Named::new(format!("Open {name}"), edits, &doc);
        // A history of its own: the document's starts after the layers are in.
        History::default()
            .apply(&mut doc, named)
            .map_err(|e| e.to_string())?;
    }
    Ok(doc)
}

/// The layers a mesh file's content goes in, never none: a mesh layer for
/// its meshes ([`mesh_layer`]) unless it holds only splats, and a splat
/// layer for each of its splats, placed and stood upright as the meshes are.
/// What the file left out is for whoever read it to warn of.
fn mesh_file_layers(name: &str, file: MeshFile, up: UpAxis) -> Vec<(Layer, NewLayer)> {
    let MeshFile {
        scene,
        splats,
        left_out: _,
    } = file;
    let mut layers = Vec::new();
    if scene.stats().meshes > 0 || splats.is_empty() {
        let content = NewLayer::Mesh(scene.clone());
        layers.push((mesh_layer(name, scene, up), content));
    }
    let upright = up.to_y_up().inverse();
    for placed in splats {
        let PlacedSplats {
            name: own,
            transform,
            mut cloud,
        } = placed;
        let transform =
            layer_transform(Mat4::from_quat(upright) * transform).unwrap_or_else(|| {
                // Shear, which a layer's transform can't hold, is baked in.
                transform_all(&mut cloud, transform);
                Trs {
                    rotation: upright,
                    ..Trs::IDENTITY
                }
            });
        let layer = Layer {
            transform,
            ..Layer::new(if own.is_empty() { name.to_owned() } else { own })
        };
        layers.push((layer, NewLayer::Splats(cloud)));
    }
    layers
}

/// The edit adding `layer` holding `content`, with its settings.
fn add_layer((layer, content): (Layer, NewLayer)) -> Edit {
    Edit::AddLayer {
        settings: LayerChange::settings_of(&layer),
        name: layer.name,
        content,
        select: false,
    }
}

fn transform_all(cloud: &mut SplatCloud, transform: Mat4) {
    let all: Vec<u32> = (0..cloud.len() as u32).collect();
    transform_splats(&mut cloud.columns_mut(), &all, transform);
}

/// `m` as a layer's transform, if it is one: `None` for a shear (a
/// scale along axes the rotation turned), which [`Trs`] can't hold.
fn layer_transform(m: Mat4) -> Option<Trs> {
    let trs = Trs::from_matrix(m);
    let (a, b) = (Mat3::from_mat4(m), Mat3::from_mat4(trs.matrix()));
    let size = a.to_cols_array().iter().fold(0.0f32, |s, v| s.max(v.abs()));
    let same = (a - b)
        .to_cols_array()
        .iter()
        .all(|d| d.abs() <= 1e-5 * size);
    (same && trs.is_valid()).then_some(trs)
}
