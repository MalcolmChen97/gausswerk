//! Files coming in and going out: splat and mesh files imported as layers
//! or opened as a new scene, and the visible layers saved as a splat or
//! mesh file.

use eframe::egui;
use glam::Mat4;
use gw_core::layer::{export_meshes, flatten};
use gw_core::mesh::{MeshFile, MeshScene, PlacedSplats};
use gw_core::{Document, Edit, History, Layer, LayerChange, Named, NewLayer, SplatCloud, Trs};
use gw_plugin_kit::widgets::format_count;

use super::GausswerkApp;
use super::toasts::Notice;

/// A file name without its extension.
pub(super) fn file_stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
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

/// `m` as a layer's transform, if it is one: `None` for a shear (a
/// scale along axes the rotation turned), which [`Trs`] can't hold.
fn layer_transform(m: Mat4) -> Option<Trs> {
    let trs = Trs::from_matrix(m);
    let (a, b) = (
        glam::Mat3::from_mat4(m),
        glam::Mat3::from_mat4(trs.matrix()),
    );
    let size = a.to_cols_array().iter().fold(0.0f32, |s, v| s.max(v.abs()));
    let same = (a - b)
        .to_cols_array()
        .iter()
        .all(|d| d.abs() <= 1e-5 * size);
    (same && trs.is_valid()).then_some(trs)
}

impl GausswerkApp {
    /// Adds a loaded file as a new layer.
    pub(super) fn import_layer(&mut self, name: String, cloud: SplatCloud) {
        if !self.can_edit() {
            return;
        }
        let add = Edit::AddLayer {
            name: file_stem(&name).into(),
            content: NewLayer::Splats(cloud),
            settings: Vec::new(),
            select: false,
        };
        self.edit(format!("Import {name}"), add);
    }

    /// A mesh layer for a file's scene, stood upright in the scene: mesh
    /// formats are Y-up, the scene's up axis may differ.
    pub(super) fn mesh_layer(&self, name: &str, scene: MeshScene) -> Layer {
        let mut layer = Layer::mesh(file_stem(name), scene);
        layer.transform.rotation = self.up_axis().to_y_up().inverse();
        layer
    }

    /// Opens a mesh file, or imports it into the scene (as one step): a
    /// mesh layer for its meshes and a splat layer for each of its splats.
    pub(super) fn load_mesh_file(&mut self, name: String, file: MeshFile, import: bool) {
        let mut layers = self.mesh_file_layers(&name, file);
        if import {
            if !self.can_edit() {
                return;
            }
            let mut edits: Vec<Edit> = layers.into_iter().map(add_layer).collect();
            let edit = match edits.len() {
                1 => edits.remove(0),
                _ => Edit::Batch(edits),
            };
            self.edit(format!("Import {name}"), edit);
            return;
        }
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
            // A new scene: its history starts after the layers are in.
            if let Err(e) = History::default().apply(&mut doc, named) {
                self.notify(Notice::Error, format!("{name}: {e}"));
                return;
            }
        }
        self.new_scene(name, doc);
    }

    /// The layers a mesh file's content goes in, never none: a mesh layer
    /// for its meshes (as [`Self::mesh_layer`] makes) unless it holds
    /// only splats, and a splat layer for each of its splats, placed and
    /// stood upright as the meshes are.
    fn mesh_file_layers(&self, name: &str, file: MeshFile) -> Vec<(Layer, NewLayer)> {
        // `apply_loaded` warned of what's left out.
        let MeshFile {
            scene,
            splats,
            left_out: _,
        } = file;
        let mut layers = Vec::new();
        if scene.stats().meshes > 0 || splats.is_empty() {
            let content = NewLayer::Mesh(scene.clone());
            layers.push((self.mesh_layer(name, scene), content));
        }
        let upright = self.up_axis().to_y_up().inverse();
        for placed in splats {
            let PlacedSplats {
                name: own,
                transform,
                mut cloud,
            } = placed;
            let transform = match layer_transform(Mat4::from_quat(upright) * transform) {
                Some(trs) => trs,
                // Shear, which a layer's transform can't hold, is baked in.
                None => {
                    let all: Vec<u32> = (0..cloud.len() as u32).collect();
                    gw_core::transform::transform_splats(&mut cloud.slices_mut(), &all, transform);
                    Trs {
                        rotation: upright,
                        ..Trs::IDENTITY
                    }
                }
            };
            let layer_name = if own.is_empty() {
                file_stem(name).to_owned()
            } else {
                own
            };
            let layer = Layer {
                transform,
                ..Layer::new(layer_name)
            };
            layers.push((layer, NewLayer::Splats(cloud)));
        }
        layers
    }

    /// Saves the visible layers, flattened (layer transforms and colors baked
    /// in, deleted splats left out).
    pub(super) fn save_as(
        &mut self,
        ctx: &egui::Context,
        format: std::sync::Arc<dyn gw_plugin_api::SplatFormat>,
    ) {
        let Some(doc) = self.session.document() else {
            return;
        };
        let mut cloud = flatten(doc);
        if format.writes_y_up() {
            let all: Vec<u32> = (0..cloud.len() as u32).collect();
            let upright = Mat4::from_quat(self.up_axis().to_y_up());
            gw_core::transform::transform_splats(&mut cloud.slices_mut(), &all, upright);
        }
        let stem = self
            .project
            .file_name
            .rsplit_once('.')
            .map_or(self.project.file_name.as_str(), |(stem, _)| stem);
        let stem = if stem.is_empty() { "scene" } else { stem };
        let extension = format.extensions().first().copied().unwrap_or("splats");
        let name = format!("{stem}.{extension}");
        let count = cloud.len();
        if self.loader.save_dialog(
            ctx,
            &name,
            cloud,
            self.session.shared.view_settings.mip_filter,
            format,
        ) {
            self.toasts.status = format!("Saving {} splats…", format_count(count));
        }
    }

    /// Saves the visible mesh layers as `format` (glTF keeps their node
    /// trees, materials and textures; PLY is one mesh with vertex colors).
    /// Layer transforms and colors are baked in.
    pub(super) fn save_mesh_as(
        &mut self,
        ctx: &egui::Context,
        format: std::sync::Arc<dyn gw_plugin_api::MeshFormat>,
    ) {
        let Some(doc) = self.session.document() else {
            return;
        };
        // Most formats are Y-up; some keep the scene's axes, to line up
        // with the splats in other tools.
        let root = if format.writes_y_up() {
            Mat4::from_quat(self.up_axis().to_y_up())
        } else {
            Mat4::IDENTITY
        };
        let scene = export_meshes(doc, root);
        let triangles = scene.stats().triangles;
        if triangles == 0 {
            self.notify(Notice::Info, "No visible mesh layer to save.");
            return;
        }
        let stem = self
            .project
            .file_name
            .rsplit_once('.')
            .map_or(self.project.file_name.as_str(), |(stem, _)| stem);
        let stem = if stem.is_empty() { "scene" } else { stem };
        let extension = format.extensions().first().copied().unwrap_or("mesh");
        let name = format!("{stem}_mesh.{extension}");
        if self.loader.save_mesh_dialog(ctx, &name, format, scene) {
            self.toasts.status = format!("Saving {} triangles…", format_count(triangles));
        }
    }
}
