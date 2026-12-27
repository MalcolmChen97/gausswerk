//! Mirroring the document to the renderer: its splats and meshes
//! uploaded as they change, how each layer is drawn, the image of the
//! faces seen for face strokes, and the summary of what's mirrored.

use eframe::egui_wgpu;
use gw_core::mesh::{Id, MeshScene};
use gw_core::{Dirty, Document, Layer, sh_bands};
use gw_plugin_api::Notice;
use gw_plugin_kit::widgets::format_count;
use gw_render::LayerParams;

use crate::viewport::ViewportResources;

/// What [`super::GausswerkApp::sync_gpu`] last worked out from the document.
#[derive(Default)]
pub(super) struct Synced {
    /// The document revision `shared.counts` and `meshes.drawn_faces` were
    /// taken at.
    pub(super) revision: Option<u64>,
    /// The document's layer and splat counts and
    /// [`gw_core::Snapshot::splats_revision`] then.
    pub(super) splats: (usize, usize, u64),
    /// The SH degree of the splats on the GPU.
    pub(super) sh_degree: u32,
    /// What the scene holds, as last shown in the status.
    pub(super) summary: String,
    /// The document and SH degree the user was last warned of
    /// ([`super::GausswerkApp::warn_of_lost_color`]).
    warned: Option<(Id, u32)>,
}

/// Frees the GPU copy of the document (its splats and meshes), so the next
/// [`sync`] uploads afresh.
pub(super) fn drop_gpu_copy(render_state: Option<&egui_wgpu::RenderState>) {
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
pub(super) fn sync(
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

/// The highest SH degree a layout of `sh_rest_count` floats per splat holds.
fn stored_degree(sh_rest_count: usize) -> u32 {
    let held = |band: &u8| 3 * sh_bands::coefficients(*band) <= sh_rest_count;
    (0..=sh_bands::MAX_BAND)
        .rev()
        .find(held)
        .unwrap_or(0)
        .into()
}

impl super::GausswerkApp {
    /// Warns that the GPU holds the splats' color up to SH degree `shown`
    /// only, if they have more: once for a scene, and again when it drops
    /// further.
    pub(super) fn warn_of_lost_color(&mut self, shown: u32) {
        let Some(doc) = self.session.document() else {
            return;
        };
        let stored = stored_degree(doc.splats().sh_rest_count());
        let lost = (shown < stored).then(|| (doc.id(), shown));
        if lost.is_some() && lost != self.synced.warned {
            self.toasts.push(
                Notice::Warning,
                format!(
                    "This GPU can't hold all of the splats' view-dependent color: it's shown \
                     at SH degree {shown} of {stored}. The scene keeps it all."
                ),
            );
        }
        self.synced.warned = lost;
    }
}

/// How each layer is drawn, with `previews` (layers being edited) applied.
pub(super) fn layer_params(doc: &Document, previews: &[(usize, Layer)]) -> Vec<LayerParams> {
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

/// Uploads the meshes of every layer (removed ones too, so undoing a
/// removal is instant) and frees those no layer uses.
pub(super) fn sync_meshes<'a>(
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
pub(super) fn render_face_ids(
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
pub(super) fn scene_summary(doc: &Document, sh_degree: u32) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_holds_whole_degrees() {
        for (floats, degree) in [(0, 0), (8, 0), (9, 1), (24, 2), (45, 3), (72, 3)] {
            assert_eq!(stored_degree(floats), degree, "{floats} floats");
        }
    }
}
