//! Background jobs from plugins. A plugin asks for one with `start-job`
//! while a menu item, panel event or tool's call runs;
//! once that call returns, the host takes a snapshot of the document (which
//! copies nothing) and hands the app a job that runs `run-job` on it on a
//! worker thread, in a fresh instance of the plugin started from its
//! [`Template`] (on the web, in its side instance, `side.rs`).

use crate::engine;
use crate::engine::Resource;
use crate::engine::Store;
use crate::engine::format_err;
use gw_plugin_api::gw_core::Snapshot;
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::{EditorContext, JobError, JobOutput};
use std::sync::Arc;
#[cfg(not(wcmp))]
use wasmtime::UpdateDeadline;

use crate::bindings::gausswerk::plugin::job_control::{Host, HostProgress, JobOptions};
use crate::edit::{self, Edit};
use crate::host;
use crate::host::State;
use crate::{Action, Template};

/// The host's side of a `progress` handle: plugins only get borrowed ones,
/// lent to `run-job`.
pub struct LentProgress;

/// A job a plugin asked for.
pub(crate) struct JobRequest {
    name: String,
    job: String,
    input: Vec<u8>,
    /// Let it read the higher SH coefficients.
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
    /// A job's store: whether it asked for the higher SH coefficients.
    sh_rest: Option<bool>,
}

impl JobState {
    pub fn new(exported: bool) -> Self {
        Self {
            exported,
            open: false,
            request: None,
            progress: None,
            sh_rest: None,
        }
    }

    /// Whether `document.sh-rest` reads the coefficients: always but in a
    /// job that didn't ask for them. (Jobs used to get a copy of the
    /// document without them, as the contract says; a snapshot has them,
    /// so they're hidden instead.)
    pub fn reads_sh_rest(&self) -> bool {
        self.sh_rest != Some(false)
    }
}

impl Host for State {
    fn start_job(
        &mut self,
        name: String,
        job: String,
        input: Vec<u8>,
        options: JobOptions,
    ) -> engine::Result<Result<(), String>> {
        let state = &mut self.job;
        Ok(if !state.exported {
            Err("the plugin doesn't export `jobs`".into())
        } else if !state.open {
            Err(
                "jobs can only be started from `run-menu-item`, `update` and a tool's `input`, \
                 `key`, `picked` or `gizmo-moved`"
                    .into(),
            )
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
    fn report(&mut self, _: Resource<LentProgress>, fraction: f32) -> engine::Result<()> {
        let progress = self.job.progress.as_ref();
        let progress = progress.ok_or_else(|| format_err!("no job is running"))?;
        if fraction.is_finite() {
            // Cancelling is checked by the clock (see `Template::run_job`).
            let _ = progress.set(fraction);
        }
        Ok(())
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentProgress>) -> engine::Result<()> {
        Ok(())
    }
}

/// Calls `f` (`run-menu-item`, `update` or `input`) with `start-job` allowed. A job
/// it asks for is kept in the store for [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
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

/// Hands the app `request` to run in the background, on a snapshot of the
/// document.
pub(crate) fn start(ctx: &mut EditorContext<'_>, template: &Arc<Template>, request: JobRequest) {
    let doc = ctx.document.snapshot();
    let template = Arc::clone(template);
    let name = request.name.clone();
    // `move`: the closure owns the snapshot, the template and the request,
    // as it must to go to another thread.
    ctx.run_job(name, move |progress| {
        template.run_job(request, doc, progress)
    });
}

impl Template {
    /// Runs a job in the plugin's side instance (`side.rs`), with `doc`
    /// lent to it. No time limit, as natively; but nothing can cancel it
    /// while it runs, on the UI thread, which waits for it.
    #[cfg(wcmp)]
    fn run_job(
        &self,
        request: JobRequest,
        doc: Snapshot,
        progress: &Progress,
    ) -> Result<JobOutput, JobError> {
        // What the job asked for: its actions and edits.
        type Asked = (Vec<Action>, Vec<Edit>);
        // The call owns what it uses (see `LaneSend`): a snapshot of the
        // snapshot (which copies nothing), the progress and the request.
        let (shared, reporting) = (doc.clone(), progress.clone());
        let JobRequest {
            name,
            job,
            input,
            sh_rest,
        } = request;
        let call = move |side: &mut crate::side::Side| {
            let crate::side::Side { store, jobs, .. } = side;
            let Some(guest) = jobs else {
                return Ok(Err("the plugin has no jobs".into()));
            };
            store.data_mut().job.progress = Some(reporting);
            store.data_mut().job.sh_rest = Some(sh_rest);
            let (doc_handle, progress_handle) = (Resource::new_borrow(0), Resource::new_borrow(0));
            let actions = host::DOCUMENT.set(&shared, || {
                edit::allowing(store, |store| {
                    engine::now(guest.call_run_job(
                        store,
                        &job,
                        &input,
                        doc_handle,
                        progress_handle,
                    ))
                })
            })?;
            Ok::<_, engine::Error>(actions.map(|actions| -> Asked { (actions, edit::take(store)) }))
        };
        // In the threaded build on its worker, which cancelling ends.
        #[cfg(web_threads)]
        let asked = match &self.lane {
            Some(lane) => crate::lane::call(lane, &self.name, None, Some(progress), call),
            None => crate::side::call(&self.side, &self.name, None, call),
        };
        #[cfg(not(web_threads))]
        let asked = crate::side::call(&self.side, &self.name, None, call);
        match asked {
            _ if progress.is_cancelled() => Err(JobError::Cancelled),
            Err(why) => Err(JobError::Failed(why)),
            Ok((actions, edits)) => Ok(output(&name, actions, edits, &doc)),
        }
    }

    /// Runs a job in a fresh instance, on this thread, with `doc` lent to
    /// it.
    #[cfg(not(wcmp))]
    fn run_job(
        &self,
        request: JobRequest,
        doc: Snapshot,
        progress: &Progress,
    ) -> Result<JobOutput, JobError> {
        let indices = self.jobs.as_ref().ok_or("the plugin has no jobs")?;
        // What the job asked for: its actions and edits.
        type Asked = (Vec<Action>, Vec<Edit>);
        let run = || -> engine::Result<Result<Asked, String>> {
            let mut store = self.store();
            store.data_mut().job.progress = Some(progress.clone());
            store.data_mut().job.sh_rest = Some(request.sh_rest);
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
/// snapshot it ran on, the same as the app's document when the job's
/// output is applied.
fn output(name: &str, actions: Vec<Action>, edits: Vec<Edit>, doc: &Snapshot) -> JobOutput {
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
