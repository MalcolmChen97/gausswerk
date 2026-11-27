//! The end of each frame: what tools, panels and menu items asked for this
//! frame ([`ToolAction`]s) is done, then the viewport's paint is queued with
//! everything the renderer needs: the selection step, previews, mesh draws
//! and face highlights, lighting and the GPU requests going out with it.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::{egui, egui_wgpu};
use glam::Mat4;
use gw_core::faces::{self, PlacedPrimitive};
use gw_core::lattice::Lattice;
use gw_core::mesh::{Id, MeshScene};
use gw_core::soft::SoftField;
use gw_core::{Document, Layer};
use gw_plugin_api::{OpenMode, ToolAction};
use gw_render::{
    FaceHighlight, FaceSubset, HighlightFaces, LayerParams, MeshDraw, SelectionRequest,
};

use super::dock::Tab;
use super::selecting::{PendingSelection, masks_faces, shown_faces};
use super::viewport_tab::ViewportSlot;
use super::{GausswerkApp, edit};
use crate::lighting;
use crate::loader::LoadMode;
use crate::viewport::{self, FrameExtras};

/// What the GPU's mesh cache and the face highlights were last made from.
#[derive(Default)]
pub(super) struct MeshCaches {
    /// The document revision and previewed meshes (their primitives) the
    /// GPU's mesh cache last held (synced in the viewport paint).
    pub(super) previews: Option<(u64, Vec<Id>)>,
    /// The vertex indices of the selected (and locked) faces, by
    /// `FaceBits::id`, to highlight them.
    pub(super) highlights: HashMap<Id, HighlightFaces>,
    /// The faces left to draw of placed primitives with hidden faces, as
    /// last synced to the GPU: their draws name the subset instead.
    pub(super) drawn_faces: HashMap<PlacedPrimitive, FaceSubset>,
    /// The mesh layers with selected faces as a transform being previewed
    /// shows them, and the document revision, transform and soft field
    /// they're for.
    pub(super) moved_faces: Option<MovedFaces>,
}

/// The document revision and transform a preview of moved faces is for,
/// and the mesh layers (by index) as it shows them.
type MovedFaces = ((u64, Mat4, usize), Vec<(usize, MeshScene)>);

/// What this frame's actions ask the viewport to show, without changing the
/// document.
#[derive(Default)]
struct Previews {
    /// The selection step for the GPU.
    selection: Option<SelectionRequest>,
    /// A world-space transform of the target.
    transform: Option<Mat4>,
    /// Layers drawn with other settings (e.g. while a color slider is
    /// dragged).
    layers: Vec<(usize, Layer)>,
    /// The selected splats bent by a lattice.
    lattice: Option<Lattice>,
}

impl GausswerkApp {
    /// Applies what tools and panels asked for this frame, then queues the
    /// splat rendering into the viewport's reserved slot.
    pub(super) fn finish_frame(&mut self, ctx: &egui::Context) {
        let tint_selected = self.target.editing_axes
            || self
                .active_tool
                .is_none_or(|i| self.registry.tools_mut()[i].shows_selection());
        let mut previews = self.apply_actions(ctx);
        self.sync_gpu();
        if self.selecting.pending.is_some() || self.picking.pending.is_some() {
            // Keep polling the GPU readback even if the mouse is still.
            ctx.request_repaint();
        }
        // GPU work goes out with the viewport's paint callback, and egui
        // drops a discarded pass's paint (a pass laid out again at once, as
        // when a toast appears): it waits for the next pass, the selection
        // step here and the pick, histograms and values left in their
        // fields. Without that, a stroke whose step was lost would keep the
        // selection busy for good. The step left from before goes first,
        // and one made now waits a pass behind it.
        if ctx.will_discard() {
            if let Some(step) = previews.selection {
                self.selecting.unsent = Some(step);
            }
            self.viewport.slot = None;
            return;
        }
        if let Some(unsent) = self.selecting.unsent.take() {
            self.selecting.unsent = previews.selection.replace(unsent);
        }
        self.paint_viewport(ctx, previews, tint_selected);
    }

    /// Does what tools, panels and menu items asked for this frame, in the
    /// order they asked, and returns what they want previewed.
    fn apply_actions(&mut self, ctx: &egui::Context) -> Previews {
        let tool_name = self.active_tool_name();
        let mut previews = Previews::default();
        for action in std::mem::take(&mut self.frame_actions) {
            match action {
                ToolAction::Execute(command) => {
                    if self.can_edit() {
                        self.execute(command);
                    }
                }
                ToolAction::Select(step) => {
                    if let Some(step) = self.select_step(ctx, step, &tool_name) {
                        previews.selection = Some(step);
                    }
                }
                // A flattened (or NaN) preview would draw garbage: show none.
                ToolAction::PreviewTransform(delta) if gw_core::transform::is_invertible(delta) => {
                    previews.transform = Some(delta);
                }
                ToolAction::PreviewTransform(_) => {}
                ToolAction::CommitTransform { delta, name } => {
                    previews.transform = None;
                    self.commit_transform(delta, name);
                }
                ToolAction::SetActiveLayer(layer) => self.set_active_layer(layer),
                ToolAction::PreviewLayer { index, layer } => previews.layers.push((index, layer)),
                ToolAction::PreviewLattice(lattice) => previews.lattice = Some(lattice),
                ToolAction::SetLocalAxes(axes) => self.set_local_axes(axes),
                ToolAction::BakeMesh(request, finish, handle) => {
                    self.bake_mesh(ctx, &request, finish, handle)
                }
                ToolAction::RequestHistograms(request) => self.readbacks.ask_histograms(request),
                ToolAction::ComputeValues(shader, handle) => {
                    self.readbacks.ask_values(shader, handle);
                }
                ToolAction::SetSplatColors(colors) => self.shared.splat_colors = colors,
                ToolAction::Pick(px, handle) => {
                    self.request_tool_pick(px, handle, ctx.pixels_per_point());
                }
                ToolAction::ShowPanel(title) => self.show_tab(Tab::Panel(title)),
                ToolAction::OpenDialog(mode) => self.loader.open_dialog(ctx, load_mode(mode)),
                ToolAction::SetEnvironment(image) => self.set_environment(image),
                ToolAction::RunFolderJob(job) => self.run_folder_job(ctx, job),
                ToolAction::Status(message) => self.status = message,
                ToolAction::Notify(notice, message) => self.notify(notice, message),
                ToolAction::SetTool(name) => self.set_tool_named(name.as_deref()),
                ToolAction::MoveCamera(camera_move) => self.move_camera(camera_move),
                ToolAction::CopyText(text) => ctx.copy_text(text),
                ToolAction::RunJob(job) => self.run_job(ctx, job),
                ToolAction::RunViewJob(job) => self.run_view_job(job),
            }
        }
        previews
    }

    /// Queues the viewport's drawing into its reserved slot, with this
    /// frame's previews.
    fn paint_viewport(&mut self, ctx: &egui::Context, previews: Previews, tint_selected: bool) {
        let Some(ViewportSlot {
            painter,
            slot,
            rect,
            render_rect,
        }) = self.viewport.slot.take()
        else {
            return;
        };
        let Previews {
            selection,
            transform: preview,
            layers: layer_previews,
            lattice,
        } = previews;
        let soft = preview.and_then(|_| self.soft_field());
        let Some(doc) = &self.document else {
            return;
        };
        let faces_selected = self.shared.face_counts.selected > 0;
        let moved = self
            .meshes
            .moved_faces(doc, preview, soft.as_ref(), faces_selected);
        // A layer being previewed with a different node tree (like hiding
        // a node in the outliner) shows that tree.
        let preview_scenes: Vec<_> = layer_previews
            .iter()
            .filter_map(|(i, l)| Some((*i, l.mesh_scene()?.clone())))
            .chain(moved)
            .collect();
        self.meshes
            .sync_previews(self.render_state.as_ref(), doc, &preview_scenes);
        let mut layers = edit::layer_params(doc, &layer_previews);
        let mut selection_transform = None;
        if let Some(delta) = preview {
            // (Soft selection moves splats near selected faces too.)
            if self.shared.counts.selected > 0 || soft.is_some() {
                selection_transform = Some(delta);
            } else if faces_selected {
                // Only the faces move (shown above).
            } else if let Some(active) = layers.get_mut(doc.active_layer()) {
                // Nothing selected: the whole active layer moves.
                active.model = delta * active.model;
            }
        }
        let (mesh_draws, placed) = self.meshes.draws(doc, &layers, &preview_scenes);
        let face_highlights = self.meshes.highlights(
            self.selecting.pending.as_ref(),
            doc,
            [tint_selected, self.shared.view_settings.tint_locked],
            masks_faces(self.render_state.as_ref()),
            &placed,
        );
        let shadow_region = self
            .environment
            .shadow_region
            .get(doc, || edit::scene_sphere(doc, None));
        let relight = lighting::relight(
            &self.shared.lighting,
            self.camera.up,
            self.environment
                .irradiance
                .get(self.shared.environment.as_deref()),
            shadow_region,
        );
        let extras = FrameExtras {
            selection,
            selection_preview: self
                .selecting
                .pending
                .as_ref()
                .filter(|p| p.tool.is_none() && p.handle.is_none())
                .map(|p| p.mode),
            paint_preview: self.selecting.pending.as_ref().and_then(|p| p.paint),
            hide_selection: !tint_selected,
            layers,
            selection_transform,
            selection_lattice: lattice.filter(|_| self.shared.counts.selected > 0),
            selection_soft: soft.filter(|_| selection_transform.is_some()),
            pick: self.picking.request.take(),
            depth_range: self.shown_depth_range(),
            mesh_draws,
            face_highlights,
            lighting: gw_render::Lighting {
                splat_shadow_region: shadow_region,
                ..self.viewport_lighting()
            },
            splat_exposure: self.shared.lighting.splat_exposure(),
            relight,
            histograms: self.readbacks.take_histograms(),
            values: self.readbacks.next_values(),
            splat_colors: self.shared.splat_colors.clone(),
            geometry: self.scene_painter.take(),
        };
        let shape = viewport::viewport_shape(
            ctx,
            rect,
            render_rect,
            &self.camera,
            &self.shared.view_settings,
            extras,
        );
        painter.set(slot, shape);
    }
}

impl MeshCaches {
    /// Forgets the document's meshes, for a new one.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The mesh layers with selected faces (or, with soft selection's
    /// field, those near the selection) as the transform `delta` being
    /// previewed moves them. Worked out again only when the move or the
    /// document changes.
    fn moved_faces(
        &mut self,
        doc: &Document,
        delta: Option<Mat4>,
        soft: Option<&Arc<SoftField>>,
        faces_selected: bool,
    ) -> Vec<(usize, MeshScene)> {
        match delta {
            Some(delta) if faces_selected || soft.is_some() => {
                let key = (
                    doc.revision(),
                    delta,
                    soft.map_or(0, |f| Arc::as_ptr(f) as usize),
                );
                if self.moved_faces.as_ref().is_none_or(|(k, _)| *k != key) {
                    let soft = soft.map(|f| f.as_ref());
                    let scenes = faces::preview_transformed_faces(doc, delta, soft);
                    self.moved_faces = Some((key, scenes));
                }
                self.moved_faces
                    .as_ref()
                    .map_or_else(Vec::new, |(_, scenes)| scenes.clone())
            }
            _ => {
                self.moved_faces = None;
                Vec::new()
            }
        }
    }

    /// Uploads the meshes the previews show that the document doesn't have
    /// (like the Outer Shell panel's tinted faces): again after edits, as
    /// syncing with the document alone drops them, and drops them after.
    fn sync_previews(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        doc: &Document,
        scenes: &[(usize, MeshScene)],
    ) {
        let ids: Vec<Id> = scenes
            .iter()
            .flat_map(|(_, s)| s.nodes.iter().filter_map(|n| n.mesh.as_ref()))
            .flat_map(|m| m.primitives.iter().map(|p| p.id))
            .collect();
        let had_previews = self
            .previews
            .as_ref()
            .is_some_and(|(_, ids)| !ids.is_empty());
        if ids.is_empty() && !had_previews {
            return;
        }
        let key = (doc.revision(), ids);
        if self.previews.as_ref() != Some(&key) {
            let subsets: Vec<FaceSubset> = self.drawn_faces.values().cloned().collect();
            edit::sync_meshes(render_state, doc, scenes.iter().map(|(_, s)| s), &subsets);
            self.previews = Some(key);
        }
    }

    /// `draw`, of the document's own scene of layer `layer`, as it's shown:
    /// naming the subset of its faces left to draw if some are hidden;
    /// `None` if all are.
    pub(super) fn shown_draw(&self, layer: usize, mut draw: MeshDraw) -> Option<MeshDraw> {
        let key = PlacedPrimitive {
            layer,
            node: draw.node,
            primitive: draw.primitive,
        };
        if let Some(drawn) = self.drawn_faces.get(&key) {
            if drawn.indices.is_empty() {
                return None;
            }
            draw.primitive = drawn.id;
        }
        Some(draw)
    }

    /// The mesh draws of the layers, placed as `layers` says, a preview's
    /// scene (in `previews`) instead of its layer's, and what each draw
    /// places if it's the document's (not a preview's). A primitive with
    /// hidden faces draws the rest, if any are left.
    fn draws(
        &self,
        doc: &Document,
        layers: &[LayerParams],
        previews: &[(usize, MeshScene)],
    ) -> (Vec<MeshDraw>, Vec<Option<PlacedPrimitive>>) {
        let mut mesh_draws = Vec::new();
        let mut placed = Vec::new();
        for (i, layer) in doc.layers().iter().enumerate() {
            let preview = previews.iter().find(|(index, _)| *index == i);
            let scene = preview.map_or_else(|| layer.mesh_scene(), |(_, scene)| Some(scene));
            let Some(scene) = scene else {
                continue;
            };
            let mut draws = Vec::new();
            gw_render::scene::collect_draws(scene, &layers[i], &mut draws);
            for draw in draws {
                if preview.is_some() {
                    mesh_draws.push(draw);
                    placed.push(None);
                    continue;
                }
                let key = PlacedPrimitive {
                    layer: i,
                    node: draw.node,
                    primitive: draw.primitive,
                };
                if let Some(draw) = self.shown_draw(i, draw) {
                    mesh_draws.push(draw);
                    placed.push(Some(key));
                }
            }
        }
        (mesh_draws, placed)
    }

    /// The faces to highlight on the draws placing `placed` (see
    /// [`shown_faces`] for `show` and `masks`).
    fn highlights(
        &mut self,
        pending: Option<&PendingSelection>,
        doc: &Document,
        show: [bool; 2],
        masks: bool,
        placed: &[Option<PlacedPrimitive>],
    ) -> Vec<FaceHighlight> {
        let shown = shown_faces(pending, doc, &mut self.highlights, show, masks);
        placed
            .iter()
            .enumerate()
            .flat_map(|(draw, key)| {
                let key = key.as_ref();
                let faces = key.and_then(|k| shown.get(k));
                faces.into_iter().flatten().map(move |f| FaceHighlight {
                    draw,
                    primitive: key.map_or(Id(0), |k| k.primitive),
                    locked: f.locked,
                    faces: f.faces.clone(),
                    key: f.key,
                })
            })
            .collect()
    }
}

/// What the loader does with the file a plugin's dialog opens.
fn load_mode(mode: OpenMode) -> LoadMode {
    match mode {
        OpenMode::Open => LoadMode::Open,
        OpenMode::Import => LoadMode::Import,
        OpenMode::Environment => LoadMode::Environment,
    }
}
