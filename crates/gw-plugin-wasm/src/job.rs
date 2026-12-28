//! Background jobs from plugins. A plugin asks for one with `start-job`
//! while a menu item, panel event or tool's call runs;
//! once that call returns, the host takes a snapshot of the document (which
//! copies nothing) and hands the app a job that runs `run-job` on it on a
//! worker thread, in a fresh instance of the plugin started from its
//! [`Template`] (on the web, in its side instance, `side.rs`). A command's
//! run (`command.rs`) is one too, but for what asks for it: the app.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};

use gw_plugin_api::gw_core::Snapshot;
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::{
    ActiveObject, EditorContext, JobError, JobHandle, JobOutput, Message, PickedFiles,
};
#[cfg(not(wcmp))]
use wasmtime::UpdateDeadline;

use crate::app_control::{MAX_DETAILS, MAX_NOTICE};
use crate::bindings::exports::gausswerk::plugin::{commands, jobs};
use crate::bindings::gausswerk::plugin::job_control::{Host, HostJob, HostProgress};
use crate::edit::{self, Labeled};
use crate::engine::{HostResult, Resource, Store, format_err};
use crate::files::{Given, Saving};
use crate::host::State;
use crate::registry::LentParams;
use crate::seen::Seen;
use crate::views::DrawnViews;
use crate::{Action, Template, engine, host};

/// The host's side of a `progress` handle: plugins only get borrowed ones,
/// lent to `run-job`.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentProgress;

/// The host's side of a `job` handle: the job the running call asked for
/// (`JobState::started`).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct AskedJob;

/// What a finished job hands back once its edit is made, for the plugin's
/// frame hook: its GPU work (`select-by-filter`, `set-splat-colors`), to do
/// with the editor's context, and its result (`hand-back`), for `answered`
/// to read once the app says the job ended.
pub(crate) struct Ended {
    /// The id the plugin was given for the job's end, if it asked for it.
    pub ended: Option<u64>,
    pub gpu: Vec<Action>,
    pub result: Vec<u8>,
}

/// What finished jobs handed back, for the plugin's frame hook. (A job a
/// menu item asked for has no panel or tool to answer.)
pub(crate) struct AfterJobs {
    send: mpsc::Sender<Ended>,
    receive: mpsc::Receiver<Ended>,
}

impl AfterJobs {
    pub(crate) fn new() -> Self {
        let (send, receive) = mpsc::channel();
        Self { send, receive }
    }

    /// What a job hands back through.
    fn sender(&self) -> mpsc::Sender<Ended> {
        self.send.clone()
    }

    /// What was handed back since the last call, oldest first. Never
    /// waits.
    pub(crate) fn take(&self) -> impl Iterator<Item = Ended> + '_ {
        self.receive.try_iter()
    }
}

/// A job a plugin asked for.
pub(crate) struct JobRequest {
    pub name: String,
    /// The id the plugin was given for its end (`ask-job-ended`), if it
    /// asked to hear it.
    pub ended: Option<u64>,
    task: Task,
}

/// What an instance does on a document away from the UI, and what it's lent.
pub(crate) struct Task {
    work: Work,
    reads: Reads,
    /// What it's given of what the user picked and of views, by the plugin's
    /// names.
    given: BTreeMap<String, Given>,
    /// What the app says about the scene: for a job, what it said in the call
    /// that asked for it.
    seen: Seen,
}

/// The call that does a [`Task`].
enum Work {
    /// `jobs.run-job`.
    Job { job: String, input: Vec<u8> },
    /// `commands.run`.
    Command { command: String, values: LentParams },
}

impl Task {
    /// Runs command `command` with `values`, on what `active` is.
    pub(crate) fn command(command: String, values: LentParams, active: ActiveObject) -> Self {
        Self {
            work: Work::Command { command, values },
            reads: Reads::ALL,
            given: BTreeMap::new(),
            seen: Seen {
                active,
                ..Seen::default()
            },
        }
    }
}

impl JobRequest {
    /// Keeps `given` for the job as `name`.
    fn give(&mut self, name: String, given: Given) -> Result<(), String> {
        let kept = &mut self.task.given;
        if kept.contains_key(&name) {
            Err(format!("the job was given something as {name:?} already"))
        } else if kept.len() >= MAX_GIVEN {
            Err(format!("a job is given at most {MAX_GIVEN} things"))
        } else {
            kept.insert(name, given);
            Ok(())
        }
    }
}

/// The most picks, files to save and views a job is given.
const MAX_GIVEN: usize = 16;

/// What a job reads of the document that it has to ask for, as copying it
/// may take long.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reads {
    /// The higher SH coefficients.
    pub sh_rest: bool,
    /// The layers' meshes.
    pub meshes: bool,
}

impl Reads {
    const ALL: Self = Self {
        sh_rest: true,
        meshes: true,
    };
}

/// What a job asked for: its actions and edits, and the result it handed
/// back (empty if none).
pub(crate) type Asked = (Vec<Action>, Vec<Labeled>, Vec<u8>);

/// A store's part in jobs.
pub(crate) struct JobState {
    /// The plugin exports `jobs`, so a job it asks for can be run.
    exported: bool,
    /// A call that may ask for a job is running.
    open: bool,
    /// The job it asked for.
    request: Option<JobRequest>,
    /// Where the running job's progress goes, in a job's own store.
    pub(crate) progress: Option<Progress>,
    /// A job's store: what it asked to read.
    reads: Option<Reads>,
    /// A job's store: the result it handed back (`hand-back`).
    handed: Vec<u8>,
    /// A job's store: what it was given ([`Task::given`]).
    given: BTreeMap<String, Given>,
    /// The running command's values, in the store of its run.
    pub(crate) values: Option<LentParams>,
}

impl JobState {
    pub(crate) fn new(exported: bool) -> Self {
        Self {
            exported,
            open: false,
            request: None,
            progress: None,
            reads: None,
            handed: Vec::new(),
            given: BTreeMap::new(),
            values: None,
        }
    }

    /// Why there's nothing given as `name`.
    fn nothing_given(&self, name: &str) -> String {
        match self.progress {
            None => "what a job is given can only be read during `run-job`".into(),
            Some(_) => format!("the job wasn't given {name:?}, or has taken it"),
        }
    }

    /// What `document.sh-rest` and `layer.meshes` read: everything but in a
    /// job that didn't ask for it. (The contract gives such a job a document
    /// without it; its snapshot has it, so it's hidden.)
    pub(crate) fn reads(&self) -> Reads {
        self.reads.unwrap_or(Reads::ALL)
    }
}

impl Host for State {
    fn start_job(
        &mut self,
        name: String,
        job: String,
        input: Vec<u8>,
    ) -> HostResult<Resource<AskedJob>> {
        let state = &mut self.job;
        Ok(if !state.exported {
            Err("the plugin doesn't export `jobs`".into())
        } else if !state.open {
            Err(concat!(
                "jobs can only be started from ",
                crate::asking_calls!(),
                " and ",
                crate::tool_calls!()
            )
            .into())
        } else if state.request.is_some() {
            Err("a job was started already in this call".into())
        } else {
            state.request = Some(JobRequest {
                name,
                ended: None,
                task: Task {
                    work: Work::Job { job, input },
                    reads: Reads::default(),
                    given: BTreeMap::new(),
                    seen: self.seen,
                },
            });
            Ok(Resource::new_own(0))
        })
    }

    fn hand_back(&mut self, result: Vec<u8>) -> HostResult {
        let state = &mut self.job;
        Ok(if state.progress.is_none() || state.values.is_some() {
            Err("results can only be handed back during `run-job`".into())
        } else {
            state.handed = result;
            Ok(())
        })
    }

    fn warn(&mut self, message: String, details: Option<String>) -> HostResult {
        let longer = |text: &str, max| text.chars().count() > max;
        Ok(if self.job.progress.is_none() {
            Err("a warning can only be given during `run-job` or `commands.run`".into())
        } else if longer(&message, MAX_NOTICE) {
            Err(format!("a warning over {MAX_NOTICE} characters"))
        } else if details.as_deref().is_some_and(|d| longer(d, MAX_DETAILS)) {
            Err(format!("a warning's details over {MAX_DETAILS} characters"))
        } else {
            let bytes = message.len() + details.as_ref().map_or(0, String::len);
            let message = Message {
                text: message,
                details,
            };
            self.edit.push_action(Action::Warn(message), bytes)
        })
    }

    fn given(&mut self, name: String) -> HostResult<Resource<PickedFiles>> {
        let files = match self.job.given.get(&name) {
            Some(Given::Files(files)) => files.clone(),
            Some(other) => return Ok(Err(other.not_that(&name))),
            None => return Ok(Err(self.job.nothing_given(&name))),
        };
        Ok(Ok(self.table.push(files)?))
    }

    fn given_target(&mut self, name: String) -> HostResult<Resource<Saving>> {
        let target = match self.job.given.get(&name) {
            Some(Given::Target(target)) => target.clone(),
            Some(other) => return Ok(Err(other.not_that(&name))),
            None => return Ok(Err(self.job.nothing_given(&name))),
        };
        // Once: two handles would each hold a part of the file.
        self.job.given.remove(&name);
        let saving = Saving::new(target, &self.builders);
        Ok(Ok(self.table.push(saving)?))
    }

    fn given_views(&mut self, name: String) -> HostResult<Resource<DrawnViews>> {
        let views = match self.job.given.get(&name) {
            Some(Given::Views(views)) => views.clone(),
            Some(other) => return Ok(Err(other.not_that(&name))),
            None => return Ok(Err(self.job.nothing_given(&name))),
        };
        Ok(Ok(self.table.push(views)?))
    }
}

impl State {
    /// The job the running call asked for.
    fn asked_job(&mut self) -> engine::Result<&mut JobRequest> {
        if !self.job.open {
            return Err(format_err!(
                "a `job` is only valid during the call that asked for it"
            ));
        }
        self.job
            .request
            .as_mut()
            .ok_or_else(|| format_err!("no job was asked for in this call"))
    }
}

impl HostJob for State {
    fn set_sh_rest(&mut self, _: Resource<AskedJob>, on: bool) -> engine::Result<()> {
        self.asked_job()?.task.reads.sh_rest = on;
        Ok(())
    }

    fn set_meshes(&mut self, _: Resource<AskedJob>, on: bool) -> engine::Result<()> {
        self.asked_job()?.task.reads.meshes = on;
        Ok(())
    }

    fn ask_ended(&mut self, _: Resource<AskedJob>) -> HostResult<u64> {
        if !self.requests.answering {
            return Ok(Err("the plugin doesn't export `answering`".into()));
        }
        let ended = self.asked_job()?.ended;
        if ended.is_some() {
            return Ok(Err("its end was asked for already".into()));
        }
        let id = self.requests.new_id();
        self.asked_job()?.ended = Some(id);
        Ok(Ok(id))
    }

    fn give(
        &mut self,
        _: Resource<AskedJob>,
        name: String,
        files: Resource<PickedFiles>,
    ) -> HostResult {
        let files = self.table.get(&files)?.clone();
        Ok(self.asked_job()?.give(name, Given::Files(files)))
    }

    fn give_target(
        &mut self,
        _: Resource<AskedJob>,
        name: String,
        target: Resource<Saving>,
    ) -> HostResult {
        let target = match self.table.delete(target)?.unwritten() {
            Ok(target) => target,
            Err(why) => return Ok(Err(why)),
        };
        Ok(self.asked_job()?.give(name, Given::Target(target)))
    }

    fn give_views(
        &mut self,
        _: Resource<AskedJob>,
        name: String,
        views: Resource<DrawnViews>,
    ) -> HostResult {
        let views = self.table.get(&views)?.clone();
        Ok(self.asked_job()?.give(name, Given::Views(views)))
    }

    fn drop(&mut self, _: Resource<AskedJob>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostProgress for State {
    fn report(&mut self, _: Resource<LentProgress>, fraction: f32) -> engine::Result<()> {
        let progress = self.job.progress.as_ref();
        let progress = progress.ok_or_else(|| format_err!("no job is running"))?;
        #[cfg(target_arch = "wasm32")]
        crate::calls::worker::wanted()?;
        if fraction.is_finite() {
            // Cancelling is checked by the clock natively (see
            // `Template::run_job`), and on the web above.
            let _ = progress.set(fraction.clamp(0.0, 1.0));
        }
        Ok(())
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentProgress>) -> engine::Result<()> {
        Ok(())
    }
}

/// Calls `f` (one of [`crate::asking_calls`] or [`crate::tool_calls`]) with
/// `start-job` allowed. A job it asks for is kept in the store for [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> HostResult<R>,
) -> HostResult<R> {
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

/// Readies `store` for a call that does `task`, whose progress goes to
/// `progress`.
fn lend(store: &mut Store<State>, task: &Task, progress: Option<Progress>) {
    let state = store.data_mut();
    state.job.progress = progress;
    state.job.reads = Some(task.reads);
    state.job.given.clone_from(&task.given);
    state.seen = task.seen;
    if let Work::Command { values, .. } = &task.work {
        state.job.values = Some(values.clone());
        state.edit.document_only = true;
    }
}

/// Does `work` with an instance's `jobs` or `commands` exports, in its
/// `store` ([`lend`]) and with `doc` lent to it: what it asked for.
fn do_work(
    store: &mut Store<State>,
    (jobs, commands): (Option<&jobs::Guest>, Option<&commands::Guest>),
    work: &Work,
    doc: &Snapshot,
) -> HostResult<Asked> {
    let (lent, progress) = (Resource::new_borrow(0), Resource::new_borrow(0));
    let done = host::DOCUMENT.set(doc, || {
        edit::allowing(store, |store| match work {
            Work::Job { job, input } => match jobs {
                Some(guest) => engine::now(guest.call_run_job(store, job, input, lent, progress)),
                None => Ok(Err("the plugin has no jobs".into())),
            },
            Work::Command { command, .. } => match commands {
                Some(guest) => {
                    let values = Resource::new_borrow(0);
                    engine::now(guest.call_run(store, command, values, lent, progress))
                }
                None => Ok(Err("the plugin has no commands".into())),
            },
        })
    })?;
    Ok(done.map(|()| (edit::take_actions(store), edit::take(store), handed(store))))
}

/// Does `task` on a side instance (`side.rs`), with `doc` lent to it.
#[cfg(wcmp)]
pub(crate) fn run_on(
    side: &mut crate::side::Side,
    task: &Task,
    doc: &Snapshot,
    progress: Option<Progress>,
) -> HostResult<Asked> {
    let crate::side::Side {
        store,
        jobs,
        commands,
        ..
    } = side;
    lend(store, task, progress);
    do_work(store, (jobs.as_ref(), commands.as_ref()), &task.work, doc)
}

/// The result a job handed back, taken.
fn handed(store: &mut Store<State>) -> Vec<u8> {
    std::mem::take(&mut store.data_mut().job.handed)
}

/// The job the last call asked for, if any.
pub(crate) fn take(store: &mut Store<State>) -> Option<JobRequest> {
    store.data_mut().job.request.take()
}

/// Hands the app `request` to run in the background, on a snapshot of the
/// document; its GPU work and result are handed back to `after`. The
/// handle follows the job.
pub(crate) fn start(
    ctx: &mut EditorContext<'_>,
    template: &Arc<Template>,
    request: JobRequest,
    after: &AfterJobs,
) -> JobHandle {
    let doc = ctx.document().snapshot();
    let template = Arc::clone(template);
    let name = request.name.clone();
    let after = after.sender();
    // `move`: the closure owns the snapshot, the template, the request and
    // the sender, as it must to go to another thread.
    ctx.run_job(name, move |progress| {
        template.run_job(request, doc, progress, after)
    })
}

impl Template {
    /// Runs the job `request` asks for on `doc`, on this thread.
    fn run_job(
        &self,
        request: JobRequest,
        doc: Snapshot,
        progress: &Progress,
        after: mpsc::Sender<Ended>,
    ) -> Result<JobOutput, JobError> {
        let JobRequest { name, ended, task } = request;
        let asked = self.run_task(task, doc, progress)?;
        let (output, gpu, result) = output(&name, asked);
        if gpu.is_empty() && ended.is_none() {
            return Ok(output);
        }
        let ended = Ended {
            ended,
            gpu,
            // Without its end asked for, nothing reads it.
            result: if ended.is_some() { result } else { Vec::new() },
        };
        // Dropped if the plugin has gone meanwhile.
        Ok(output.hand_back(move || drop(after.send(ended))))
    }

    /// Runs the command named `name` that `task` is on `doc`, on this
    /// thread. It has no GPU work for the plugin's frame hook: asking for
    /// some fails (`EditState::document_only`).
    pub(crate) fn run_command(
        &self,
        name: &str,
        task: Task,
        doc: Snapshot,
        progress: &Progress,
    ) -> Result<JobOutput, JobError> {
        let asked = self.run_task(task, doc, progress)?;
        Ok(output(name, asked).0)
    }

    /// Does `task` on the plugin's worker for jobs (`lane.rs`), or natively
    /// in its side instance (`side.rs`), with `doc` lent to it. No time
    /// limit, as on wasmtime; one cancelled on a worker is given up.
    #[cfg(wcmp)]
    fn run_task(&self, task: Task, doc: Snapshot, progress: &Progress) -> Result<Asked, JobError> {
        let call = crate::call::Call::Task {
            task: Box::new(task),
            doc,
        };
        let asked = self
            .call(call, Some(progress))
            .and_then(crate::call::Return::into_asked);
        match asked {
            _ if progress.is_cancelled() => Err(JobError::Cancelled),
            asked => Ok(asked?),
        }
    }

    /// Does `task` in a fresh instance, on this thread, with `doc` lent to
    /// it.
    #[cfg(not(wcmp))]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "on wcmp they're sent to another thread"
    )]
    fn run_task(&self, task: Task, doc: Snapshot, progress: &Progress) -> Result<Asked, JobError> {
        let run = || -> HostResult<Asked> {
            let mut store = self.store();
            lend(&mut store, &task, Some(progress.clone()));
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
            let jobs = match &self.jobs {
                Some(indices) => Some(indices.load(&mut store, &instance)?),
                None => None,
            };
            let commands = match &self.commands {
                Some(indices) => Some(indices.load(&mut store, &instance)?),
                None => None,
            };
            let guests = (jobs.as_ref(), commands.as_ref());
            do_work(&mut store, guests, &task.work, &doc)
        };
        match run() {
            _ if progress.is_cancelled() => Err(JobError::Cancelled),
            Err(trap) => {
                let why = format!("{trap:#}");
                log::error!("{}: {why}", self.name);
                Err(Message::new("The plugin stopped.").with_details(why).into())
            }
            Ok(asked) => Ok(asked?),
        }
    }
}

/// What a finished job or command named `name` comes to: its edits and
/// selections as one undoable edit, with its last status and warning as the
/// messages; and apart, its GPU work in the order asked, to do once the edit
/// is made, and its result.
fn output(name: &str, (actions, edits, result): Asked) -> (JobOutput, Vec<Action>, Vec<u8>) {
    let outcome = edit::outcome(name, actions, edits);
    let output = JobOutput {
        joins: outcome.edit.as_ref().is_some_and(|e| e.joins),
        edit: outcome
            .edit
            .map(|Labeled { label, edit, .. }| (label, edit)),
        message: outcome.status.unwrap_or_else(|| format!("{name} done.")),
        warning: outcome.warning,
        ..Default::default()
    };
    (output, outcome.gpu, result)
}
