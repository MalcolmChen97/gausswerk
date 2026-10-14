//! Clipboard, import and save, plus helpers that mirror the document to the
//! renderer.

use eframe::{egui, egui_wgpu};
use gw_core::layer::{extract_world, flatten};
use gw_core::{
    AddLayer, Batch, Command, Dirty, Document, FlagSelected, Layer, SelectionChange, SplatCloud,
};
use gw_render::LayerParams;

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
        let layer_name = name
            .rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem);
        let command = AddLayer::new(
            format!("Import {name}"),
            cloud,
            Layer::new(layer_name),
            false,
        );
        self.execute(Box::new(command));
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
