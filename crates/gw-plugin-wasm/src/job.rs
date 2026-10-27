//! Background jobs from plugins. A plugin asks for one with `start-job` (or
//! `start-job-with`) while a menu item, panel event or tool's `input` runs;
//! once that call returns, the host copies what the document resource reads
//! and hands the app a job that runs `run-job` on a worker thread, in a
//! fresh instance of the plugin started from its [`Template`].

use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::gw_core::{Document, SplatCloud};
use gw_plugin_api::{EditorContext, JobError, JobOutput};
use std::sync::Arc;
use wasmtime::component::Resource;
use wasmtime::error::format_err;
use wasmtime::{Store, UpdateDeadline};

use crate::bindings::optional::gausswerk::plugin::job_control::{Host, HostProgress, JobOptions};
use crate::edit::{self, Edit};
use crate::host::{self, State};
use crate::{Action, Template};

/// The host's side of a `progress` handle: plugins only get borrowed ones,
/// lent to `run-job`.
pub struct LentProgress;

/// A job a plugin asked for.
pub(crate) struct JobRequest {
    name: String,
    job: String,
    input: Vec<u8>,
    /// Copy the higher SH coefficients for it.
    sh_rest: bool,
}

/// A store's part in jobs.
pub(crate) struct JobState {
    /// The plugin exports `jobs`, so a job it asks for can be run.
    exported: bool,
    /// A call that may ask for a job is running.
    open: bool,
    /// The job it asked for.
    request: Option<JobRequest>,
    /// The running job's progress, in a job's own store.
    progress: Option<Progress>,
}

impl JobState {
    pub fn new(exported: bool) -> Self {
        Self {
            exported,
            open: false,
            request: None,
            progress: None,
        }
    }
}

impl Host for State {
    fn start_job(
        &mut self,
        name: String,
        job: String,
        input: Vec<u8>,
    ) -> wasmtime::Result<Result<(), String>> {
        let options = JobOptions { sh_rest: false };
        self.start_job_with(name, job, input, options)
    }

    fn start_job_with(
        &mut self,
        name: String,
        job: String,
        input: Vec<u8>,
        options: JobOptions,
    ) -> wasmtime::Result<Result<(), String>> {
        let state = &mut self.job;
        Ok(if !state.exported {
            Err("the plugin doesn't export `jobs`".into())
        } else if !state.open {
            Err("jobs can only be started from `run-menu-item`, `update` and `input`".into())
        } else if state.request.is_some() {
            Err("a job was started already in this call".into())
        } else {
            state.request = Some(JobRequest {
                name,
                job,
                input,
                sh_rest: options.sh_rest,
            });
            Ok(())
        })
    }
}

impl HostProgress for State {
    fn report(&mut self, _: Resource<LentProgress>, fraction: f32) -> wasmtime::Result<()> {
        let progress = self.job.progress.as_ref();
        let progress = progress.ok_or_else(|| format_err!("no job is running"))?;
        if fraction.is_finite() {
            // Cancelling is checked by the clock (see `Template::run_job`).
            let _ = progress.set(fraction);
        }
        Ok(())
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentProgress>) -> wasmtime::Result<()> {
        Ok(())
    }
}

/// Calls `f` (`run-menu-item`, `update` or `input`) with `start-job` allowed. A job
/// it asks for is kept in the store for [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> wasmtime::Result<Result<R, String>>,
) -> wasmtime::Result<Result<R, String>> {
    let state = &mut store.data_mut().job;
    state.open = true;
    state.request = None;
    let result = f(store);
    let state = &mut store.data_mut().job;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.request = None;
    }
    result
}

/// The job the last call asked for, if any.
pub(crate) fn take(store: &mut Store<State>) -> Option<JobRequest> {
    store.data_mut().job.request.take()
}

/// Hands the app `request` to run in the background, on a copy of the
/// document.
pub(crate) fn start(ctx: &mut EditorContext<'_>, template: &Arc<Template>, request: JobRequest) {
    let doc = snapshot(ctx.document, request.sh_rest);
    let template = Arc::clone(template);
    let name = request.name.clone();
    // `move`: the closure owns the copy, the template and the request, as
    // it must to go to another thread.
    ctx.run_job(name, move |progress| {
        template.run_job(request, doc, progress)
    });
}

/// A copy of what the `document` resource reads, for a job: the app's
/// document stays on the UI thread. The higher SH coefficients (up to 180
/// bytes a splat, more than the rest) only if the job asked for them;
/// otherwise just their count, which `set-splats` checks against, and an
/// empty `sh_rest`, which `document.sh-rest` reads as none. The struct
/// update syntax (`..`) fills in the rest from an empty document.
fn snapshot(doc: &Document, sh_rest: bool) -> Document {
    let splats = SplatCloud {
        sh_rest: if sh_rest {
            doc.splats.sh_rest.clone()
        } else {
            Vec::new()
        },
        positions: doc.splats.positions.clone(),
        scales: doc.splats.scales.clone(),
        rotations: doc.splats.rotations.clone(),
        opacities: doc.splats.opacities.clone(),
        sh_dc: doc.splats.sh_dc.clone(),
        sh_rest_count: doc.splats.sh_rest_count,
        ..SplatCloud::with_capacity(0, 0)
    };
    Document {
        splats,
        state: doc.state.clone(),
        layer_of: doc.layer_of.clone(),
        layers: doc.layers.clone(),
        layer_order: doc.layer_order.clone(),
        active_layer: doc.active_layer,
        revision: doc.revision,
        id: doc.id,
        ..Document::new(SplatCloud::with_capacity(0, 0), "")
    }
}

impl Template {
    /// Runs a job in a fresh instance, on this thread, with `doc` lent to
    /// it.
    fn run_job(
        &self,
        request: JobRequest,
        doc: Document,
        progress: &Progress,
    ) -> Result<JobOutput, JobError> {
        let indices = self.jobs.as_ref().ok_or("the plugin has no jobs")?;
        // What the job asked for: its actions and edits.
        type Asked = (Vec<Action>, Vec<Edit>);
        let run = || -> wasmtime::Result<Result<Asked, String>> {
            let mut store = self.store();
            store.data_mut().job.progress = Some(progress.clone());
            // No time limit: instead the clock's every tick checks whether
            // the job was cancelled, and stops it if so. (The callback runs
            // when the deadline, one tick ahead, is reached, and moves it on
            // by another.)
            let cancelled = progress.clone();
            store.epoch_deadline_callback(move |_| {
                Ok(match cancelled.is_cancelled() {
                    true => UpdateDeadline::Interrupt,
                    false => UpdateDeadline::Continue(1),
                })
            });
            store.set_epoch_deadline(1);
            let instance = self.pre.instantiate(&mut store)?;
            let guest = indices.load(&mut store, &instance)?;
            let (doc_handle, progress_handle) = (Resource::new_borrow(0), Resource::new_borrow(0));
            let actions = host::DOCUMENT.set(&doc, || {
                edit::allowing(&mut store, |store| {
                    guest.call_run_job(
                        store,
                        &request.job,
                        &request.input,
                        doc_handle,
                        progress_handle,
                    )
                })
            })?;
            Ok(actions.map(|actions| (actions, edit::take(&mut store))))
        };
        match run() {
            _ if progress.is_cancelled() => Err(JobError::Cancelled),
            Err(trap) => {
                let why = format!("{trap:#}");
                log::error!("{}: {why}", self.name);
                Err(JobError::Failed(format!("the plugin stopped: {why}")))
            }
            Ok(Err(message)) => Err(JobError::Failed(message)),
            Ok(Ok((actions, edits))) => Ok(output(&request.name, actions, edits, &doc)),
        }
    }
}

/// What a finished job comes to: its edits and selections as one undoable
/// edit, then its GPU work in the order asked, done on the UI thread with
/// the editor's context, and its last status as the message. `doc` is the
/// copy it ran on, the same as the app's document when the job's output
/// is applied.
fn output(name: &str, actions: Vec<Action>, edits: Vec<Edit>, doc: &Document) -> JobOutput {
    let outcome = edit::outcome(name, actions, edits, doc);
    let output = JobOutput {
        command: outcome.command,
        message: outcome.status.unwrap_or_else(|| format!("{name} done.")),
        ..Default::default()
    };
    if outcome.gpu.is_empty() {
        return output;
    }
    output.then(move |ctx| {
        for action in outcome.gpu {
            crate::apply_gpu(action, ctx);
        }
    })
}
