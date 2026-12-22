//! Runs background jobs (see `gw_plugin_api::Job`): CPU work on a worker
//! thread, mesh bakes as GPU batches sent and read back frame by frame, and
//! view jobs: views of the splats drawn a few a frame, then CPU work on them;
//! after any of them, the splats a job's output asks to refine trained on
//! the GPU (`refine`). Bakes are `bake.rs`, view jobs `views.rs`. The app polls the running job once a frame. One job runs at a time, and
//! the document isn't edited meanwhile (`GausswerkApp::can_edit`).

use eframe::{egui, egui_wgpu};
use gw_core::{Base, Document, Named};
use gw_plugin_api::{
    BakeFinish, BakeRequest, FolderJob, HandBack, Job, JobError, JobHandle, JobOutcome, JobOutput,
    Message, ViewJob, ViewOutput,
};
use gw_render::{FrameParams, Lighting, SceneFrame};

use self::light::LightTask;
use self::refine::RefineTask;
use super::gpu_sync::layer_params;

mod bake;
mod light;
mod refine;
pub(super) use self::bake::BakeScene;
use self::bake::BakeTask;
mod views;
use self::views::ViewTask;
pub(super) use self::views::view_frame;

/// Work running away from the UI thread: on a worker thread (`crate::threads`),
/// or in the single-threaded web build on the UI thread one poll after it
/// was started, so the frame in between shows that it's running.
pub(super) struct Background<T> {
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
    pub(super) fn spawn(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Self {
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
    pub(super) fn poll(&mut self) -> Option<Result<T, String>> {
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
    /// The command whose run started it, by id ([`Jobs::note_command`]).
    command: Option<String>,
    task: Task,
    /// The document as it was when the job started, which its edit is made
    /// against.
    base: Base,
}

/// The background job, if one is running.
#[derive(Default)]
pub(super) struct Jobs {
    running: Option<Running>,
    /// Who asked to hear when a job ends ([`gw_plugin_api::Request::JobEnded`]):
    /// the job's handle, and the asker and id to answer.
    pub waiting: Vec<(JobHandle, gw_plugin_api::Asker, gw_plugin_api::RequestId)>,
}

/// A finished job's edit, what it hands back to its plugin after it, and
/// the message about it.
pub(super) struct Finished {
    pub edit: Option<Named>,
    pub hand_back: Option<HandBack>,
    pub message: Message,
    /// What it left out, though it's done.
    pub warning: Option<Message>,
    /// Whether it was done, failed or was cancelled.
    pub notice: super::toasts::Notice,
    /// The command whose run it was, by id, if it failed.
    pub failed_command: Option<String>,
}

impl Jobs {
    /// The running job's name and handle.
    pub(super) fn running(&self) -> Option<(&str, &JobHandle)> {
        self.running.as_ref().map(|r| (r.name.as_str(), &r.handle))
    }

    /// Notes that the running job is the run of the command `id`, if no
    /// command was noted for it yet.
    pub(super) fn note_command(&mut self, id: &str) {
        if let Some(running) = &mut self.running {
            running.command.get_or_insert_with(|| id.to_owned());
        }
    }

    /// Starts `job`, unless one is running already (then `job` fails).
    pub(super) fn start(&mut self, ctx: &egui::Context, job: Job, base: Base) {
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
    pub(super) fn start_folder(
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
    pub(super) fn start_bake(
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
            Err(e) => handle.finish(JobOutcome::Failed(e.into())),
        }
    }

    /// Starts baking the light of relit splat layers of `doc`, relit as
    /// `frame` relights them.
    pub(super) fn start_light_bake(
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
                    name: "Bake Light".into(),
                    handle,
                    command: None,
                    task: Task::Light(Box::new(task)),
                    base: Base::of(doc),
                })
            }
            Err(e) => handle.finish(JobOutcome::Failed(e.into())),
        }
    }

    /// Starts `job`: its views drawn as `frame` draws the splats (with
    /// `scene`, the scene as shown: [`ViewOutput::Shown`]), a few a frame,
    /// then its work in the background.
    pub(super) fn start_views(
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
            Err(e) => handle.finish(JobOutcome::Failed(e.into())),
        }
    }

    /// Fails `handle` if a job is running already.
    fn refuse(&self, handle: &JobHandle) -> bool {
        let Some((name, _)) = self.running() else {
            return false;
        };
        handle.finish(JobOutcome::Failed(
            format!("Wait for {name} to finish.").into(),
        ));
        true
    }

    /// Asks the running job to stop; it's dropped at the next poll.
    pub(super) fn cancel(&self) {
        if let Some((_, handle)) = self.running() {
            handle.cancel();
        }
    }

    /// Advances the running job. Returns its edit and message once it has
    /// ended (the message only, if it failed or was cancelled).
    pub(super) fn poll(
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
                Task::Work(work) => work.poll().map(|r| r.unwrap_or_else(|e| Err(e.into()))),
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
                    message: output.message.into(),
                    warning: output.warning,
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
                    message: {
                        let why = super::toasts::headed(message);
                        let name = running.name;
                        Message {
                            text: format!("{name} failed; nothing was changed. {}", why.text),
                            ..why
                        }
                    },
                    warning: None,
                    notice: super::toasts::Notice::Error,
                    failed_command: running.command.clone(),
                },
            ),
            Err(JobError::Cancelled) => (
                JobOutcome::Cancelled,
                Finished {
                    edit: None,
                    hand_back: None,
                    message: format!("{} cancelled.", running.name).into(),
                    warning: None,
                    notice: super::toasts::Notice::Info,
                    failed_command: None,
                },
            ),
        };
        running.handle.finish(outcome);
        Some(finished)
    }
}

/// How a job asked for without a scene open ends.
fn no_scene() -> JobOutcome {
    JobOutcome::Failed("Open a scene first.".into())
}

impl super::GausswerkApp {
    /// Starts a plugin's job ([`gw_plugin_api::ToolAction::RunJob`]), if a
    /// scene is open.
    pub(super) fn run_job(&mut self, ctx: &egui::Context, job: Job) {
        if let Some(doc) = self.session.document() {
            self.jobs.start(ctx, job, Base::of(doc));
        } else {
            job.handle.finish(no_scene());
        }
    }

    /// Asks for a folder, then starts the job on it
    /// ([`gw_plugin_api::ToolAction::RunFolderJob`]).
    pub(super) fn run_folder_job(&mut self, ctx: &egui::Context, job: FolderJob) {
        if let Some(doc) = self.session.document() {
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
        let Some(doc) = self.session.document() else {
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
        match self.session.document() {
            Some(doc) => {
                let lighting = Lighting {
                    // The sun's maps reach out to the splats, as the
                    // viewport's do.
                    splat_shadow_region: self
                        .environment
                        .shadow_region
                        .get(doc, || gw_session::framing::scene_sphere(doc, None)),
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
        let Some(doc) = self.session.document() else {
            handle.finish(JobOutcome::Failed("Nothing to bake.".into()));
            return;
        };
        let shadow_region = self
            .environment
            .shadow_region
            .get(doc, || gw_session::framing::scene_sphere(doc, None));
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
        let margin = super::viewport_area::EDGE_MARGIN;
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
