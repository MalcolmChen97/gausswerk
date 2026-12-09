//! The end of each frame: what tools, panels and menu items asked for this
//! frame ([`ToolAction`]s) is done, then the viewport's paint is queued with
//! everything the renderer needs: the selection step, previews, mesh draws
//! and face highlights, lighting and the GPU requests going out with it.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::{egui, egui_wgpu};
use glam::Mat4;
use gw_core::faces::{FaceFlag, FaceMove, PlacedPrimitive, PreviewParts};
use gw_core::lattice::Lattice;
use gw_core::mesh::{Id, Mesh, MeshScene, Primitive};
use gw_core::soft::SoftField;
use gw_core::{Document, Layer, SelectionShape};
use gw_plugin_api::{
    ActiveObject, Answer, Asker, OpenMode, Request, RequestId, SelectionStep, ToolAction,
};
use gw_render::{
    FaceHighlight, FaceSubset, HighlightFaces, LayerParams, MeshDraw, SelectionRequest,
};

use super::selecting::{PendingSelection, highlight_faces, masks_faces, shown_faces};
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
    /// The move of the selected faces a transform preview tries, and the
    /// document revision and soft field (by address) it's for.
    pub(super) face_move: Option<((u64, usize), FaceMove)>,
    /// The faces as the transform being previewed moves them, and the
    /// transform.
    pub(super) moved_faces: Option<(Mat4, Arc<DrawnParts>)>,
    /// The flagged faces of parts drawn while an edit is previewed, by the
    /// part's id and the flag's `FaceBits::id`: an id for them and the
    /// faces, to highlight them.
    /// (`None`: the part shows none of them.)
    pub(super) part_highlights: HashMap<(Id, Id), Option<(Id, HighlightFaces)>>,
}

/// Placed primitives drawn in parts while an edit is previewed
/// ([`PreviewParts`]): what their draws name, their kept and moved
/// triangles as subsets of their primitives (sharing their vertices on the
/// GPU), and their patches in a scene of their own, to upload them.
pub(super) struct DrawnParts {
    draws: HashMap<PlacedPrimitive, Vec<PartDraw>>,
    subsets: Vec<FaceSubset>,
    patches: MeshScene,
}

/// A part of a placed primitive (see [`PreviewParts`]), as it's drawn.
struct PartDraw {
    /// What its draw names: a subset of the primitive, or a patch.
    id: Id,
    /// Moved by the previewed transform.
    moved: bool,
    faces: PartFaces,
}

/// Which of a primitive's triangles a part shows, for highlighting those
/// flagged with the part's own vertices: a highlight lands on the faces
/// drawn only if it draws the very vertices they were drawn with.
enum PartFaces {
    /// Some of the primitive's own, a bit each ([`gw_core::faces::Triangles::faces`]).
    Subset(Arc<[u32]>),
    /// A patch's: for each of its triangles, the primitive's it is.
    Patch(Vec<u32>),
}

impl DrawnParts {
    pub(super) fn new(parts: Vec<PreviewParts>) -> Self {
        let mut draws = HashMap::new();
        let mut subsets = Vec::new();
        let mut patches = Vec::new();
        for p in parts {
            let primitive = p.key.primitive;
            let mut part_draws = Vec::new();
            for (t, moved) in [(p.kept, false), (p.moved, true)] {
                let Some(t) = t else {
                    continue;
                };
                subsets.push(FaceSubset {
                    id: t.id,
                    primitive,
                    indices: t.indices,
                });
                part_draws.push(PartDraw {
                    id: t.id,
                    moved,
                    faces: PartFaces::Subset(t.faces),
                });
            }
            if let Some(patch) = p.patch {
                part_draws.push(PartDraw {
                    id: patch.id,
                    moved: false,
                    faces: PartFaces::Patch(p.patch_faces),
                });
                patches.push(patch);
            }
            draws.insert(p.key, part_draws);
        }
        Self {
            draws,
            subsets,
            patches: MeshScene::single(Mesh::new("preview", patches)),
        }
    }

    /// The patch named `id`.
    fn patch(&self, id: Id) -> Option<&Primitive> {
        let mesh = self.patches.nodes.first()?.mesh.as_ref()?;
        mesh.primitives.iter().find(|p| p.id == id)
    }
}

/// Parts drawn this frame, and the transform their moved triangles take.
struct ShownParts {
    parts: Arc<DrawnParts>,
    delta: Mat4,
}

/// The document's faces a draw shows where they are, for highlighting them.
#[derive(Clone, Copy)]
enum DrawnFaces {
    /// A placed primitive's (those not hidden).
    Whole(PlacedPrimitive),
    /// Part `part` of the placed primitive `key` in `parts[shown]`.
    Part {
        key: PlacedPrimitive,
        shown: usize,
        part: usize,
    },
}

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
                .tool
                .active
                .is_none_or(|i| self.registry.tools_mut()[i].shows_selection());
        let mut previews = self.apply_actions(ctx);
        self.sync_gpu();
        self.sync_environment();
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
        let before = self.drawn_state();
        // Shown while a section asks for it each frame.
        self.shared.lighting_preview = None;
        for action in std::mem::take(&mut self.frame_actions) {
            match action {
                ToolAction::Edit(named) => {
                    if self.tool_can_edit() {
                        self.apply_edit(named);
                    } else {
                        self.refused_edit();
                    }
                }
                ToolAction::Select(step) => {
                    if let Some(step) = self.select_step(ctx, step, &tool_name, None) {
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
                ToolAction::SetActiveLayer(layer) => {
                    self.set_active_layer(layer);
                }
                ToolAction::SetActiveObject(object) => self.set_active_object(object),
                ToolAction::PreviewLayer { index, layer } => previews.layers.push((index, layer)),
                ToolAction::PreviewLattice(lattice) => previews.lattice = Some(lattice),
                ToolAction::PreviewLighting(lighting) => {
                    self.shared.lighting_preview = Some(lighting);
                }
                ToolAction::SetLocalAxes(axes) => self.set_local_axes(axes),
                ToolAction::BakeMesh(request, finish, handle) => {
                    self.bake_mesh(ctx, &request, finish, handle)
                }
                ToolAction::BakeLight(request, handle) => self.bake_light(&request, handle),
                ToolAction::RequestHistograms(request) => self.readbacks.ask_histograms(request),
                ToolAction::Ask { asker, id, request } => {
                    if let Some(step) = self.ask(ctx, asker, id, request, &tool_name) {
                        previews.selection = Some(step);
                    }
                }
                ToolAction::SetSplatColors { colors, by } => {
                    self.shared.splat_colors_panel = match by {
                        Some(Asker::Panel(i)) if colors.is_some() => Some(i),
                        _ => None,
                    };
                    self.shared.splat_colors = colors;
                }
                ToolAction::ShowPanel(title) => self.show_panel(&title),
                ToolAction::OpenDialog(mode) => self.loader.open_dialog(ctx, load_mode(mode)),
                ToolAction::RunFolderJob(job) => self.run_folder_job(ctx, job),
                ToolAction::Say(message) => self.say(message),
                ToolAction::Notify(notice, message) => self.notify(notice, message),
                ToolAction::SetTool(name) => self.set_tool_named(name.as_deref()),
                ToolAction::MoveCamera(camera_move) => self.move_camera(camera_move),
                ToolAction::CopyText(text) => ctx.copy_text(text),
                ToolAction::RunJob(job) => self.run_job(ctx, job),
                ToolAction::RunViewJob(job) => self.run_view_job(job),
            }
        }
        self.drop_closed_panels_colors();
        // This pass drew the document and the active object as they were
        // before these actions: shown, a handle let go would jump back to
        // where its drag started for a frame. The next pass draws them as
        // they are now.
        if self.drawn_state() != before {
            ctx.request_discard("an action changed the document");
        }
        previews
    }

    /// What a pass draws from, past the selection: when it changes, what
    /// the pass drew is out of date.
    fn drawn_state(&self) -> (Option<u64>, Option<ActiveObject>) {
        let revision = self.document.as_ref().map(|doc| doc.revision());
        (revision, self.shared.active_object)
    }

    /// Starts the work a tool or panel asked for (see
    /// [`gw_plugin_api::EditorContext::ask`]), whose answer goes to it once
    /// it's done. Returns a filter's step for the GPU.
    fn ask(
        &mut self,
        ctx: &egui::Context,
        asker: Asker,
        id: RequestId,
        request: Request,
        tool_name: &Option<String>,
    ) -> Option<SelectionRequest> {
        match request {
            Request::Pick { at } => {
                self.request_tool_pick(at, (asker, id), ctx.pixels_per_point());
                None
            }
            Request::Hits(filter) => {
                // Filters pick splats wherever they are: whole Gaussian and
                // depth don't matter.
                let step = SelectionStep::new(SelectionShape::Shader(Arc::new(filter)));
                self.select_step(ctx, step, tool_name, Some((asker, id)))
            }
            Request::Values(shader) => {
                let replaced = self.readbacks.ask_values(shader, asker, id);
                if let Some((asker, id)) = replaced {
                    let replaced = Err("Replaced by a newer request.".into());
                    self.answer(asker, id, Answer::Values(replaced));
                }
                None
            }
            Request::JobEnded(handle) => {
                self.jobs.waiting.push((handle, asker, id));
                None
            }
            Request::SaveFile {
                name,
                description,
                extension,
            } => {
                let file = self.file_target(&name, (&description, &extension));
                self.answer(asker, id, Answer::SaveFile(file));
                None
            }
        }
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
        let mut parts = Vec::new();
        let moved = self
            .meshes
            .moved_faces(doc, preview, soft.as_ref(), faces_selected);
        if let (Some(moved), Some(delta)) = (moved, preview) {
            parts.push(ShownParts {
                parts: moved,
                delta,
            });
        }
        let pending = self.selecting.pending.as_ref();
        if let Some(painted) = pending.and_then(|p| p.painted_faces.clone()) {
            parts.push(ShownParts {
                parts: painted,
                delta: Mat4::IDENTITY,
            });
        }
        // A layer being previewed with a different node tree (like hiding
        // a node in the outliner) shows that tree.
        let preview_scenes: Vec<_> = layer_previews
            .iter()
            .filter_map(|(i, l)| Some((*i, l.mesh_scene()?.clone())))
            .collect();
        self.meshes
            .sync_previews(self.render_state.as_ref(), doc, &preview_scenes, &parts);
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
        let (mesh_draws, placed) = self.meshes.draws(doc, &layers, &preview_scenes, &parts);
        let face_highlights = self.meshes.highlights(
            self.selecting.pending.as_ref(),
            doc,
            [tint_selected, self.shared.view_settings.tint_locked],
            masks_faces(self.render_state.as_ref()),
            &placed,
            &parts,
        );
        let shadow_region = self
            .environment
            .shadow_region
            .get(doc, || edit::scene_sphere(doc, None));
        let settings = self.lighting().clone();
        let environment = self.scene_environment().cloned();
        let relight = lighting::relight(
            &settings,
            self.camera.up,
            self.environment.irradiance.get(environment.as_deref()),
            shadow_region,
        );
        let extras = FrameExtras {
            selection,
            selection_preview: self
                .selecting
                .pending
                .as_ref()
                .filter(|p| p.tool.is_none() && p.answer_to.is_none())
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
            splat_exposure: settings.splat_exposure(),
            relight,
            histograms: self.readbacks.take_histograms().map(|request| {
                let layer = self.document.as_ref().map(|d| d.active_layer());
                (request, layer.and_then(|l| u16::try_from(l).ok()))
            }),
            values: self.readbacks.next_values(),
            splat_colors: self.shared.splat_colors.clone(),
            geometry: self.viewport.scene_painter.take(),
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

impl GausswerkApp {
    /// Where a plugin's file goes ([`Request::SaveFile`]): natively where
    /// the user picks (`None` if they cancel), on the web a download.
    fn file_target(
        &mut self,
        name: &str,
        filter: (&str, &str),
    ) -> Option<gw_plugin_api::FileTarget> {
        #[cfg(not(target_arch = "wasm32"))]
        return (self.pickers.save)(name, filter).map(crate::loader::disk_file);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = filter;
            Some(self.loader.download_file(name))
        }
    }

    /// How a view job of the scene as shown
    /// ([`gw_plugin_api::ViewOutput::Shown`]) draws it: lit and exposed as
    /// the viewport draws it now, with the meshes, but without previews,
    /// the selection's tint, picks, plugins' geometry or the grid, and the
    /// background left out if `transparent`; the request's layers, Mip
    /// filter and SH degree (`super::jobs::view_frame`). The cameras are
    /// set per view. The layers and meshes are the viewport's own (when no
    /// preview shows), so the contact shadows and sky light worked out for
    /// it hold for the views too.
    pub(super) fn shown_frames(
        &mut self,
        request: &gw_plugin_api::ViewRequest,
        transparent: bool,
    ) -> (gw_render::FrameParams, gw_render::SceneFrame) {
        let Some(doc) = &self.document else {
            let frame = gw_render::FrameParams::still(Vec::new(), 0, false, false);
            let scene = gw_render::SceneFrame {
                view: Mat4::IDENTITY,
                proj: Mat4::IDENTITY,
                viewport_px: [1.0; 2],
                draws: Vec::new(),
                lighting: gw_render::Lighting::default(),
                pick: None,
                highlights: Vec::new(),
                depth_range: None,
                geometry: Default::default(),
            };
            return (frame, scene);
        };
        let mut frame = super::jobs::view_frame(doc, request);
        let (draws, _) = self.meshes.draws(doc, &frame.layers, &[], &[]);
        let shadow_region = self
            .environment
            .shadow_region
            .get(doc, || edit::scene_sphere(doc, None));
        let settings = self.lighting().clone();
        let environment = self.scene_environment().cloned();
        frame.relight = lighting::relight(
            &settings,
            self.camera.up,
            self.environment.irradiance.get(environment.as_deref()),
            shadow_region,
        );
        frame.exposure = settings.splat_exposure();
        let mut lighting = gw_render::Lighting {
            splat_shadow_region: shadow_region,
            ..self.viewport_lighting()
        };
        if transparent {
            lighting.background = gw_render::Background::None;
        }
        let scene = gw_render::SceneFrame {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            draws,
            lighting,
            pick: None,
            highlights: Vec::new(),
            depth_range: None,
            geometry: Default::default(),
        };
        frame.mesh_occlusion = scene.is_active();
        (frame, scene)
    }
}

impl MeshCaches {
    /// Forgets the document's meshes, for a new one.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The selected faces (or, with soft selection's field, those near the
    /// selection) as the transform `delta` being previewed moves them. What
    /// the move leaves and takes along whole is worked out again only when
    /// the document or the field changes, the rest when the move does.
    fn moved_faces(
        &mut self,
        doc: &Document,
        delta: Option<Mat4>,
        soft: Option<&Arc<SoftField>>,
        faces_selected: bool,
    ) -> Option<Arc<DrawnParts>> {
        let Some(delta) = delta.filter(|_| faces_selected || soft.is_some()) else {
            self.face_move = None;
            self.moved_faces = None;
            return None;
        };
        let key = (doc.revision(), soft.map_or(0, |f| Arc::as_ptr(f) as usize));
        if self.face_move.as_ref().is_none_or(|(k, _)| *k != key) {
            self.face_move = Some((key, FaceMove::new(doc, soft.cloned())));
            self.moved_faces = None;
        }
        let (_, face_move) = self.face_move.as_ref()?;
        if self.moved_faces.as_ref().is_none_or(|(d, _)| *d != delta) {
            let parts = DrawnParts::new(face_move.parts(delta));
            self.moved_faces = Some((delta, Arc::new(parts)));
        }
        self.moved_faces.as_ref().map(|(_, parts)| parts.clone())
    }

    /// Uploads the meshes and parts the previews show that the document
    /// doesn't have (like the Outer Shell panel's tinted faces): again after
    /// edits, as syncing with the document alone drops them, and drops them
    /// after.
    fn sync_previews(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        doc: &Document,
        scenes: &[(usize, MeshScene)],
        parts: &[ShownParts],
    ) {
        let scenes: Vec<&MeshScene> = scenes
            .iter()
            .map(|(_, s)| s)
            .chain(parts.iter().map(|p| &p.parts.patches))
            .collect();
        let part_subsets = || parts.iter().flat_map(|p| p.parts.subsets.iter());
        let ids: Vec<Id> = scenes
            .iter()
            .flat_map(|s| s.nodes.iter().filter_map(|n| n.mesh.as_ref()))
            .flat_map(|m| m.primitives.iter().map(|p| p.id))
            .chain(part_subsets().map(|s| s.id))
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
            let subsets: Vec<FaceSubset> = self
                .drawn_faces
                .values()
                .chain(part_subsets())
                .cloned()
                .collect();
            edit::sync_meshes(render_state, doc, scenes.into_iter(), &subsets);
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
    /// scene (in `previews`) instead of its layer's, a primitive in `parts`
    /// as its parts, and which of the document's faces each draw shows, if
    /// it shows them (to highlight them). A primitive with hidden faces
    /// draws the rest, if any are left.
    fn draws(
        &self,
        doc: &Document,
        layers: &[LayerParams],
        previews: &[(usize, MeshScene)],
        parts: &[ShownParts],
    ) -> (Vec<MeshDraw>, Vec<Option<DrawnFaces>>) {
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
                let shown = parts
                    .iter()
                    .enumerate()
                    .find_map(|(s, p)| Some((s, p, p.parts.draws.get(&key)?)));
                if let Some((shown, p, part_draws)) = shown {
                    for (part, d) in part_draws.iter().enumerate() {
                        let model = if d.moved {
                            p.delta * draw.model
                        } else {
                            draw.model
                        };
                        mesh_draws.push(MeshDraw {
                            primitive: d.id,
                            model,
                            ..draw
                        });
                        placed.push(Some(DrawnFaces::Part { key, shown, part }));
                    }
                    continue;
                }
                if let Some(draw) = self.shown_draw(i, draw) {
                    mesh_draws.push(draw);
                    placed.push(Some(DrawnFaces::Whole(key)));
                }
            }
        }
        (mesh_draws, placed)
    }

    /// The faces to highlight on the draws showing `placed` (see
    /// [`shown_faces`] for `show` and `masks`), `parts` those drawn in
    /// parts.
    fn highlights(
        &mut self,
        pending: Option<&PendingSelection>,
        doc: &Document,
        show: [bool; 2],
        masks: bool,
        placed: &[Option<DrawnFaces>],
        parts: &[ShownParts],
    ) -> Vec<FaceHighlight> {
        let shown = shown_faces(pending, doc, &mut self.highlights, show, masks);
        let mut out = Vec::new();
        let mut used = Vec::new();
        for (draw, faces) in placed.iter().enumerate() {
            match faces {
                Some(DrawnFaces::Whole(key)) => {
                    let faces = shown.get(key).into_iter().flatten();
                    out.extend(faces.map(|f| FaceHighlight {
                        draw,
                        primitive: key.primitive,
                        locked: f.locked,
                        faces: f.faces.clone(),
                        key: f.key,
                    }));
                }
                Some(DrawnFaces::Part { key, shown, part }) => {
                    let part = &parts[*shown].parts.draws[key][*part];
                    let primitive = match part.faces {
                        PartFaces::Subset(_) => key.primitive,
                        PartFaces::Patch(_) => part.id,
                    };
                    for (locked, faces) in
                        self.part_faces(doc, show, masks, key, &parts[*shown].parts, part)
                    {
                        used.push((part.id, faces.0));
                        out.push(FaceHighlight {
                            draw,
                            primitive,
                            locked,
                            faces: faces.2,
                            key: faces.1,
                        });
                    }
                }
                None => {}
            }
        }
        self.part_highlights.retain(|k, _| used.contains(k));
        out
    }

    /// The flagged faces `part` of placed primitive `key` shows, as
    /// [`shown_faces`] picks them: whether they're the locked ones, and
    /// the `FaceBits::id`, an id and the faces in the numbering of the
    /// part's own draw.
    fn part_faces(
        &mut self,
        doc: &Document,
        [selected, locked]: [bool; 2],
        masks: bool,
        key: &PlacedPrimitive,
        parts: &DrawnParts,
        part: &PartDraw,
    ) -> Vec<(bool, (Id, Id, HighlightFaces))> {
        let flags = [(FaceFlag::Selected, selected), (FaceFlag::Locked, locked)];
        let mut out = Vec::new();
        for (flag, show) in flags {
            let Some(bits) = doc.faces().get(flag).get(key).filter(|_| show) else {
                continue;
            };
            let cached = self
                .part_highlights
                .entry((part.id, bits.id))
                .or_insert_with(|| {
                    let faces = part_highlight(doc, key, parts, part, &bits.words, masks);
                    faces.map(|f| (Id::new(), f))
                });
            if let Some((id, faces)) = cached {
                out.push((flag == FaceFlag::Locked, (bits.id, *id, faces.clone())));
            }
        }
        out
    }
}

/// The faces `words` marks (a bit per triangle of placed primitive `key`)
/// that `part` shows, in its own draw's numbering; `None` if none are.
fn part_highlight(
    doc: &Document,
    key: &PlacedPrimitive,
    parts: &DrawnParts,
    part: &PartDraw,
    words: &[u32],
    masks: bool,
) -> Option<HighlightFaces> {
    let marked = |t: usize| words.get(t / 32).is_some_and(|w| w >> (t % 32) & 1 != 0);
    let (primitive, words): (&Primitive, Vec<u32>) = match &part.faces {
        PartFaces::Subset(of) => {
            let placed = doc.placed_primitives();
            let p = placed.iter().find(|p| p.key == *key)?.primitive;
            let words = words.iter().zip(of.iter()).map(|(w, o)| w & o).collect();
            // (`placed` borrows the document, which outlives it.)
            (p, words)
        }
        PartFaces::Patch(faces) => {
            let mut out = vec![0u32; faces.len().div_ceil(32)];
            for (j, _) in faces
                .iter()
                .enumerate()
                .filter(|(_, t)| marked(**t as usize))
            {
                out[j / 32] |= 1 << (j % 32);
            }
            (parts.patch(part.id)?, out)
        }
    };
    words
        .iter()
        .any(|&w| w != 0)
        .then(|| highlight_faces(primitive, &words, masks))
}

/// What the loader does with the file a plugin's dialog opens.
fn load_mode(mode: OpenMode) -> LoadMode {
    match mode {
        OpenMode::Open => LoadMode::Open,
        OpenMode::Import => LoadMode::Import,
        OpenMode::Environment => LoadMode::Environment,
    }
}
