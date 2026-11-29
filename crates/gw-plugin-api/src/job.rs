//! Background jobs: long edits (filling holes, baking meshes) that run while
//! the UI stays responsive. Natively a job runs on a worker thread; on the
//! web, where threads are optional, it runs on the UI thread one frame after
//! it was asked for, so at least its progress is shown first.
//!
//! One job runs at a time, and the document can't be edited meanwhile, so
//! the job's result still fits the document it was computed from.

use std::sync::{Arc, Mutex};

use gw_core::progress::{Cancelled, Progress, Span};
use gw_core::views::{ViewCamera, ViewImage, ViewOutput};
use gw_core::{Command, Edit, SplatCloud};

use crate::{EditorContext, RefineRequest};

/// What a finished job hands back to the app. Build it with
/// [`JobOutput::edit`] or the struct update syntax,
/// `JobOutput { message, ..JobOutput::edit(name, edit) }`, so that fields
/// added later get their defaults.
#[derive(Default)]
pub struct JobOutput {
    /// An edit to make through the undo history, and its name there. It's
    /// made against the document as it was when the job started, which
    /// can't be edited while a job runs.
    pub edit: Option<(String, Edit)>,
    /// A command to run through the undo history: the older way of handing
    /// over an edit, being replaced by `edit`.
    pub command: Option<Box<dyn Command>>,
    /// Shown in the status bar, e.g. "Filled 120 cells".
    pub message: String,
    /// What to do on the UI thread once `edit` is made; set it with
    /// [`JobOutput::then`].
    pub follow_up: Option<FollowUp>,
    /// Splats to train on the GPU before the job ends, whose `then` makes
    /// the job's output in this one's place; set it with
    /// [`JobOutput::refine`].
    pub refine: Option<SplatRefine>,
}

/// Training splats on the GPU against views of other splats, so that drawn
/// together they look like those: where they overlap their colors and
/// opacities settle, and edges and silhouettes sharpen. A job's work asks
/// for it with [`JobOutput::refine`]; Decimate refines its merged splats
/// against views of the splats before merging.
///
/// `#[non_exhaustive]`: build it with [`SplatRefine::new`].
#[non_exhaustive]
pub struct SplatRefine {
    /// What to train, one after another: each its own splats, views and
    /// space.
    pub parts: Vec<RefinePart>,
    /// The share of the job's progress the training runs over (from, to):
    /// the work reports up to the first, and `then` from the second on.
    pub progress: [f32; 2],
    pub then: RefineThen,
}

/// Makes a refined job's output from what each of its parts made of its
/// splats, in their order, in the background like a [`Job`]'s work (with
/// the rest of the job's progress to report to). A refine it asks for in
/// turn fails the job.
pub type RefineThen =
    Box<dyn FnOnce(Vec<Refined>, &Progress) -> Result<JobOutput, JobError> + Send + 'static>;

/// Splats to train, and what they're to look like: other splats, drawn as
/// they are (no layer transform, color adjustment, crop or relighting)
/// from the request's cameras, in the same space as the splats. Trained
/// splats keep their SH degree.
///
/// `#[non_exhaustive]`: build it with [`RefinePart::new`].
#[non_exhaustive]
pub struct RefinePart {
    pub splats: SplatCloud,
    pub target: SplatCloud,
    pub request: RefineRequest,
}

impl RefinePart {
    /// `splats` trained against views of `target` as `request` says.
    pub fn new(splats: SplatCloud, target: SplatCloud, request: RefineRequest) -> Self {
        Self {
            splats,
            target,
            request,
        }
    }
}

/// What a [`RefinePart`]'s training made of its splats.
#[non_exhaustive]
pub struct Refined {
    /// The splats left visible: those trained fainter than the renderer
    /// draws are left out.
    pub splats: SplatCloud,
    /// Each one's index in the part's splats.
    pub kept: Vec<u32>,
    /// How close the splats came to the views, before and after training:
    /// PSNR in dB over the views held out ([`RefineRequest::cameras`]),
    /// `None` when there were too few to hold any out.
    pub psnr: Option<[f64; 2]>,
}

impl Refined {
    /// What training `splats` made (for tests, and code that stands in for
    /// the app).
    pub fn new(splats: SplatCloud, kept: Vec<u32>, psnr: Option<[f64; 2]>) -> Self {
        Self { splats, kept, psnr }
    }
}

impl SplatRefine {
    /// Training `parts`, over the job's progress from 0.5 on, then `then`
    /// from 0.95.
    pub fn new(
        parts: Vec<RefinePart>,
        then: impl FnOnce(Vec<Refined>, &Progress) -> Result<JobOutput, JobError> + Send + 'static,
    ) -> Self {
        Self {
            parts,
            progress: [0.5, 0.95],
            then: Box::new(then),
        }
    }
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
    /// Makes `edit`, named `name` in the history.
    pub fn edit(name: impl Into<String>, edit: Edit) -> Self {
        Self {
            edit: Some((name.into(), edit)),
            ..Default::default()
        }
    }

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

    /// No edit yet: the app trains `refine`'s splats on the GPU, then its
    /// `then` makes the job's output.
    pub fn refine(refine: SplatRefine) -> Self {
        Self {
            refine: Some(refine),
            ..Default::default()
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

/// What [`EditorContext::run_view_job`] draws: the splats seen from
/// `cameras`, as `output` says. They're drawn as captured: placed and
/// cropped as in the viewport, but without the scene's relighting, exposure,
/// contact shadows, tints, previews or [`EditorContext::set_splat_colors`].
///
/// Build it from [`ViewRequest::new`] with the struct update syntax,
/// `ViewRequest { only_selected: true, ..ViewRequest::new(cameras, output) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewRequest {
    /// The cameras, one view each. Each must be 1 to 8192 pixels wide and
    /// high (more on most desktop GPUs, up to the device's texture limit).
    pub cameras: Vec<ViewCamera>,
    pub output: ViewOutput,
    /// The layers drawn: `None`, those the viewport shows; else these,
    /// shown or not.
    pub layers: Option<Vec<usize>>,
    /// Draw only the selected splats.
    pub only_selected: bool,
    /// Draw with the Mip filter, as the viewport does when
    /// [`crate::ViewSettings::mip_filter`] is on.
    pub mip_filter: bool,
    /// The highest spherical-harmonic degree drawn (0–3), for color.
    pub max_sh_degree: u32,
    /// The share of the job's progress drawing the views counts for (0–1);
    /// the work's [`Span`] covers the rest.
    pub progress_share: f32,
}

impl ViewRequest {
    /// The splats the viewport shows, seen from `cameras`: all of them, at
    /// full SH, without the Mip filter; drawing counts for a quarter of the
    /// job's progress.
    pub fn new(cameras: Vec<ViewCamera>, output: ViewOutput) -> Self {
        Self {
            cameras,
            output,
            layers: None,
            only_selected: false,
            mip_filter: false,
            max_sh_degree: 3,
            progress_share: 0.25,
        }
    }
}

/// What a [`ViewJob`] does with its views: the two closures of
/// [`EditorContext::run_view_job`] behind one trait object, so that
/// [`crate::ToolAction`] needn't name their types (each closure has a type
/// of its own). Called by the app.
pub trait ViewSink: Send {
    /// View `index` (of the request's cameras) is back. Runs on the UI
    /// thread.
    fn view(&mut self, index: usize, image: ViewImage);

    /// Every view is back: the job's work, in the background.
    ///
    /// `self: Box<Self>` lets a method of a boxed trait object consume it,
    /// as `FnOnce` closures inside must be.
    fn finish(self: Box<Self>, progress: Span<'_>) -> Result<JobOutput, JobError>;
}

/// [`ViewSink`] for a closure per view and one for the work.
struct Sink<T, Each, Work> {
    each: Each,
    work: Work,
    kept: Vec<Option<T>>,
}

impl<T, Each, Work> ViewSink for Sink<T, Each, Work>
where
    T: Send,
    Each: FnMut(usize, ViewImage) -> T + Send,
    Work: FnOnce(Vec<T>, Span<'_>) -> Result<JobOutput, JobError> + Send,
{
    fn view(&mut self, index: usize, image: ViewImage) {
        if index < self.kept.len() {
            self.kept[index] = Some((self.each)(index, image));
        }
    }

    fn finish(self: Box<Self>, progress: Span<'_>) -> Result<JobOutput, JobError> {
        let Sink { work, kept, .. } = *self;
        let kept: Option<Vec<T>> = kept.into_iter().collect();
        let kept = kept.ok_or_else(|| JobError::Failed("A view didn't come back.".into()))?;
        work(kept, progress)
    }
}

/// The sink of [`EditorContext::run_view_job`].
pub(crate) fn view_sink<T: Send + 'static>(
    views: usize,
    each: impl FnMut(usize, ViewImage) -> T + Send + 'static,
    work: impl FnOnce(Vec<T>, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static,
) -> Box<dyn ViewSink> {
    Box::new(Sink {
        each,
        work,
        kept: (0..views).map(|_| None).collect(),
    })
}

/// A job whose work needs views of the splats drawn first, a GPU step the
/// app runs ([`crate::ToolAction::RunViewJob`]).
pub struct ViewJob {
    /// What is being done; shown with the progress.
    pub name: String,
    pub handle: JobHandle,
    pub request: ViewRequest,
    pub sink: Box<dyn ViewSink>,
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
