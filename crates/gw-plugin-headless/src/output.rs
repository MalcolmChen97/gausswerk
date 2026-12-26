//! What background work ends with: an edit, a message, splats to train on
//! the GPU first, or why it failed.

use gw_core::progress::{Cancelled, Progress};
use gw_core::views::ViewCamera;
use gw_core::{Edit, SplatCloud};

use crate::Message;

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
    /// `edit` joins the last undo step ([`gw_core::Named::joins`]): for a
    /// job started in answer to an edit.
    pub joins: bool,
    /// Shown in a notice, e.g. "Filled 120 cells". Empty, a job that makes no
    /// edit ends without one: another goes on from what it hands back.
    pub message: String,
    /// What it left out or couldn't do as asked, though it's done (files
    /// that didn't read): shown beside `message` in a warning of its own,
    /// which stays until closed.
    pub warning: Option<Message>,
    /// Hands the job's result to the plugin on the UI thread once `edit` is
    /// made; set it with [`JobOutput::hand_back`].
    pub hand_back: Option<HandBack>,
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
/// splats, in their order, in the background like a `Job`'s work (with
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

/// What a finished job hands back to the plugin that started it, run on the
/// UI thread right after the job's edit ([`JobOutput::hand_back`]). It gets
/// no editor context: what the plugin does about the job's end with one
/// (GPU work, the environment) it does in `answered`, asked for with
/// `Request::JobEnded`.
pub type HandBack = Box<dyn FnOnce() + Send + 'static>;

impl JobOutput {
    /// Makes `edit`, named `name` in the history.
    pub fn edit(name: impl Into<String>, edit: Edit) -> Self {
        Self {
            edit: Some((name.into(), edit)),
            ..Default::default()
        }
    }

    /// Has `f` run on the UI thread once the job's edit is made, to hand
    /// the job's result to the plugin, e.g. `.hand_back(move ||
    /// slot.put(result))` with the kit's `Slot`: the panel or tool that
    /// started the job reads it there, without a lock a worker could hold.
    /// To act on the job's end with the editor's context, ask for
    /// `Request::JobEnded`: its answer comes after `f` has run.
    pub fn hand_back(self, f: impl FnOnce() + Send + 'static) -> Self {
        Self {
            hand_back: Some(Box::new(f)),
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
    /// `JobHandle::cancel` was called (or the app had to drop the job).
    Cancelled,
    /// Why, for the user: what went wrong and what to do. What the headline
    /// leaves out (a path, an error's code) goes in the details
    /// ([`Message::with_details`]). Text converts into one:
    /// `Err("..".into())`.
    Failed(Message),
}

/// Lets a job bail out of a cancelled [`Progress`] with `?`: the `?` operator
/// converts error types through `From`.
impl From<Cancelled> for JobError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<Message> for JobError {
    fn from(message: Message) -> Self {
        Self::Failed(message)
    }
}

impl From<String> for JobError {
    fn from(message: String) -> Self {
        Self::Failed(message.into())
    }
}

impl From<&str> for JobError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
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

/// How to train splats on the GPU against views, so that drawn together
/// they look like what the views show: where splats overlap their colors
/// and opacities settle, and edges and silhouettes sharpen. A
/// `BakeFinish` asks for it after its `then`, against views of the mesh
/// layer lit as the splats are baked (the job's message says how close the
/// splats came, on the views held out of the training); a [`crate::RefinePart`]
/// against views of other splats. `gw_plugin_kit::views` picks cameras.
///
/// Build it from [`RefineRequest::new`] with the struct update syntax,
/// `RefineRequest { steps: 300, ..RefineRequest::new(cameras) }`, so that
/// fields added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct RefineRequest {
    /// Where the views are drawn from: perspective cameras, any number
    /// (only the cameras are kept, so each step can have a fresh one).
    /// Once there are 8, one in eight, at most 32, is held out of the
    /// training, to measure the result on.
    pub cameras: Vec<ViewCamera>,
    /// Training steps, one view each.
    pub steps: usize,
}

impl RefineRequest {
    /// Views from `cameras`, and 600 steps.
    pub fn new(cameras: Vec<ViewCamera>) -> Self {
        Self {
            cameras,
            steps: 600,
        }
    }
}
