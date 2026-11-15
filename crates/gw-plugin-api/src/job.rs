//! Background jobs: long edits (filling holes, baking meshes) that run while
//! the UI stays responsive. Natively a job runs on a worker thread; on the
//! web, where threads are optional, it runs on the UI thread one frame after
//! it was asked for, so at least its progress is shown first.
//!
//! One job runs at a time, and the document can't be edited meanwhile, so
//! the job's result still fits the document it was computed from.

use std::sync::{Arc, Mutex};

use gw_core::Command;
use gw_core::capture::depth::ViewMaps;
use gw_core::progress::{Cancelled, Progress, Span};

use crate::EditorContext;

/// What a finished job hands back to the app. Build it with the struct
/// update syntax, `JobOutput { command, message, ..Default::default() }`,
/// so that fields added later get their defaults.
#[derive(Default)]
pub struct JobOutput {
    /// An edit to run through the undo history.
    pub command: Option<Box<dyn Command>>,
    /// Shown in the status bar, e.g. "Filled 120 cells".
    pub message: String,
    /// What to do on the UI thread once `command` is made; set it with
    /// [`JobOutput::then`].
    pub follow_up: Option<FollowUp>,
}

/// Work a finished job leaves for the UI thread, run with the editor's
/// context right after the job's edit: what only the app can do, such as
/// GPU work ([`EditorContext::select_by_filter`],
/// [`EditorContext::set_splat_colors`]). The job's own thread has no
/// context to ask with.
///
/// `for<'a>` (a "higher-ranked" bound) says the closure takes a context of
/// any lifetime: the job is made long before the app knows what the
/// context it's handed will borrow, so it can't name one.
pub type FollowUp = Box<dyn for<'a> FnOnce(&mut EditorContext<'a>) + Send + 'static>;

impl JobOutput {
    /// Has `f` run with the editor's context once the job's edit is made,
    /// e.g. `.then(move |ctx| ctx.select_by_filter(filter, mode, label))`.
    /// The document is then as the job saw it, plus its edit: the app
    /// makes no edits while a job runs. What `f` asks for is done like a
    /// menu item's (a selection by filter is an undo step of its own).
    pub fn then(self, f: impl for<'a> FnOnce(&mut EditorContext<'a>) + Send + 'static) -> Self {
        Self {
            follow_up: Some(Box::new(f)),
            ..self
        }
    }
}

/// Why a job ended without output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobError {
    /// [`JobHandle::cancel`] was called (or the app had to drop the job).
    Cancelled,
    /// A message for the user.
    Failed(String),
}

/// Lets a job bail out of a cancelled [`Progress`] with `?`: the `?` operator
/// converts error types through `From`.
impl From<Cancelled> for JobError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<String> for JobError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for JobError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// The work of a job: a closure that runs once, possibly on another thread.
///
/// `Send` means it may be moved to another thread, and `'static` that it
/// borrows nothing from the caller, which may be gone by the time it runs:
/// it must own (`move`) everything it uses. Data from the document has to be
/// copied out first, as the Fill Holes plugin does with `FillSource::gather`
/// (`crates/plugins/fill/src/fill.rs`).
pub type JobWork = Box<dyn FnOnce(&Progress) -> Result<JobOutput, JobError> + Send + 'static>;

/// A job for the app to run ([`crate::ToolAction::RunJob`]).
pub struct Job {
    /// What is being done, e.g. "Fill Holes"; shown with the progress.
    pub name: String,
    pub handle: JobHandle,
    pub work: JobWork,
}

/// A job on a folder the user picks ([`crate::ToolAction::RunFolderJob`]).
pub struct FolderJob {
    /// What is being done, e.g. "Attach Capture"; shown with the progress.
    pub name: String,
    /// The folder dialog's title: what to pick.
    pub title: String,
    pub handle: JobHandle,
    pub work: FolderWork,
}

/// The work of a [`FolderJob`]: [`JobWork`] with the folder picked.
pub type FolderWork =
    Box<dyn FnOnce(std::path::PathBuf, &Progress) -> Result<JobOutput, JobError> + Send + 'static>;

/// How big a [`ViewDepthRequest`]'s maps are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapSize {
    /// Map pixels about this wide (world units) at each view's typical
    /// depth, e.g. a meshing lattice's cell.
    Cell(f32),
    /// This many pixels along each map's longer side.
    Pixels(u32),
}

/// Which of a capture's views a [`ViewDepthRequest`] renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewPick {
    All,
    /// Up to this many, evenly picked, anchored ones first
    /// (`gw_core::capture::depth::spread_views`).
    Spread(usize),
}

/// What [`ViewJob`] has the app render before its work runs: the splats'
/// surface depth from the views of a splat layer's capture
/// (`gw_core::capture`), as `gw_core::capture::depth::ViewMaps`.
///
/// Build it from [`ViewDepthRequest::new`] with the struct update syntax,
/// `ViewDepthRequest { priors: true, ..ViewDepthRequest::new(layer, size) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewDepthRequest {
    /// The splat layer whose capture's views are rendered.
    pub layer: usize,
    pub size: MapSize,
    pub views: ViewPick,
    /// Draw only the selected splats (else all visible ones).
    pub only_selected: bool,
    /// Draw only this layer's splats, shown or not, as its capture saw them
    /// (else every visible layer's).
    pub alone: bool,
    /// Add the views' depth priors where the splats show no surface
    /// (`ViewMap::prior`).
    pub priors: bool,
    /// Add the views' normal priors where there's a surface
    /// (`ViewMap::normals`).
    pub normals: bool,
}

impl ViewDepthRequest {
    /// Every view of `layer`'s capture, `size` big, drawing every visible
    /// splat, without priors.
    pub fn new(layer: usize, size: MapSize) -> Self {
        Self {
            layer,
            size,
            views: ViewPick::All,
            only_selected: false,
            alone: false,
            priors: false,
            normals: false,
        }
    }
}

/// The work of a [`ViewJob`], given the rendered maps and the part of the
/// job's progress left for it (rendering takes the first part).
pub type ViewWork =
    Box<dyn FnOnce(ViewMaps, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static>;

/// A job whose work needs a capture's views rendered first, a GPU step the
/// app runs ([`crate::ToolAction::RunViewJob`]).
pub struct ViewJob {
    pub name: String,
    pub handle: JobHandle,
    pub request: ViewDepthRequest,
    pub work: ViewWork,
}

/// How a job ended, as its [`JobHandle`] reports it.
///
/// `#[non_exhaustive]`: the app may come to end jobs in other ways, so a
/// `match` on it outside this crate needs a `_` arm. [`Self::message`]
/// covers every kind.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobOutcome {
    /// Finished; holds the output's message.
    Done(String),
    Failed(String),
    Cancelled,
}

impl JobOutcome {
    /// What to tell the user: the output's message, why it failed, or
    /// "Cancelled.".
    pub fn message(&self) -> &str {
        match self {
            Self::Done(message) | Self::Failed(message) => message,
            Self::Cancelled => "Cancelled.",
        }
    }
}

/// A view of a job for its starter (e.g. a panel showing its progress) and
/// the app. Clones share the same job.
#[derive(Clone, Debug, Default)]
pub struct JobHandle {
    progress: Progress,
    outcome: Arc<Mutex<Option<JobOutcome>>>,
}

impl JobHandle {
    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    /// The fraction done, as last reported.
    pub fn fraction(&self) -> f32 {
        self.progress.fraction()
    }

    /// Asks the job to stop. Its result is dropped even if it finishes anyway.
    pub fn cancel(&self) {
        self.progress.cancel();
    }

    /// Whether the job hasn't ended yet.
    pub fn is_running(&self) -> bool {
        self.outcome().is_none()
    }

    /// How the job ended, once it has.
    pub fn outcome(&self) -> Option<JobOutcome> {
        // A thread that panicked while holding the lock poisons it; the
        // value inside is still fine to read.
        self.outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Records how the job ended. Called by the app.
    pub fn finish(&self, outcome: JobOutcome) {
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    }
}
