//! Import and save, plus helpers that mirror the document to the
//! renderer.

use eframe::{egui, egui_wgpu};
use glam::{Mat4, Vec3};
use gw_core::layer::{export_meshes, flatten};
use gw_core::mesh::{MeshFile, MeshScene, PlacedSplats};
use gw_core::{
    Dirty, Document, Edit, History, Layer, LayerChange, Named, NewLayer, SplatCloud, Trs,
};
use gw_plugin_kit::widgets::format_count;
use gw_render::LayerParams;

use super::GausswerkApp;
use super::toasts::Notice;
use crate::viewport::ViewportResources;

/// What [`GausswerkApp::sync_gpu`] last worked out from the document.
#[derive(Default)]
pub(super) struct Synced {
    /// The document revision `shared.counts` and `meshes.drawn_faces` were
    /// taken at.
    pub(super) revision: Option<u64>,
    /// The SH degree of the splats on the GPU.
    pub(super) sh_degree: u32,
    /// What the scene holds, as last shown in the status.
    pub(super) summary: String,
}

/// Frees the GPU copy of the document (its splats and meshes), so the next
/// [`sync`] uploads afresh.
pub fn drop_gpu_copy(render_state: Option<&egui_wgpu::RenderState>) {
    if let Some(rs) = render_state
        && let Some(res) = rs
            .renderer
            .write()
            .callback_resources
            .get_mut::<ViewportResources>()
    {
        res.splats = None;
        // Syncing with no meshes frees them all.
        res.scene
            .sync_meshes(&rs.device, &rs.queue, std::iter::empty(), &[]);
    }
}

/// Mirrors the `dirty` parts of `doc` to the GPU, or all of it if there is no
/// GPU copy yet. Returns the uploaded SH degree if the number of splats on
/// the GPU changed (or everything was uploaded), `None` if not.
pub fn sync(
    render_state: Option<&egui_wgpu::RenderState>,
    doc: &Document,
    dirty: &Dirty,
) -> Result<Option<u32>, String> {
    let rs = render_state.ok_or("no GPU")?;
    let mut renderer = rs.renderer.write();
    let res = renderer
        .callback_resources
        .get_mut::<ViewportResources>()
        .ok_or("renderer missing")?;
    let n = doc.splats().len();
    // `res.renderer` and `res.splats` are different fields, so borrowing one
    // mutably and the other at the same time is fine.
    let Some(splats) = &mut res.splats else {
        let mut splats = res
            .renderer
            .upload(&rs.device, &rs.queue, doc.splats())
            .map_err(|e| e.to_string())?;
        splats.write_state(&rs.queue, doc.states(), doc.layer_of(), &[0..n]);
        let degree = splats.sh_degree();
        res.splats = Some(splats);
        return Ok(Some(degree));
    };
    let old_len = splats.len();
    let uploaded = res
        .renderer
        .resize(&rs.device, &rs.queue, splats, doc.splats())
        .map_err(|e| e.to_string())?;
    let state_ranges = if uploaded {
        vec![0..n]
    } else {
        splats.write_splats(&rs.queue, doc.splats(), &dirty.splats.ranges(n));
        dirty.state.ranges(n)
    };
    splats.write_state(&rs.queue, doc.states(), doc.layer_of(), &state_ranges);
    Ok((uploaded || old_len != n).then(|| splats.sh_degree()))
}

/// How each layer is drawn, with `previews` (layers being edited) applied.
pub fn layer_params(doc: &Document, previews: &[(usize, Layer)]) -> Vec<LayerParams> {
    doc.layers()
        .iter()
        .enumerate()
        .map(|(i, layer)| {
            let layer = previews
                .iter()
                .find(|(index, _)| *index == i)
                .map_or(layer, |(_, preview)| preview);
            LayerParams::from_layer(layer)
        })
        .collect()
}

/// A file name without its extension.
pub fn file_stem(name: &str) -> &str {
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

/// A sphere (center, radius) around the bulk of the splats and the visible
/// meshes, of one layer or of all shown layers: for framing and pivots.
pub fn scene_sphere(doc: &Document, layer: Option<usize>) -> Option<(Vec3, f32)> {
    let splats = gw_core::bounds::robust_bounds(&sample_world_positions(doc, layer));
    let meshes = doc.mesh_bounds(layer);
    match (splats, meshes) {
        (Some(sphere), None) => Some(sphere),
        (None, Some((lo, hi))) => Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length().max(1e-3))),
        (Some((center, radius)), Some((lo, hi))) => {
            let (lo, hi) = (lo.min(center - radius), hi.max(center + radius));
            Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length()))
        }
        (None, None) => None,
    }
}

/// Uploads the meshes of every layer (removed ones too, so undoing a
/// removal is instant) and frees those no layer uses.
pub fn sync_meshes<'a>(
    render_state: Option<&egui_wgpu::RenderState>,
    doc: &'a Document,
    previews: impl Iterator<Item = &'a MeshScene>,
    subsets: &[gw_render::FaceSubset],
) {
    let Some(rs) = render_state else {
        return;
    };
    let mut renderer = rs.renderer.write();
    if let Some(res) = renderer.callback_resources.get_mut::<ViewportResources>() {
        let scenes = doc
            .layers()
            .iter()
            .filter_map(|l| l.mesh_scene())
            .chain(previews);
        res.scene
            .sync_meshes(&rs.device, &rs.queue, scenes, subsets);
    }
}

/// The image of the faces seen that `stroke` tests against (see
/// `FaceStroke::needs_seen`), drawn on the GPU: far faster than the stroke
/// draws it itself on heavy meshes. `None` where it can't be (on the web,
/// or before the meshes are synced).
pub fn render_face_ids(
    render_state: Option<&egui_wgpu::RenderState>,
    doc: &Document,
    stroke: &gw_core::faces::FaceStroke,
) -> Option<Vec<u32>> {
    let rs = render_state?;
    let (view_proj, size) = stroke.seen_view();
    let placed = doc.placed_primitives();
    // Numbered as the stroke numbers them: in order, one after another.
    let mut first = 0;
    let draws: Vec<gw_render::FaceIdDraw> = placed
        .iter()
        .map(|p| {
            let draw = gw_render::FaceIdDraw {
                primitive: p.primitive,
                matrix: p.matrix,
                first,
                hidden: doc.faces().hidden.get(&p.key).map(|b| &b.words[..]),
            };
            first += (p.primitive.indices.len() / 3) as u32;
            draw
        })
        .collect();
    let mut renderer = rs.renderer.write();
    let res = renderer.callback_resources.get_mut::<ViewportResources>()?;
    let size = size.map(|v| v as u32);
    res.scene
        .render_face_ids(&rs.device, &rs.queue, view_proj, size, &draws)
}

/// "N splats, M triangles in K layer(s)", for `GausswerkApp::status`.
pub fn scene_summary(doc: &Document, sh_degree: u32) -> String {
    let live = doc.layers().iter().filter(|l| !l.removed);
    let triangles: usize = live
        .clone()
        .filter_map(|l| l.mesh_scene())
        .map(|s| s.stats().triangles)
        .sum();
    let layers = live.count();
    let splats = doc.splats().len();
    let (n_splats, n_triangles) = (splats, triangles);
    let (splats, triangles) = (format_count(splats), format_count(triangles));
    match (n_splats, n_triangles) {
        (_, 0) => format!("{splats} splats in {layers} layer(s), SH degree {sh_degree}"),
        (0, _) => format!("{triangles} triangles in {layers} layer(s)"),
        _ => format!("{splats} splats and {triangles} triangles in {layers} layers"),
    }
}

/// Up to ~100k splat positions in world space (of one layer, or all visible
/// layers), for framing and pivots: a sample is plenty for robust bounds.
pub fn sample_world_positions(doc: &Document, layer: Option<usize>) -> Vec<[f32; 3]> {
    let matrices: Vec<_> = (0..doc.layers().len())
        .map(|l| doc.layer_matrix(l))
        .collect();
    let n = doc.splats().len();
    let step = (n / 100_000).max(1);
    (0..n)
        .step_by(step)
        .filter(|&i| {
            let l = doc.layer_of()[i] as usize;
            !doc.states()[i].is_deleted()
                && doc.is_kept(i)
                && match layer {
                    Some(only) => l == only,
                    None => doc.layers()[l].is_shown(),
                }
        })
        .map(|i| {
            let m = &matrices[doc.layer_of()[i] as usize];
            m.transform_point3(doc.splats().positions[i].into()).into()
        })
        .collect()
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
        layer.transform.rotation = self.camera.up.to_y_up().inverse();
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
        let MeshFile { scene, splats } = file;
        let mut layers = Vec::new();
        if scene.stats().meshes > 0 || splats.is_empty() {
            let content = NewLayer::Mesh(scene.clone());
            layers.push((self.mesh_layer(name, scene), content));
        }
        let upright = self.camera.up.to_y_up().inverse();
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
        let Some(doc) = &self.document else {
            return;
        };
        let mut cloud = flatten(doc);
        if format.writes_y_up() {
            let all: Vec<u32> = (0..cloud.len() as u32).collect();
            let upright = Mat4::from_quat(self.camera.up.to_y_up());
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
            self.shared.view_settings.mip_filter,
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
        let Some(doc) = &self.document else {
            return;
        };
        // Most formats are Y-up; some keep the scene's axes, to line up
        // with the splats in other tools.
        let root = if format.writes_y_up() {
            Mat4::from_quat(self.camera.up.to_y_up())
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
