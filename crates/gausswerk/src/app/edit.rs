//! Clipboard, import and save, plus helpers that mirror the document to the
//! renderer.

use eframe::{egui, egui_wgpu};
use glam::Vec3;
use gw_core::layer::{extract_world, flatten};
use gw_core::mesh::MeshScene;
use gw_core::{
    AddLayer, Batch, Command, Dirty, Document, FlagSelected, Layer, SelectionChange, SetLayer,
    SplatCloud,
};
use gw_plugin_api::BakeRequest;
use gw_render::{BakeSettings, LayerParams, Lighting};

use super::GausswerkApp;
use crate::viewport::ViewportResources;

/// Put on the system clipboard when splats are copied. Pasting only uses the
/// copied splats while the system clipboard still holds this text, so copying
/// something else elsewhere behaves as users expect.
const CLIPBOARD_MARKER: &str = "Gausswerk splats";

pub fn is_clipboard_marker(text: &str) -> bool {
    text.starts_with(CLIPBOARD_MARKER)
}

/// Frees the GPU copy of the document, so the next [`sync`] uploads afresh.
pub fn drop_gpu_copy(render_state: Option<&egui_wgpu::RenderState>) {
    if let Some(rs) = render_state
        && let Some(res) = rs
            .renderer
            .write()
            .callback_resources
            .get_mut::<ViewportResources>()
    {
        res.splats = None;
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
    let n = doc.splats.len();
    // `res.renderer` and `res.splats` are different fields, so borrowing one
    // mutably and the other at the same time is fine.
    let Some(splats) = &mut res.splats else {
        let mut splats = res
            .renderer
            .upload(&rs.device, &rs.queue, &doc.splats)
            .map_err(|e| e.to_string())?;
        splats.write_state(&rs.queue, &doc.state, &doc.layer_of, &[0..n]);
        let degree = splats.sh_degree();
        res.splats = Some(splats);
        return Ok(Some(degree));
    };
    let old_len = splats.len();
    let uploaded = res
        .renderer
        .resize(&rs.device, &rs.queue, splats, &doc.splats)
        .map_err(|e| e.to_string())?;
    let state_ranges = if uploaded {
        vec![0..n]
    } else {
        splats.write_splats(&rs.queue, &doc.splats, &dirty.splats.ranges(n));
        dirty.state.ranges(n)
    };
    splats.write_state(&rs.queue, &doc.state, &doc.layer_of, &state_ranges);
    Ok((uploaded || old_len != n).then(|| splats.sh_degree()))
}

/// How each layer is drawn, with `preview` (a layer being edited) applied.
pub fn layer_params(doc: &Document, preview: Option<(usize, Layer)>) -> Vec<LayerParams> {
    doc.layers
        .iter()
        .enumerate()
        .map(|(i, layer)| {
            let layer = match &preview {
                Some((index, preview)) if *index == i => preview,
                _ => layer,
            };
            LayerParams {
                model: layer.transform.matrix(),
                color: layer.adjust.matrix(),
                opacity: layer.adjust.opacity,
                visible: layer.is_shown(),
            }
        })
        .collect()
}

/// A file name without its extension.
pub fn file_stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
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
pub fn sync_meshes(render_state: Option<&egui_wgpu::RenderState>, doc: &Document) {
    let Some(rs) = render_state else {
        return;
    };
    let mut renderer = rs.renderer.write();
    if let Some(res) = renderer.callback_resources.get_mut::<ViewportResources>() {
        let scenes = doc.layers.iter().filter_map(|l| l.mesh_scene());
        res.scene.sync_meshes(&rs.device, &rs.queue, scenes);
    }
}

/// "N splats, M triangles in K layer(s)" for the status line.
pub fn scene_summary(doc: &Document, sh_degree: u32) -> String {
    let live = doc.layers.iter().filter(|l| !l.removed);
    let triangles: usize = live
        .clone()
        .filter_map(|l| l.mesh_scene())
        .map(|s| s.stats().triangles)
        .sum();
    let layers = live.count();
    let splats = doc.splats.len();
    match (splats, triangles) {
        (_, 0) => format!("{splats} splats in {layers} layer(s), SH degree {sh_degree}"),
        (0, _) => format!("{triangles} triangles in {layers} layer(s)"),
        _ => format!("{splats} splats and {triangles} triangles in {layers} layers"),
    }
}

/// Up to ~100k splat positions in world space (of one layer, or all visible
/// layers), for framing and pivots: a sample is plenty for robust bounds.
pub fn sample_world_positions(doc: &Document, layer: Option<usize>) -> Vec<[f32; 3]> {
    let matrices: Vec<_> = (0..doc.layers.len()).map(|l| doc.layer_matrix(l)).collect();
    let n = doc.splats.len();
    let step = (n / 100_000).max(1);
    (0..n)
        .step_by(step)
        .filter(|&i| {
            let l = doc.layer_of[i] as usize;
            !doc.state[i].is_deleted()
                && match layer {
                    Some(only) => l == only,
                    None => doc.layers[l].is_shown(),
                }
        })
        .map(|i| {
            let m = &matrices[doc.layer_of[i] as usize];
            m.transform_point3(doc.splats.positions[i].into()).into()
        })
        .collect()
}

impl GausswerkApp {
    /// Adds a loaded file as a new layer.
    pub(super) fn import_layer(&mut self, name: String, cloud: SplatCloud) {
        if !self.can_edit() {
            return;
        }
        let command = AddLayer::new(
            format!("Import {name}"),
            cloud,
            Layer::new(file_stem(&name)),
            false,
        );
        self.execute(Box::new(command));
    }

    /// A mesh layer for a file's scene, stood upright in the scene: mesh
    /// formats are Y-up, the scene's up axis may differ.
    pub(super) fn mesh_layer(&self, name: &str, scene: MeshScene) -> Layer {
        let mut layer = Layer::mesh(file_stem(name), scene);
        layer.transform.rotation = self.camera.up.to_y_up().inverse();
        layer
    }

    /// Adds a mesh layer to the scene.
    pub(super) fn import_mesh_layer(&mut self, name: String, layer: Layer) {
        if !self.can_edit() {
            return;
        }
        self.execute(Box::new(AddLayer::mesh(format!("Import {name}"), layer)));
    }

    pub(super) fn copy(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.document else {
            return;
        };
        let indices = doc.selected_indices();
        if indices.is_empty() {
            return;
        }
        let copied = extract_world(doc, &indices);
        self.status = format!("Copied {} splats", copied.len());
        ctx.copy_text(format!("{CLIPBOARD_MARKER} ({})", copied.len()));
        self.clipboard = Some(copied);
    }

    pub(super) fn cut(&mut self, ctx: &egui::Context) {
        if !self.can_edit() {
            return;
        }
        self.copy(ctx);
        if let Some(doc) = &self.document
            && let Some(delete) = FlagSelected::delete(doc)
        {
            let mut delete: Box<dyn Command> = Box::new(delete);
            // Name it "Cut" in the history.
            delete = Box::new(Batch {
                name: "Cut".into(),
                commands: vec![delete],
            });
            self.execute(delete);
        }
    }

    /// Pastes the clipboard as a new, selected layer (and deselects the rest).
    pub(super) fn paste(&mut self, name: &str) {
        if !self.can_edit() {
            return;
        }
        let (Some(doc), Some(data)) = (&self.document, &self.clipboard) else {
            return;
        };
        self.paste_count += 1;
        let mut commands: Vec<Box<dyn Command>> = Vec::new();
        if let Some(deselect) = SelectionChange::select_none(doc) {
            commands.push(Box::new(deselect));
        }
        let layer = Layer::new(format!("{name} {}", self.paste_count));
        commands.push(Box::new(AddLayer::new(name, data.clone(), layer, true)));
        self.execute(Box::new(Batch {
            name: name.into(),
            commands,
        }));
    }

    /// Copies the selection into a new layer in place, ready to be moved.
    pub(super) fn duplicate(&mut self) {
        let Some(doc) = &self.document else {
            return;
        };
        let indices = doc.selected_indices();
        if indices.is_empty() || !self.can_edit() {
            return;
        }
        let copied = extract_world(doc, &indices);
        // Duplicating doesn't replace what's on the clipboard.
        let clipboard = self.clipboard.replace(copied);
        self.paste("Duplicate");
        self.clipboard = clipboard;
    }

    /// Saves the visible layers, flattened (layer transforms and colors baked
    /// in, deleted splats left out).
    pub(super) fn save_as(&mut self, ctx: &egui::Context, format: gw_io::Format) {
        let Some(doc) = &self.document else {
            return;
        };
        let cloud = flatten(doc);
        let stem = self
            .file_name
            .rsplit_once('.')
            .map_or(self.file_name.as_str(), |(stem, _)| stem);
        let stem = if stem.is_empty() { "scene" } else { stem };
        let name = format!("{stem}.{}", format.extension());
        self.status = format!("Saving {} splats…", cloud.len());
        self.loader
            .save_dialog(ctx, &name, cloud, self.view_settings.mip_filter);
    }
}

/// Bakes mesh layer `request.layer` into splats lit by `lighting` (see
/// `gw_core::bake` and `SceneRenderer::bake`), with every shown mesh casting
/// shadows. Returns the edit (a new splat layer, the mesh layer hidden) and
/// a status message. Waits for the GPU.
pub fn bake_mesh(
    render_state: Option<&egui_wgpu::RenderState>,
    doc: &Document,
    request: &BakeRequest,
    lighting: &Lighting,
) -> Result<(Box<dyn Command>, String), String> {
    let rs = render_state.ok_or("Baking needs the GPU renderer.")?;
    let layer = doc
        .layers
        .get(request.layer)
        .filter(|l| !l.removed)
        .ok_or("That layer is gone.")?;
    let scene = layer.mesh_scene().ok_or("Only mesh layers can be baked.")?;
    let mut params = layer_params(doc, None);
    // The baked layer casts shadows on itself even while it's hidden.
    params[request.layer].visible = true;
    let placement = gw_core::bake::place(scene, params[request.layer].model, request.spacing);
    if placement.samples.is_empty() {
        return Err("Nothing to bake: the layer shows no surfaces.".into());
    }
    let mut casters = Vec::new();
    for (l, p) in doc.layers.iter().zip(&params) {
        if let Some(s) = l.mesh_scene() {
            gw_render::scene::collect_draws(s, p, &mut casters);
        }
    }
    let settings = BakeSettings {
        min_roughness: request.min_roughness,
        style: request.style,
    };
    let cloud = {
        let mut renderer = rs.renderer.write();
        let res = renderer
            .callback_resources
            .get_mut::<ViewportResources>()
            .ok_or("The viewport isn't set up yet.")?;
        res.scene.bake(
            &rs.device,
            &rs.queue,
            &placement,
            &params[request.layer],
            &casters,
            lighting,
            &settings,
        )
    };
    if cloud.is_empty() {
        return Err("The bake made no splats (are the materials cut out?).".into());
    }
    let message = format!("Baked “{}” into {} splats.", layer.name, cloud.len());
    let mut hidden = layer.clone();
    hidden.visible = false;
    let name = format!("{} splats", layer.name);
    let command = Batch {
        name: "Convert to Splats".into(),
        commands: vec![
            Box::new(SetLayer {
                name: "Hide Mesh".into(),
                index: request.layer,
                old: layer.clone(),
                new: hidden,
            }),
            Box::new(AddLayer::new(
                "Add Baked Splats",
                cloud,
                Layer::new(name),
                false,
            )),
        ],
    };
    Ok((Box::new(command), message))
}
