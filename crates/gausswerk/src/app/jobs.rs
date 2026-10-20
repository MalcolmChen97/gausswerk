//! Runs background jobs (see `gw_plugin_api::Job`): CPU work on a worker
//! thread, and mesh bakes as GPU batches sent and read back frame by frame.
//! The app polls the running job once a frame. One job runs at a time, and
//! the document isn't edited meanwhile (`GausswerkApp::can_edit`).

use eframe::{egui, egui_wgpu};
use gw_core::bake::Placement;
use gw_core::{AddLayer, Batch, Command, Document, Layer, SetLayer};
use gw_plugin_api::{BakeRequest, Job, JobError, JobHandle, JobOutcome, JobOutput};
use gw_render::{BakeJob, BakeSettings, Lighting, MeshDraw};

use super::edit::layer_params;
use crate::viewport::ViewportResources;

/// Work running away from the UI thread: on a worker thread natively, or on
/// the web (no threads) on the UI thread one poll after it was started, so
/// the frame in between shows that it's running.
pub struct Background<T> {
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<T>,
    #[cfg(target_arch = "wasm32")]
    work: Option<Box<dyn FnOnce() -> T>>,
    #[cfg(target_arch = "wasm32")]
    deferred: bool,
}

impl<T: Send + 'static> Background<T> {
    /// Starts `work`. Natively, it wakes the UI up when it's done.
    pub fn spawn(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                // If `work` panics, `tx` is dropped unsent, which `poll` notices.
                let _ = tx.send(work());
                ctx.request_repaint();
            });
            Self { rx }
        }
        #[cfg(target_arch = "wasm32")]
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
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::sync::mpsc::TryRecvError;
            match self.rx.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("The job crashed.".into())),
            }
        }
        #[cfg(target_arch = "wasm32")]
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

/// A finished job's edit and the message about it.
pub struct Finished {
    pub command: Option<Box<dyn Command>>,
    pub message: String,
}

impl Jobs {
    /// The running job's name and handle.
    pub fn running(&self) -> Option<(&str, &JobHandle)> {
        self.running.as_ref().map(|r| (r.name.as_str(), &r.handle))
    }

    pub fn is_busy(&self) -> bool {
        self.running.is_some()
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
                    message: output.message,
                },
            ),
            Err(JobError::Failed(message)) => (
                JobOutcome::Failed(message.clone()),
                Finished {
                    command: None,
                    message,
                },
            ),
            Err(JobError::Cancelled) => (
                JobOutcome::Cancelled,
                Finished {
                    command: None,
                    message: format!("{} cancelled.", running.name),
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
            .layers
            .get(request.layer)
            .filter(|l| !l.removed)
            .ok_or("That layer is gone.")?;
        let scene = layer
            .mesh_scene()
            .ok_or("Only mesh layers can be baked.")?
            .clone();
        let mut all = layer_params(doc, None);
        // The baked layer casts shadows on itself even while it's hidden.
        all[request.layer].visible = true;
        let mut casters = Vec::new();
        for (l, p) in doc.layers.iter().zip(&all) {
            if let Some(s) = l.mesh_scene() {
                gw_render::scene::collect_draws(s, p, &mut casters);
            }
        }
        let params = all[request.layer];
        let spacing = request.spacing;
        // Cloning a scene only clones `Arc`s to its meshes, so it's cheap.
        let placing = Background::spawn(ctx, move || {
            gw_core::bake::place(&scene, params.model, spacing)
        });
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
        let message = format!("Baked “{}” into {} splats.", layer.name, cloud.len());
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
        }
    }
}
