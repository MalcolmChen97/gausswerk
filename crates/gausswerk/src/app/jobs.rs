//! Runs background jobs (see `gw_plugin_api::Job`): CPU work on a worker
//! thread, and mesh bakes as GPU batches sent and read back frame by frame.
//! The app polls the running job once a frame. One job runs at a time, and
//! the document isn't edited meanwhile (`GausswerkApp::can_edit`).

use eframe::{egui, egui_wgpu};
use gw_core::bake::Placement;
use gw_core::capture::depth::{self, ViewMap, ViewMaps, ViewRender};
use gw_core::capture::{CaptureRef, Pose};
use gw_core::{AddLayer, Batch, Command, Document, Layer, SetLayer};
use gw_io::capture::{PriorKinds, PriorsDropped};
use gw_plugin_api::{
    BakeRequest, FolderJob, FollowUp, Job, JobError, JobHandle, JobOutcome, JobOutput, MapSize,
    ViewJob, ViewPick, ViewWork,
};
use gw_plugin_kit::widgets::format_count;
use gw_render::view_depth::ViewDepthRender;
use gw_render::{BakeJob, BakeSettings, FrameParams, Lighting, MeshDraw};

use super::edit::layer_params;
use crate::viewport::ViewportResources;

/// Work running away from the UI thread: on a worker thread (`crate::threads`),
/// or in the single-threaded web build on the UI thread one poll after it
/// was started, so the frame in between shows that it's running.
pub struct Background<T> {
    /// The result, or `None` if the work crashed.
    #[cfg(threads)]
    rx: std::sync::mpsc::Receiver<Option<T>>,
    #[cfg(not(threads))]
    work: Option<Box<dyn FnOnce() -> T>>,
    #[cfg(not(threads))]
    deferred: bool,
}

impl<T: Send + 'static> Background<T> {
    /// Starts `work`. With threads, it wakes the UI up when it's done.
    pub fn spawn(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Self {
        #[cfg(threads)]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let crash = tx.clone();
            crate::threads::spawn(
                ctx,
                move || {
                    let _ = tx.send(Some(work()));
                },
                move || {
                    let _ = crash.send(None);
                },
            );
            Self { rx }
        }
        #[cfg(not(threads))]
        {
            ctx.request_repaint();
            Self {
                work: Some(Box::new(work)),
                deferred: true,
            }
        }
    }

    /// The result, once there is one; `Err` if the work crashed.
    pub fn poll(&mut self) -> Option<Result<T, String>> {
        #[cfg(threads)]
        {
            use std::sync::mpsc::TryRecvError;
            match self.rx.try_recv() {
                Ok(Some(result)) => Some(Ok(result)),
                Err(TryRecvError::Empty) => None,
                Ok(None) | Err(TryRecvError::Disconnected) => Some(Err("The job crashed.".into())),
            }
        }
        #[cfg(not(threads))]
        {
            if std::mem::take(&mut self.deferred) {
                return None;
            }
            let work = self.work.take()?;
            Some(Ok(work()))
        }
    }
}

/// What a running job is doing.
enum Task {
    Work(Background<Result<JobOutput, JobError>>),
    Bake(Box<BakeTask>),
    Views(Box<ViewTask>),
}

struct Running {
    name: String,
    handle: JobHandle,
    task: Task,
}

/// The background job, if one is running.
#[derive(Default)]
pub struct Jobs {
    running: Option<Running>,
}

/// A finished job's edit, what to do after it, and the message about it.
pub struct Finished {
    pub command: Option<Box<dyn Command>>,
    pub follow_up: Option<FollowUp>,
    pub message: String,
    /// Whether it was done, failed or was cancelled.
    pub notice: super::toasts::Notice,
}

impl Jobs {
    /// The running job's name and handle.
    pub fn running(&self) -> Option<(&str, &JobHandle)> {
        self.running.as_ref().map(|r| (r.name.as_str(), &r.handle))
    }

    /// Starts `job`, unless one is running already (then `job` fails).
    pub fn start(&mut self, ctx: &egui::Context, job: Job) {
        if self.refuse(&job.handle) {
            return;
        }
        let progress = job.handle.progress().clone();
        let work = job.work;
        // `move` hands `work` and `progress` over to the closure, which
        // owns them from then on (it may run on another thread).
        let task = Background::spawn(ctx, move || work(&progress));
        self.running = Some(Running {
            name: job.name,
            handle: job.handle,
            task: Task::Work(task),
        });
    }

    /// Starts a [`FolderJob`] on the folder picked (`None`: none was, and
    /// it ends cancelled).
    pub fn start_folder(
        &mut self,
        ctx: &egui::Context,
        job: FolderJob,
        folder: Option<std::path::PathBuf>,
    ) {
        let FolderJob {
            name, handle, work, ..
        } = job;
        let Some(folder) = folder else {
            handle.finish(JobOutcome::Cancelled);
            return;
        };
        let work = Box::new(move |progress: &gw_core::progress::Progress| work(folder, progress));
        self.start(ctx, Job { name, handle, work });
    }

    /// Starts baking mesh layer `request.layer` of `doc`: placing the samples
    /// in the background, then shading them on the GPU batch by batch.
    pub fn start_bake(
        &mut self,
        ctx: &egui::Context,
        doc: &Document,
        request: &BakeRequest,
        lighting: Lighting,
        handle: JobHandle,
    ) {
        if self.refuse(&handle) {
            return;
        }
        match BakeTask::new(ctx, doc, request, lighting) {
            Ok(task) => {
                self.running = Some(Running {
                    name: "Convert to Splats".into(),
                    handle,
                    task: Task::Bake(Box::new(task)),
                })
            }
            Err(e) => handle.finish(JobOutcome::Failed(e)),
        }
    }

    /// Starts `job`: its views rendered as `frame` draws the splats (a few
    /// a frame), then its work in the background.
    pub fn start_views(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        doc: &Document,
        job: ViewJob,
        frame: FrameParams,
    ) {
        if self.refuse(&job.handle) {
            return;
        }
        let (name, handle) = (job.name.clone(), job.handle.clone());
        match ViewTask::new(render_state, doc, job, frame) {
            Ok(task) => {
                self.running = Some(Running {
                    name,
                    handle,
                    task: Task::Views(Box::new(task)),
                })
            }
            Err(e) => handle.finish(JobOutcome::Failed(e)),
        }
    }

    /// Fails `handle` if a job is running already.
    fn refuse(&self, handle: &JobHandle) -> bool {
        let Some((name, _)) = self.running() else {
            return false;
        };
        handle.finish(JobOutcome::Failed(format!("Wait for {name} to finish.")));
        true
    }

    /// Asks the running job to stop; it's dropped at the next poll.
    pub fn cancel(&self) {
        if let Some((_, handle)) = self.running() {
            handle.cancel();
        }
    }

    /// Advances the running job. Returns its edit and message once it has
    /// ended (the message only, if it failed or was cancelled).
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
    ) -> Option<Finished> {
        let running = self.running.as_mut()?;
        let cancelled = running.handle.progress().is_cancelled();
        let result = if cancelled {
            // A worker thread stops at its next check; its result is dropped.
            Err(JobError::Cancelled)
        } else {
            let result = match &mut running.task {
                Task::Work(work) => work
                    .poll()
                    .map(|r| r.unwrap_or_else(|e| Err(JobError::Failed(e)))),
                Task::Bake(bake) => bake.poll(render_state, &running.handle),
                Task::Views(views) => views.poll(ctx, render_state, &running.handle),
            };
            let Some(result) = result else {
                // Show the progress moving; the GPU needs polling anyway.
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return None;
            };
            result
        };
        let running = self.running.take()?;
        let (outcome, finished) = match result {
            Ok(output) => (
                JobOutcome::Done(output.message.clone()),
                Finished {
                    command: output.command,
                    follow_up: output.follow_up,
                    message: output.message,
                    notice: super::toasts::Notice::Done,
                },
            ),
            Err(JobError::Failed(message)) => (
                JobOutcome::Failed(message.clone()),
                Finished {
                    command: None,
                    follow_up: None,
                    message,
                    notice: super::toasts::Notice::Error,
                },
            ),
            Err(JobError::Cancelled) => (
                JobOutcome::Cancelled,
                Finished {
                    command: None,
                    follow_up: None,
                    message: format!("{} cancelled.", running.name),
                    notice: super::toasts::Notice::Info,
                },
            ),
        };
        running.handle.finish(outcome);
        Some(finished)
    }
}

/// Where a bake is.
enum BakePhase {
    /// Placing samples on the mesh, on the CPU.
    Placing(Background<Placement>),
    /// Shading them on the GPU.
    Baking(Box<BakeJob>),
}

/// A mesh layer being baked into splats, with what's needed to start the GPU
/// part and to build the edit at the end, taken from the document up front.
struct BakeTask {
    phase: BakePhase,
    /// The mesh layer and its index.
    layer: Layer,
    index: usize,
    params: gw_render::LayerParams,
    casters: Vec<MeshDraw>,
    lighting: Lighting,
    settings: BakeSettings,
}

/// The share of a bake's progress that placing samples counts for.
const PLACING: f32 = 0.1;

impl BakeTask {
    fn new(
        ctx: &egui::Context,
        doc: &Document,
        request: &BakeRequest,
        lighting: Lighting,
    ) -> Result<Self, String> {
        let layer = doc
            .layers()
            .get(request.layer)
            .filter(|l| !l.removed)
            .ok_or("That layer is gone.")?;
        let scene = layer
            .mesh_scene()
            .ok_or("Only mesh layers can be baked.")?
            .clone();
        let mut all = layer_params(doc, &[]);
        // The baked layer casts shadows on itself even while it's hidden.
        all[request.layer].visible = true;
        let mut casters = Vec::new();
        for (l, p) in doc.layers().iter().zip(&all) {
            if let Some(s) = l.mesh_scene() {
                gw_render::scene::collect_draws(s, p, &mut casters);
            }
        }
        let params = all[request.layer].clone();
        let spacing = request.spacing;
        let model = params.model;
        // Cloning a scene only clones `Arc`s to its meshes, so it's cheap.
        let placing = Background::spawn(ctx, move || gw_core::bake::place(&scene, model, spacing));
        Ok(Self {
            phase: BakePhase::Placing(placing),
            layer: layer.clone(),
            index: request.layer,
            params,
            casters,
            lighting,
            settings: BakeSettings {
                min_roughness: request.min_roughness,
                sky_occlusion: request.sky_occlusion,
                sun_size: request.sun_size,
                style: request.style,
            },
        })
    }

    fn poll(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Option<Result<JobOutput, JobError>> {
        let result = self.advance(render_state, handle);
        // `transpose` turns Result<Option<_>> into Option<Result<_>>.
        result.transpose().map(|r| r.map_err(JobError::Failed))
    }

    fn advance(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Result<Option<JobOutput>, String> {
        let rs = render_state.ok_or("Baking needs the GPU renderer.")?;
        let mut renderer = rs.renderer.write();
        let res = renderer
            .callback_resources
            .get_mut::<ViewportResources>()
            .ok_or("The viewport isn't set up yet.")?;
        let scene = &mut res.scene;
        match &mut self.phase {
            BakePhase::Placing(placing) => {
                let Some(placement) = placing.poll() else {
                    return Ok(None);
                };
                let placement = placement?;
                if placement.samples.is_empty() {
                    return Err("Nothing to bake: the layer shows no surfaces.".into());
                }
                let _ = handle.progress().set(PLACING);
                let job = scene.start_bake(
                    &rs.device,
                    &rs.queue,
                    placement,
                    &self.params,
                    &self.casters,
                    &self.lighting,
                    &self.settings,
                );
                self.phase = BakePhase::Baking(Box::new(job));
                Ok(None)
            }
            BakePhase::Baking(job) => {
                let Some(cloud) = job.step(&rs.device, &rs.queue, scene)? else {
                    let _ = handle.progress().span(PLACING, 1.0).set(job.fraction());
                    return Ok(None);
                };
                if cloud.is_empty() {
                    return Err("The bake made no splats (are the materials cut out?).".into());
                }
                Ok(Some(self.output(cloud)))
            }
        }
    }

    /// The edit: a new splat layer, the mesh layer hidden.
    fn output(&self, cloud: gw_core::SplatCloud) -> JobOutput {
        let layer = &self.layer;
        let message = format!(
            "Baked “{}” into {} splats.",
            layer.name,
            format_count(cloud.len())
        );
        let mut hidden = layer.clone();
        hidden.visible = false;
        let command = Batch {
            name: "Convert to Splats".into(),
            commands: vec![
                Box::new(SetLayer {
                    name: "Hide Mesh".into(),
                    index: self.index,
                    old: layer.clone(),
                    new: hidden,
                }),
                Box::new(AddLayer::new(
                    "Add Baked Splats",
                    cloud,
                    Layer {
                        // Lit by the scene's lights already.
                        relit: false,
                        ..Layer::new(format!("{} splats", layer.name))
                    },
                    false,
                )),
            ],
        };
        JobOutput {
            command: Some(Box::new(command)),
            message,
            ..Default::default()
        }
    }
}

/// Rendering readbacks in flight for a view job.
const VIEW_IN_FLIGHT: usize = 8;
/// The share of a view job's progress that rendering counts for, and
/// rendering and reading the priors.
const RENDERING: f32 = 0.25;
const PRIORS: f32 = 0.35;

/// Where a view job is.
enum ViewPhase {
    /// Rendering the views' depth, a few a frame.
    Rendering(Box<ViewRendering>),
    /// The job's work, with the maps.
    Working(Background<Result<JobOutput, JobError>>),
    /// Between the two (for `std::mem::replace`).
    Done,
}

struct ViewRendering {
    render: ViewDepthRender,
    renders: Vec<ViewRender>,
    /// The capture's views rendered (`renders[k]` is of view `picked[k]`).
    picked: Vec<usize>,
    poses: Vec<Pose>,
    /// By the capture's view index, so priors line up with them.
    maps: Vec<Option<ViewMap>>,
    world_from_layer: glam::Mat4,
    frame: FrameParams,
    /// The capture and which of its priors are added to the maps, if any.
    priors: Option<(CaptureRef, PriorKinds)>,
    work: ViewWork,
}

/// A [`ViewJob`]: its views rendered, then its work run with the maps.
struct ViewTask {
    phase: ViewPhase,
}

impl ViewTask {
    fn new(
        rs: Option<&egui_wgpu::RenderState>,
        doc: &Document,
        job: ViewJob,
        frame: FrameParams,
    ) -> Result<Self, String> {
        let ViewJob { request, work, .. } = job;
        let Some(layer) = doc.layers().get(request.layer).filter(|l| !l.removed) else {
            return Err("That layer is gone.".into());
        };
        let Some(capture) = layer.capture.clone() else {
            return Err("The layer has no capture attached.".into());
        };
        let Some(rs) = rs else {
            return Err("Rendering the views needs the GPU renderer.".into());
        };
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            return Err("The viewport isn't set up yet.".into());
        };
        let picked: Vec<usize> = match request.views {
            ViewPick::All => (0..capture.views.len()).collect(),
            ViewPick::Spread(n) => depth::spread_views(&capture, n),
        };
        let sizes: Vec<u32> = match request.size {
            MapSize::Cell(cell) => {
                // The capture is in the layer's units.
                let scale = layer.transform.scale.abs().element_sum() / 3.0;
                let all = depth::map_sizes(&capture, cell / scale.max(1e-9));
                picked.iter().map(|&v| all[v]).collect()
            }
            MapSize::Pixels(n) => vec![n; picked.len()],
        };
        let renders: Vec<ViewRender> = picked
            .iter()
            .zip(sizes)
            .map(|(&v, size)| depth::view_render(&capture, &capture.views[v], size))
            .collect();
        let world_from_layer = layer.transform.matrix();
        let render = ViewDepthRender::new(
            &rs.device,
            &res.renderer,
            renders.iter().map(|r| r.camera.clone()).collect(),
            world_from_layer,
            VIEW_IN_FLIGHT,
        );
        Ok(Self {
            phase: ViewPhase::Rendering(Box::new(ViewRendering {
                render,
                poses: picked.iter().map(|&v| capture.views[v].pose).collect(),
                maps: (0..capture.views.len()).map(|_| None).collect(),
                renders,
                picked,
                world_from_layer,
                frame,
                priors: (request.priors || request.normals).then(|| {
                    let kinds = PriorKinds {
                        depth: request.priors,
                        normals: request.normals,
                    };
                    (capture.clone(), kinds)
                }),
                work,
            })),
        })
    }

    fn poll(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Option<Result<JobOutput, JobError>> {
        match &mut self.phase {
            ViewPhase::Rendering(r) => {
                let Some(rs) = render_state else {
                    return Some(Err("Rendering the views needs the GPU renderer.".into()));
                };
                let done = {
                    let mut renderer = rs.renderer.write();
                    let Some(ViewportResources {
                        renderer, splats, ..
                    }) = renderer.callback_resources.get_mut::<ViewportResources>()
                    else {
                        return Some(Err("The viewport isn't set up yet.".into()));
                    };
                    let Some(splats) = splats else {
                        return Some(Err("There are no splats to render.".into()));
                    };
                    r.render
                        .step(&rs.device, &rs.queue, renderer, splats, &r.frame)
                };
                // Each map is cut down to its surface as it arrives, so the
                // full renders aren't all held at once.
                for (i, rendered) in r.render.take_finished() {
                    let map = ViewMap::new(&r.renders[i], r.poses[i], rendered);
                    r.maps[r.picked[i]] = Some(map);
                }
                let _ = handle
                    .progress()
                    .span(0.0, RENDERING)
                    .set(r.render.progress());
                if !done {
                    return None;
                }
                let ViewPhase::Rendering(r) = std::mem::replace(&mut self.phase, ViewPhase::Done)
                else {
                    unreachable!("matched above");
                };
                let progress = handle.progress().clone();
                let ViewRendering {
                    mut maps,
                    world_from_layer,
                    priors,
                    work,
                    ..
                } = *r;
                self.phase = ViewPhase::Working(Background::spawn(ctx, move || {
                    let (dropped, start) = match &priors {
                        Some((capture, kinds)) => (
                            gw_io::capture::add_priors(
                                capture,
                                &mut maps,
                                *kinds,
                                progress.span(RENDERING, PRIORS),
                            )?,
                            PRIORS,
                        ),
                        None => (PriorsDropped::default(), RENDERING),
                    };
                    let view_indices = (0..maps.len()).filter(|&v| maps[v].is_some()).collect();
                    let maps = ViewMaps {
                        world_from_layer,
                        views: maps.into_iter().flatten().collect(),
                        priors_dropped: dropped.depth,
                        normals_dropped: dropped.normals,
                        view_indices,
                    };
                    work(maps, progress.span(start, 1.0))
                }));
                None
            }
            ViewPhase::Working(work) => work
                .poll()
                .map(|r| r.unwrap_or_else(|e| Err(JobError::Failed(e)))),
            ViewPhase::Done => Some(Err(JobError::Cancelled)),
        }
    }
}

/// How a job asked for without a scene open ends.
fn no_scene() -> JobOutcome {
    JobOutcome::Failed("Open a scene first.".into())
}

/// How capture views' depth maps draw the splats: placed and shown as in
/// the viewport (`layers`), without previews or tints (the camera is set
/// per view).
pub(super) fn depth_frame(
    layers: Vec<gw_render::LayerParams>,
    mip_filter: bool,
    only_selected: bool,
) -> FrameParams {
    FrameParams {
        view: glam::Mat4::IDENTITY,
        proj: glam::Mat4::IDENTITY,
        viewport_px: [1.0; 2],
        max_sh_degree: 0,
        mip_filter,
        selection: None,
        selection_preview: None,
        tint_locked: false,
        layers,
        selection_transform: None,
        selection_lattice: None,
        selection_soft: None,
        pick: None,
        depth_range: None,
        paint_preview: None,
        tint_selected: false,
        only_selected,
        rings: false,
        mesh_occlusion: false,
        exposure: 1.0,
        relight: None,
        split_plane: None,
        colors: None,
    }
}

impl super::GausswerkApp {
    /// Starts a plugin's job ([`gw_plugin_api::ToolAction::RunJob`]), if a
    /// scene is open.
    pub(super) fn run_job(&mut self, ctx: &egui::Context, job: Job) {
        if self.document.is_some() {
            self.jobs.start(ctx, job);
        } else {
            job.handle.finish(no_scene());
        }
    }

    /// Asks for a folder, then starts the job on it
    /// ([`gw_plugin_api::ToolAction::RunFolderJob`]).
    pub(super) fn run_folder_job(&mut self, ctx: &egui::Context, job: FolderJob) {
        if self.document.is_some() {
            let folder = (self.pick_folder)(&job.title);
            self.jobs.start_folder(ctx, job, folder);
        } else {
            job.handle.finish(no_scene());
        }
    }

    /// Renders a capture's views' depth, then runs the job on the maps
    /// ([`gw_plugin_api::ToolAction::RunViewJob`]).
    pub(super) fn run_view_job(&mut self, job: ViewJob) {
        let Some(doc) = &self.document else {
            job.handle.finish(no_scene());
            return;
        };
        // No Mip filter: the meshing field widens splats without dimming
        // them, and the views must see them the same way. Dimmed, bars
        // thinner than a pixel (railings) looked see-through and were carved.
        let mut layers = layer_params(doc, &[]);
        if job.request.alone {
            for (i, params) in layers.iter_mut().enumerate() {
                params.visible = i == job.request.layer;
            }
        }
        let frame = depth_frame(layers, false, job.request.only_selected);
        self.jobs
            .start_views(self.render_state.as_ref(), doc, job, frame);
    }

    /// Bakes a mesh layer into splats on the GPU
    /// ([`gw_plugin_api::ToolAction::BakeMesh`]), lit as the scene is.
    pub(super) fn bake_mesh(
        &mut self,
        ctx: &egui::Context,
        request: &BakeRequest,
        handle: JobHandle,
    ) {
        match &self.document {
            Some(doc) => {
                let lighting = crate::lighting::to_render(&self.shared.lighting, self.camera.up);
                self.jobs.start_bake(ctx, doc, request, lighting, handle);
            }
            None => handle.finish(JobOutcome::Failed("Nothing to bake.".into())),
        }
    }

    /// The running job as a card at the viewport's bottom-left corner, with
    /// its progress and a Cancel button: in the Floating theme, where it
    /// takes the status bar's place, and while the panels are hidden.
    pub(super) fn jobs_tray(&mut self, ctx: &egui::Context) {
        if !self.theme.floating() && !self.panels_hidden {
            return;
        }
        let Some((name, handle)) = self.jobs.running() else {
            return;
        };
        const MARGIN: f32 = 12.0;
        let rect = self.viewport_rect;
        egui::Area::new(egui::Id::new("jobs tray"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(rect.left_bottom() + egui::vec2(MARGIN, -MARGIN))
            .constrain_to(rect)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("{name}…"));
                        ui.add(
                            egui::ProgressBar::new(handle.fraction())
                                .desired_width(160.0)
                                .show_percentage()
                                .animate(true),
                        );
                        if ui.button("Cancel").clicked() {
                            handle.cancel();
                        }
                    });
                });
            });
    }
}
