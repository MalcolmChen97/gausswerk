//! The end of each frame: what tools, panels and menu items asked for this
//! frame ([`ToolAction`]s) is done, then the viewport's paint is queued with
//! everything the renderer needs: the selection step, previews, mesh draws
//! and face highlights (`meshes.rs`), lighting and the GPU requests going out
//! with it.

use std::sync::Arc;

use eframe::egui;
use glam::Mat4;
use gw_core::lattice::Lattice;
use gw_core::{Layer, SelectionShape};
use gw_plugin_api::{
    ActiveObject, Answer, Asker, OpenMode, Request, RequestId, SelectionStep, ToolAction,
};
use gw_render::SelectionRequest;

use super::selecting::masks_faces;
use super::viewport_area::ViewportSlot;
use super::{GausswerkApp, framing, gpu_sync};
use crate::lighting;
use crate::loader::LoadMode;
use crate::viewport::{self, FrameExtras};
mod meshes;
use self::meshes::ShownParts;
pub(super) use self::meshes::{DrawnParts, MeshCaches};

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
        let mut layers = gpu_sync::layer_params(doc, &layer_previews);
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
            .get(doc, || framing::scene_sphere(doc, None));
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
            // A live stroke's tool paints the splats itself: drawn painted
            // again, they'd show the paint twice. (Its faces keep the preview.)
            paint_preview: (self.selecting.pending.as_ref())
                .filter(|p| p.merge.is_none())
                .and_then(|p| p.paint),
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
            .get(doc, || framing::scene_sphere(doc, None));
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

/// What the loader does with the file a plugin's dialog opens.
fn load_mode(mode: OpenMode) -> LoadMode {
    match mode {
        OpenMode::Open => LoadMode::Open,
        OpenMode::Import => LoadMode::Import,
        OpenMode::Environment => LoadMode::Environment,
    }
}
