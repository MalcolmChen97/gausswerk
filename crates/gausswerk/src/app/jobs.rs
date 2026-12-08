//! Runs background jobs (see `gw_plugin_api::Job`): CPU work on a worker
//! thread, mesh bakes as GPU batches sent and read back frame by frame, and
//! view jobs: views of the splats drawn a few a frame, then CPU work on them;
//! after any of them, the splats a job's output asks to refine trained on
//! the GPU (`refine`). The app polls the running job once a frame. One job runs at a time, and
//! the document isn't edited meanwhile (`GausswerkApp::can_edit`).

use eframe::{egui, egui_wgpu};
use gw_core::bake::Placement;
use gw_core::progress::Progress;
use gw_core::{Base, Document, Edit, Layer, LayerChange, Named, NewLayer, SplatCloud};
use gw_plugin_api::{
    BakeFinish, BakeRequest, FolderJob, HandBack, Job, JobError, JobHandle, JobOutcome, JobOutput,
    ViewJob, ViewOutput, ViewRequest, ViewSink,
};
use gw_plugin_kit::widgets::format_count;
use gw_render::scene::MeshViews;
use gw_render::train::{TrainJob, TrainReport, TrainSettings};
use gw_render::views::{ShownScene, ViewRenders};
use gw_render::{BakeJob, BakeSettings, FrameParams, LayerParams, Lighting, MeshDraw, SceneFrame};

use self::light::LightTask;
use self::refine::RefineTask;
use super::edit::layer_params;
use super::frame::MeshCaches;
use crate::viewport::ViewportResources;

mod light;
mod refine;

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
    /// A job's output asked for a refine ([`gw_plugin_api::SplatRefine`]).
    Refine(Box<RefineTask>),
    Light(Box<LightTask>),
}

struct Running {
    name: String,
    handle: JobHandle,
    /// The command whose run started it, by title ([`Jobs::note_command`]).
    command: Option<String>,
    task: Task,
    /// The document as it was when the job started, which its edit is made
    /// against.
    base: Base,
}

/// The background job, if one is running.
#[derive(Default)]
pub struct Jobs {
    running: Option<Running>,
    /// Who asked to hear when a job ends ([`gw_plugin_api::Request::JobEnded`]):
    /// the job's handle, and the asker and id to answer.
    pub waiting: Vec<(JobHandle, gw_plugin_api::Asker, gw_plugin_api::RequestId)>,
}

/// A finished job's edit, what it hands back to its plugin after it, and
/// the message about it.
pub struct Finished {
    pub edit: Option<Named>,
    pub hand_back: Option<HandBack>,
    pub message: String,
    /// Whether it was done, failed or was cancelled.
    pub notice: super::toasts::Notice,
    /// The command whose run it was, by title, if it failed.
    pub failed_command: Option<String>,
}

impl Jobs {
    /// The running job's name and handle.
    pub fn running(&self) -> Option<(&str, &JobHandle)> {
        self.running.as_ref().map(|r| (r.name.as_str(), &r.handle))
    }

    /// Notes that the running job is the run of the command `title`, if no
    /// command was noted for it yet.
    pub fn note_command(&mut self, title: &str) {
        if let Some(running) = &mut self.running {
            running.command.get_or_insert_with(|| title.to_owned());
        }
    }

    /// Starts `job`, unless one is running already (then `job` fails).
    pub fn start(&mut self, ctx: &egui::Context, job: Job, base: Base) {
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
            command: None,
            task: Task::Work(task),
            base,
        });
    }

    /// Starts a [`FolderJob`] on the folder picked (`None`: none was, and
    /// it ends cancelled).
    pub fn start_folder(
        &mut self,
        ctx: &egui::Context,
        job: FolderJob,
        folder: Option<std::path::PathBuf>,
        base: Base,
    ) {
        let FolderJob {
            name, handle, work, ..
        } = job;
        let Some(folder) = folder else {
            handle.finish(JobOutcome::Cancelled);
            return;
        };
        let work = Box::new(move |progress: &gw_core::progress::Progress| work(folder, progress));
        self.start(ctx, Job { name, handle, work }, base);
    }

    /// Starts baking mesh layer `request.layer` of the open scene: placing
    /// the samples in the background, then shading them on the GPU batch by
    /// batch.
    pub fn start_bake(
        &mut self,
        ctx: &egui::Context,
        open: BakeScene<'_>,
        request: &BakeRequest,
        finish: Option<BakeFinish>,
        handle: JobHandle,
    ) {
        if self.refuse(&handle) {
            return;
        }
        let base = Base::of(open.doc);
        match BakeTask::new(ctx, open, request, finish) {
            Ok(task) => {
                self.running = Some(Running {
                    name: "Convert to Splats".into(),
                    handle,
                    command: None,
                    task: Task::Bake(Box::new(task)),
                    base,
                })
            }
            Err(e) => handle.finish(JobOutcome::Failed(e)),
        }
    }

    /// Starts baking the light of relit splat layers of `doc`, relit as
    /// `frame` relights them.
    pub fn start_light_bake(
        &mut self,
        doc: &Document,
        request: &gw_plugin_api::BakeLightRequest,
        frame: FrameParams,
        handle: JobHandle,
    ) {
        if self.refuse(&handle) {
            return;
        }
        match LightTask::new(doc, request, frame) {
            Ok(task) => {
                self.running = Some(Running {
                    name: "Bake Lighting".into(),
                    handle,
                    command: None,
                    task: Task::Light(Box::new(task)),
                    base: Base::of(doc),
                })
            }
            Err(e) => handle.finish(JobOutcome::Failed(e)),
        }
    }

    /// Starts `job`: its views drawn as `frame` draws the splats (with
    /// `scene`, the scene as shown: [`ViewOutput::Shown`]), a few a frame,
    /// then its work in the background.
    pub fn start_views(
        &mut self,
        render_state: Option<&egui_wgpu::RenderState>,
        job: ViewJob,
        (frame, scene): (FrameParams, Option<SceneFrame>),
        base: Base,
    ) {
        if self.refuse(&job.handle) {
            return;
        }
        let (name, handle) = (job.name.clone(), job.handle.clone());
        match ViewTask::new(render_state, job, frame, scene) {
            Ok(task) => {
                self.running = Some(Running {
                    name,
                    handle,
                    command: None,
                    task: Task::Views(Box::new(task)),
                    base,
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
                Task::Bake(bake) => bake.poll(ctx, render_state, &running.handle),
                Task::Views(views) => views.poll(ctx, render_state, &running.handle),
                Task::Refine(refine) => refine.poll(ctx, render_state, &running.handle),
                Task::Light(light) => light.poll(ctx, render_state, &running.handle),
            };
            let result = match result {
                // Trained on the GPU before it ends, whatever ran first.
                Some(Ok(JobOutput {
                    refine: Some(refine),
                    ..
                })) if !matches!(running.task, Task::Refine(_)) => {
                    running.task = Task::Refine(Box::new(RefineTask::new(refine)));
                    None
                }
                result => result,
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
                    edit: output.edit.map(|(name, edit)| Named {
                        name,
                        edit,
                        base: running.base,
                    }),
                    hand_back: output.hand_back,
                    message: output.message,
                    notice: super::toasts::Notice::Done,
                    failed_command: None,
                },
            ),
            Err(JobError::Failed(message)) => (
                JobOutcome::Failed(message.clone()),
                Finished {
                    edit: None,
                    hand_back: None,
                    // What happened and that nothing changed, then the
                    // job's why and what to do.
                    message: format!("{} failed; nothing was changed. {message}", running.name),
                    notice: super::toasts::Notice::Error,
                    failed_command: running.command.clone(),
                },
            ),
            Err(JobError::Cancelled) => (
                JobOutcome::Cancelled,
                Finished {
                    edit: None,
                    hand_back: None,
                    message: format!("{} cancelled.", running.name),
                    notice: super::toasts::Notice::Info,
                    failed_command: None,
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
    /// The plugin's [`BakeFinish`] at work on the splats, in the background.
    Finishing(Box<Finishing>),
    /// Training them against the views, on the GPU.
    Refining(Box<Refining>),
}

/// A bake's splats being trained, and what draws the views they're trained
/// against, a step's at a time.
struct Refining {
    job: TrainJob,
    views: MeshViews,
}

/// A bake's splats in the plugin's [`BakeFinish`].
struct Finishing {
    work: Background<Result<SplatCloud, JobError>>,
    /// The finish's own progress, 0 to 1: the job's shows it as the last
    /// part of the bake.
    progress: Progress,
    /// What draws the views of the mesh, for the refine after.
    views: Option<MeshViews>,
}

impl Drop for Finishing {
    fn drop(&mut self) {
        // A cancelled bake is dropped: the finish stops at its next check.
        self.progress.cancel();
    }
}

/// What a bake takes from the open scene: the document, its lighting, and
/// the meshes on the GPU (for the faces left to draw where some are hidden).
pub struct BakeScene<'a> {
    pub doc: &'a Document,
    pub lighting: Lighting,
    pub meshes: &'a MeshCaches,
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
    /// The baked layer's own draws, for the finish's views.
    drawn: Vec<MeshDraw>,
    lighting: Lighting,
    /// How the scene's splats are shown, for the light they block.
    splat_frame: FrameParams,
    settings: BakeSettings,
    /// What the plugin does with the splats, taken when it starts.
    finish: Option<BakeFinish>,
    /// The refine's settings, taken from `finish`.
    refine: Option<TrainSettings>,
    /// The number of splats baked, once they are.
    baked: usize,
}

/// The share of a bake's progress that placing samples counts for.
const PLACING: f32 = 0.1;
/// The share that placing and shading count for, when a finish follows,
/// and when a refine follows that.
const SHADED: f32 = 0.6;
const SHADED_BEFORE_REFINE: f32 = 0.15;
/// The share up to the end of the finish, when a refine follows it.
const FINISHED: f32 = 0.35;

impl BakeTask {
    fn new(
        ctx: &egui::Context,
        open: BakeScene<'_>,
        request: &BakeRequest,
        finish: Option<BakeFinish>,
    ) -> Result<Self, String> {
        let BakeScene {
            doc,
            lighting,
            meshes,
        } = open;
        let layer = doc
            .layers()
            .get(request.layer)
            .filter(|l| !l.removed)
            .ok_or("That layer is gone.")?;
        // Hidden faces are neither baked nor drawn: the samples are placed
        // on the faces shown, and the draws name the subsets the viewport
        // draws in their primitives' place. (With none hidden, the scene is
        // cloned, which only clones `Arc`s to its meshes.)
        let scene = doc
            .scene_as_shown(request.layer)
            .ok_or("Only mesh layers can be baked.")?
            .into_owned();
        let mut all = layer_params(doc, &[]);
        // The baked layer casts shadows on itself even while it's hidden.
        all[request.layer].visible = true;
        let draws_of = |index: usize, l: &gw_core::Layer, params: &LayerParams| {
            let mut draws = Vec::new();
            if let Some(s) = l.mesh_scene() {
                gw_render::scene::collect_draws(s, params, &mut draws);
            }
            draws
                .into_iter()
                .filter_map(move |d| meshes.shown_draw(index, d))
        };
        let casters: Vec<MeshDraw> = (doc.layers().iter().zip(&all).enumerate())
            .flat_map(|(i, (l, p))| draws_of(i, l, p))
            .collect();
        let params = all[request.layer].clone();
        let drawn: Vec<MeshDraw> = draws_of(request.layer, layer, &params).collect();
        let spacing = request.spacing;
        let model = params.model;
        let placing = Background::spawn(ctx, move || gw_core::bake::place(&scene, model, spacing));
        Ok(Self {
            phase: BakePhase::Placing(placing),
            layer: layer.clone(),
            index: request.layer,
            params,
            casters,
            drawn,
            lighting,
            splat_frame: FrameParams::still(all, 0, false, false),
            settings: BakeSettings {
                min_roughness: request.min_roughness,
                sky_occlusion: request.sky_occlusion,
                sun_size: request.sun_size,
                style: request.style,
            },
            refine: finish
                .as_ref()
                .and_then(|f| f.refine.as_ref())
                .map(|r| TrainSettings { steps: r.steps }),
            finish,
            baked: 0,
        })
    }

    /// Where the shading ends and the finish ends, in the bake's progress.
    fn shares(&self) -> (f32, f32) {
        let finished = self.finish.is_some() || self.baked > 0;
        match (finished, self.refine.is_some()) {
            (_, true) => (SHADED_BEFORE_REFINE, FINISHED),
            (true, false) => (SHADED, 1.0),
            (false, false) => (1.0, 1.0),
        }
    }

    fn poll(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Option<Result<JobOutput, JobError>> {
        let result = self.advance(ctx, render_state, handle);
        // `transpose` turns Result<Option<_>> into Option<Result<_>>.
        result.transpose().map(|r| r.map_err(JobError::Failed))
    }

    fn advance(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Result<Option<JobOutput>, String> {
        let (shaded, finished) = self.shares();
        if let BakePhase::Finishing(finishing) = &mut self.phase {
            let _ = handle
                .progress()
                .span(shaded, finished)
                .set(finishing.progress.fraction());
            let Some(done) = finishing.work.poll() else {
                return Ok(None);
            };
            let cloud = done?.map_err(|e| match e {
                JobError::Failed(message) => message,
                // Only a cancelled bake cancels the finish, and that isn't
                // polled any more.
                JobError::Cancelled => "Cancelled.".into(),
            })?;
            if cloud.is_empty() {
                return Err("No splats were left to add.".into());
            }
            let views = finishing.views.take();
            let Some(settings) = self.refine else {
                return Ok(Some(self.output(cloud, None)));
            };
            let rs = render_state.ok_or("Refining needs the GPU renderer.")?;
            let views = views.ok_or("The bake drew no views to refine against.")?;
            let job = TrainJob::new(&rs.device, &cloud, views.cameras(), &settings)?;
            self.phase = BakePhase::Refining(Box::new(Refining { job, views }));
            return Ok(None);
        }
        let rs = render_state.ok_or("Baking needs the GPU renderer.")?;
        let mut renderer = rs.renderer.write();
        let res = renderer
            .callback_resources
            .get_mut::<ViewportResources>()
            .ok_or("The viewport isn't set up yet.")?;
        let ViewportResources {
            renderer: splat_renderer,
            splats,
            scene,
            ..
        } = res;
        if let BakePhase::Refining(refining) = &mut self.phase {
            let Refining { job, views } = &mut **refining;
            // The views are drawn by the renderer that baked them, as the
            // steps need them.
            let done = job.step(&rs.device, &rs.queue, &mut views.with(scene))?;
            let Some(gw_render::train::Trained { cloud, report, .. }) = done else {
                let _ = handle.progress().span(finished, 1.0).set(job.fraction());
                return Ok(None);
            };
            if cloud.is_empty() {
                return Err("No splats were left to add.".into());
            }
            return Ok(Some(self.output(cloud, Some(report))));
        }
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
                let views = self
                    .finish
                    .as_ref()
                    .and_then(|f| f.refine.as_ref())
                    .map_or(&[][..], |r| &r.cameras);
                let job = scene.start_bake(
                    &rs.device,
                    &rs.queue,
                    gw_render::BakeInput {
                        placement,
                        layer: &self.params,
                        shadow_casters: &self.casters,
                        lighting: &self.lighting,
                        settings: &self.settings,
                        views,
                        drawn: &self.drawn,
                        splats: splats.as_mut().map(|splats| gw_render::BakeSplats {
                            renderer: splat_renderer,
                            splats,
                            frame: &self.splat_frame,
                        }),
                    },
                );
                self.phase = BakePhase::Baking(Box::new(job));
                Ok(None)
            }
            BakePhase::Baking(job) => {
                let Some(baked) = job.step(&rs.device, &rs.queue, scene)? else {
                    let _ = handle.progress().span(PLACING, shaded).set(job.fraction());
                    return Ok(None);
                };
                if baked.cloud.is_empty() {
                    return Err("The bake made no splats (are the materials cut out?).".into());
                }
                self.baked = baked.cloud.len();
                match self.finish.take() {
                    Some(BakeFinish { then, .. }) => {
                        let progress = Progress::default();
                        let report = progress.clone();
                        let cloud = baked.cloud;
                        let work = Background::spawn(ctx, move || then(cloud, &report));
                        self.phase = BakePhase::Finishing(Box::new(Finishing {
                            work,
                            progress,
                            views: baked.views,
                        }));
                        Ok(None)
                    }
                    None => Ok(Some(self.output(baked.cloud, None))),
                }
            }
            BakePhase::Finishing(_) | BakePhase::Refining(_) => unreachable!("handled above"),
        }
    }

    /// The edit: a new splat layer, the mesh layer hidden, with what the
    /// refine made of it if there was one.
    fn output(&self, cloud: SplatCloud, refined: Option<TrainReport>) -> JobOutput {
        let layer = &self.layer;
        let merged = Some(self.baked)
            .filter(|&n| n != 0 && n != cloud.len())
            .map_or(String::new(), |n| format!(", from {}", format_count(n)));
        let refined = refined
            .filter(|r| r.held_out > 0 && r.before.is_finite() && r.after.is_finite())
            .map_or(String::new(), |r| {
                format!(
                    " Refined: {:.1} → {:.1} dB on views it wasn't trained on.",
                    r.before, r.after
                )
            });
        let message = format!(
            "Baked “{}” into {} splats{merged}.{refined}",
            layer.name,
            format_count(cloud.len())
        );
        let edit = Edit::Batch(vec![
            Edit::ChangeLayer {
                layer: self.index,
                change: LayerChange::Visible(false),
            },
            Edit::AddLayer {
                name: format!("{} splats", layer.name),
                content: NewLayer::Splats(cloud),
                // Lit by the scene's lights already.
                settings: vec![LayerChange::Relit(false), LayerChange::LightBaked(true)],
                select: false,
            },
        ]);
        JobOutput {
            message,
            ..JobOutput::edit("Convert to Splats", edit)
        }
    }
}

/// Rendering readbacks in flight for a view job.
const VIEW_IN_FLIGHT: usize = 8;

/// Where a view job is.
enum ViewPhase {
    /// Drawing the views, a few a frame.
    Rendering(Box<ViewRendering>),
    /// The job's work, with what it kept of the views.
    Working(Background<Result<JobOutput, JobError>>),
    /// Between the two (for `std::mem::replace`).
    Done,
}

struct ViewRendering {
    render: ViewRenders,
    frame: FrameParams,
    /// For the scene as shown ([`ViewOutput::Shown`]): how it's drawn.
    scene: Option<SceneFrame>,
    sink: Box<dyn ViewSink>,
    /// The share of the job's progress drawing counts for.
    share: f32,
    /// Whether the sink was asked to start its work ([`ViewSink::start`]).
    asked: bool,
    /// The work it started, which takes the views as they come.
    started: Option<Background<Result<JobOutput, JobError>>>,
}

/// A [`ViewJob`]: its views drawn, then its work run with them.
struct ViewTask {
    phase: ViewPhase,
}

impl ViewTask {
    fn new(
        rs: Option<&egui_wgpu::RenderState>,
        job: ViewJob,
        frame: FrameParams,
        scene: Option<SceneFrame>,
    ) -> Result<Self, String> {
        let ViewJob { request, sink, .. } = job;
        let Some(rs) = rs else {
            return Err("Drawing the views needs the GPU renderer.".into());
        };
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            return Err("The viewport isn't set up yet.".into());
        };
        let render = ViewRenders::new(
            &rs.device,
            &res.renderer,
            request.cameras,
            request.output,
            VIEW_IN_FLIGHT,
        )?;
        Ok(Self {
            phase: ViewPhase::Rendering(Box::new(ViewRendering {
                render,
                frame,
                scene,
                sink,
                share: request.progress_share.clamp(0.0, 1.0),
                asked: false,
                started: None,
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
                if !std::mem::replace(&mut r.asked, true) {
                    r.started = start_work(ctx, &mut *r.sink, handle, r.share);
                }
                // Work that ends before its views ends the job.
                if let Some(work) = &mut r.started
                    && let Some(result) = work.poll()
                {
                    return Some(result.unwrap_or_else(|e| Err(JobError::Failed(e))));
                }
                if r.sink.on_ui() {
                    if let Some(result) = r.sink.poll_finish() {
                        return Some(result);
                    }
                    // What it waits for (the browser's events) doesn't
                    // wake the interface.
                    ctx.request_repaint();
                }
                // The views wait for the work to take those it was handed.
                if !r.sink.ready() {
                    ctx.request_repaint();
                    return None;
                }
                let Some(rs) = render_state else {
                    return Some(Err("Drawing the views needs the GPU renderer.".into()));
                };
                let done = {
                    let mut renderer = rs.renderer.write();
                    let Some(ViewportResources {
                        renderer,
                        splats,
                        scene,
                        ..
                    }) = renderer.callback_resources.get_mut::<ViewportResources>()
                    else {
                        return Some(Err("The viewport isn't set up yet.".into()));
                    };
                    if let Some(scene_frame) = &r.scene {
                        let shown = ShownScene {
                            renderer,
                            splats: splats.as_mut(),
                            scene,
                            frame: &r.frame,
                            scene_frame,
                        };
                        r.render.step_shown(&rs.device, &rs.queue, shown)
                    } else {
                        let Some(splats) = splats else {
                            return Some(Err("There are no splats to draw.".into()));
                        };
                        r.render
                            .step(&rs.device, &rs.queue, renderer, splats, &r.frame)
                    }
                };
                // Each view is handed over as it arrives, so the full images
                // aren't all held at once.
                for (i, image) in r.render.take_finished() {
                    r.sink.view(i, image);
                }
                let _ = handle
                    .progress()
                    .span(0.0, r.share)
                    .set(r.render.progress());
                // Work on the UI thread ends at a poll above.
                if !done || !r.sink.ready() || r.sink.on_ui() {
                    return None;
                }
                let ViewPhase::Rendering(r) = std::mem::replace(&mut self.phase, ViewPhase::Done)
                else {
                    unreachable!("matched above");
                };
                let progress = handle.progress().clone();
                let ViewRendering {
                    sink,
                    share,
                    started,
                    ..
                } = *r;
                self.phase = ViewPhase::Working(match started {
                    // Dropping the sink ends the work's views.
                    Some(work) => work,
                    None => Background::spawn(ctx, move || sink.finish(progress.span(share, 1.0))),
                });
                None
            }
            ViewPhase::Working(work) => work
                .poll()
                .map(|r| r.unwrap_or_else(|e| Err(JobError::Failed(e)))),
            ViewPhase::Done => Some(Err(JobError::Cancelled)),
        }
    }
}

/// Starts the work `sink` runs beside its views, if it has such work and
/// there are threads to run it on ([`ViewSink::start`]).
#[cfg_attr(
    not(threads),
    expect(unused_variables, reason = "no work starts without threads")
)]
fn start_work(
    ctx: &egui::Context,
    sink: &mut dyn ViewSink,
    handle: &JobHandle,
    share: f32,
) -> Option<Background<Result<JobOutput, JobError>>> {
    #[cfg(threads)]
    {
        let work = sink.start()?;
        let progress = handle.progress().clone();
        Some(Background::spawn(ctx, move || {
            work(progress.span(share, 1.0))
        }))
    }
    #[cfg(not(threads))]
    None
}

/// How a job asked for without a scene open ends.
fn no_scene() -> JobOutcome {
    JobOutcome::Failed("Open a scene first.".into())
}

/// How a view job draws `doc`'s splats: placed and shown as in the viewport
/// (`layers`, or the request's own), without previews, tints or relighting
/// (the camera is set per view).
pub(super) fn view_frame(doc: &Document, request: &ViewRequest) -> FrameParams {
    let mut layers = layer_params(doc, &[]);
    if let Some(only) = &request.layers {
        for (i, (params, layer)) in layers.iter_mut().zip(doc.layers()).enumerate() {
            params.visible = only.contains(&i) && !layer.removed;
        }
    }
    let max_sh_degree = match request.output {
        ViewOutput::Color | ViewOutput::Shown { .. } => request.max_sh_degree.min(3),
        ViewOutput::Depth => 0,
    };
    FrameParams::still(
        layers,
        max_sh_degree,
        request.mip_filter,
        request.only_selected,
    )
}

impl super::GausswerkApp {
    /// Starts a plugin's job ([`gw_plugin_api::ToolAction::RunJob`]), if a
    /// scene is open.
    pub(super) fn run_job(&mut self, ctx: &egui::Context, job: Job) {
        if let Some(doc) = &self.document {
            self.jobs.start(ctx, job, Base::of(doc));
        } else {
            job.handle.finish(no_scene());
        }
    }

    /// Asks for a folder, then starts the job on it
    /// ([`gw_plugin_api::ToolAction::RunFolderJob`]).
    pub(super) fn run_folder_job(&mut self, ctx: &egui::Context, job: FolderJob) {
        if let Some(doc) = &self.document {
            let base = Base::of(doc);
            let folder = (self.pickers.folder)(&job.title);
            self.jobs.start_folder(ctx, job, folder, base);
        } else {
            job.handle.finish(no_scene());
        }
    }

    /// Draws a job's views, then runs it on them
    /// ([`gw_plugin_api::ToolAction::RunViewJob`]).
    pub(super) fn run_view_job(&mut self, job: ViewJob) {
        let Some(doc) = &self.document else {
            job.handle.finish(no_scene());
            return;
        };
        let base = Base::of(doc);
        let frames = match job.request.output {
            ViewOutput::Shown { transparent } => {
                let (frame, scene) = self.shown_frames(&job.request, transparent);
                (frame, Some(scene))
            }
            ViewOutput::Color | ViewOutput::Depth => (view_frame(doc, &job.request), None),
        };
        self.jobs
            .start_views(self.render_state.as_ref(), job, frames, base);
    }

    /// Bakes a mesh layer into splats on the GPU
    /// ([`gw_plugin_api::ToolAction::BakeMesh`]), lit as the scene is.
    pub(super) fn bake_mesh(
        &mut self,
        ctx: &egui::Context,
        request: &BakeRequest,
        finish: Option<BakeFinish>,
        handle: JobHandle,
    ) {
        match &self.document {
            Some(doc) => {
                let lighting = Lighting {
                    // The sun's maps reach out to the splats, as the
                    // viewport's do.
                    splat_shadow_region: self
                        .environment
                        .shadow_region
                        .get(doc, || super::edit::scene_sphere(doc, None)),
                    ..crate::lighting::to_render(self.lighting(), self.camera.up)
                };
                let open = BakeScene {
                    doc,
                    lighting,
                    meshes: &self.meshes,
                };
                self.jobs.start_bake(ctx, open, request, finish, handle);
            }
            None => handle.finish(JobOutcome::Failed("Nothing to bake.".into())),
        }
    }

    /// Bakes the relit look of splat layers into their colors
    /// ([`gw_plugin_api::ToolAction::BakeLight`]), relit as the viewport
    /// relights them.
    pub(super) fn bake_light(
        &mut self,
        request: &gw_plugin_api::BakeLightRequest,
        handle: JobHandle,
    ) {
        let Some(doc) = &self.document else {
            handle.finish(JobOutcome::Failed("Nothing to bake.".into()));
            return;
        };
        let shadow_region = self
            .environment
            .shadow_region
            .get(doc, || super::edit::scene_sphere(doc, None));
        let settings = self.scene_lighting().clone();
        let environment = self.scene_environment().cloned();
        let relight = crate::lighting::relight(
            &settings,
            self.camera.up,
            self.environment.irradiance.get(environment.as_deref()),
            shadow_region,
        );
        // As the viewport shows the splats, without its previews; every
        // degree the splats have.
        let frame = FrameParams {
            exposure: settings.splat_exposure(),
            relight,
            ..FrameParams::still(layer_params(doc, &[]), 3, false, false)
        };
        self.jobs.start_light_bake(doc, request, frame, handle);
    }

    /// The running job as a card at the viewport's lower left, by the rail
    /// (above the command panel), with its progress and a Cancel button,
    /// while the panels (and with them the top bar, which shows it
    /// otherwise) are hidden and the command panel doesn't show it.
    pub(super) fn jobs_tray(&mut self, ctx: &egui::Context) {
        if !self.panels_hidden {
            return;
        }
        if self.command_running() {
            return;
        }
        let Some((name, handle)) = self.jobs.running() else {
            return;
        };
        let rect = self.viewport.rect;
        let margin = super::viewport_tab::EDGE_MARGIN;
        let left = rect.left().max(self.viewport.rail_right) + margin;
        let bottom = match self.viewport.command_panel() {
            Some(panel) => panel.top(),
            None => rect.bottom(),
        };
        egui::Area::new(egui::Id::new("jobs tray"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(left, bottom - margin))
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
