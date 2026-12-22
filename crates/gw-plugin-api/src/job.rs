//! Background jobs: long edits (filling holes, baking meshes) that run while
//! the UI stays responsive. Natively and in the threaded web build a job
//! runs on a worker; in the single-threaded web build it runs on the UI
//! thread a frame after it was asked for, so its progress shows first.
//!
//! One job runs at a time, and the document can't be edited meanwhile, so
//! the job's result still fits the document it was computed from.

use std::sync::{Arc, Mutex};

use gw_core::progress::{Cancelled, Progress, Span};
use gw_core::views::{ViewCamera, ViewImage, ViewOutput};
use gw_core::{Edit, SplatCloud};

use crate::{Message, RefineRequest};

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
    /// Shown in a notice, e.g. "Filled 120 cells".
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

/// What a finished job hands back to the plugin that started it, run on the
/// UI thread right after the job's edit ([`JobOutput::hand_back`]). It gets
/// no editor context: what the plugin does about the job's end with one
/// (GPU work, the environment) it does in `answered`, asked for with
/// [`crate::Request::JobEnded`].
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
    /// [`crate::Request::JobEnded`]: its answer comes after `f` has run.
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
    /// [`JobHandle::cancel`] was called (or the app had to drop the job).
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

/// What [`crate::EditorContext::run_view_job`] draws: the splats seen from
/// `cameras`, as `output` says. They're drawn as captured: placed and
/// cropped as in the viewport, but without the scene's relighting, exposure,
/// contact shadows, tints, previews or [`crate::EditorContext::set_splat_colors`].
/// [`ViewOutput::Shown`] draws the whole scene as the viewport shows it
/// instead, lit, with its meshes: of the fields below, only `cameras`,
/// `layers`, `mip_filter` and `max_sh_degree` apply to it.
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
/// [`crate::EditorContext::run_view_job`] behind one trait object, so that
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

    /// Work to start in the background before the views are drawn, which
    /// [`ViewSink::view`] then hands them to as they come; `None` (the
    /// default) when the work waits for them all ([`ViewSink::finish`]).
    /// The app asks once, at the start, and only where work can run beside
    /// the UI thread. After `Some`, it drops the sink once the last view
    /// is handed over, which ends the work's views, instead of calling
    /// `finish`.
    fn start(&mut self) -> Option<ViewWork> {
        None
    }

    /// Whether the sink takes more views now: the app draws none until it
    /// does, so views don't pile up ahead of work that's slower than
    /// drawing them. Called on the UI thread, once a frame.
    fn ready(&mut self) -> bool {
        true
    }

    /// Whether the work runs on the UI thread, polled through
    /// [`ViewSink::poll_finish`], instead of [`ViewSink::finish`] in the
    /// background.
    fn on_ui(&self) -> bool {
        false
    }

    /// For a sink [`ViewSink::on_ui`]: called on the UI thread once a
    /// frame while its views are drawn and after; `Some` ends the job.
    fn poll_finish(&mut self) -> Option<Result<JobOutput, JobError>> {
        None
    }
}

/// Work on views that must be done on the UI thread, a view at a time, and
/// that ends in its own time: for what only that thread may touch, such as
/// the browser's video encoder, whose output comes back through the page's
/// events ([`crate::EditorContext::run_view_job_on_ui`]). Keep each call short:
/// the interface waits for it.
pub trait ViewsOnUi: Send + 'static {
    /// View `index` is back; they come in the cameras' order. An error ends
    /// the job.
    fn view(&mut self, index: usize, image: ViewImage) -> Result<(), JobError>;

    /// Whether it takes more views now: the app draws none until it does.
    fn ready(&mut self) -> bool {
        true
    }

    /// Called once a frame after the last view was handed over, until it
    /// returns the job's output.
    fn finish(&mut self) -> Option<Result<JobOutput, JobError>>;
}

/// Work a [`ViewSink`] starts before its views are drawn
/// ([`ViewSink::start`]), run in the background.
pub type ViewWork = Box<dyn FnOnce(Span<'_>) -> Result<JobOutput, JobError> + Send + 'static>;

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
        let kept = kept.ok_or_else(|| JobError::from("A view didn't come back."))?;
        work(kept, progress)
    }
}

/// The sink of [`crate::EditorContext::run_view_job`].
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

/// How many views a stream's sink hands on ahead of its work.
const STREAM_AHEAD: usize = 4;

/// The views of [`crate::EditorContext::run_view_stream`] as they come, in the
/// cameras' order: an iterator of each view's index and image that waits
/// for the next one to be drawn. It ends after the last; if the views stop
/// before it (the job was cancelled, or a view couldn't be drawn), it
/// yields an error first.
pub struct ViewStream {
    from: StreamFrom,
    next: usize,
    len: usize,
    stopped: bool,
}

enum StreamFrom {
    /// Drawn beside the work, handed over one by one.
    Channel(std::sync::mpsc::Receiver<ViewImage>),
    /// Drawn before it, all held.
    Held(std::vec::IntoIter<ViewImage>),
}

impl ViewStream {
    /// How many views there are: one per camera of the request.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Iterator for ViewStream {
    type Item = Result<(usize, ViewImage), JobError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == self.len || self.stopped {
            return None;
        }
        let image = match &mut self.from {
            // The work runs on a thread of its own here, which may wait.
            StreamFrom::Channel(views) => views.recv().ok(),
            StreamFrom::Held(views) => views.next(),
        };
        let Some(image) = image else {
            self.stopped = true;
            return Some(Err(JobError::from("A view didn't come back.")));
        };
        self.next += 1;
        Some(Ok((self.next - 1, image)))
    }
}

/// [`ViewSink`] for [`crate::EditorContext::run_view_stream`]: views are handed
/// on in the cameras' order (they may come back out of it), through a
/// channel to work started beforehand, or held for work run after.
struct StreamSink<Work> {
    work: Option<Work>,
    len: usize,
    /// Views back but not handed on yet, by index.
    back: std::collections::BTreeMap<usize, ViewImage>,
    /// The next view to hand on.
    next: usize,
    /// To the work, once it's started.
    to: Option<std::sync::mpsc::SyncSender<ViewImage>>,
    /// For the work, while it isn't.
    held: Vec<ViewImage>,
}

impl<Work> StreamSink<Work> {
    /// Hands on the views next in order, as many as the work takes.
    fn hand_on(&mut self) {
        use std::sync::mpsc::TrySendError;
        while let Some(image) = self.back.remove(&self.next) {
            match &self.to {
                Some(to) => match to.try_send(image) {
                    Ok(()) => {}
                    Err(TrySendError::Full(image)) => {
                        self.back.insert(self.next, image);
                        return;
                    }
                    // The work has ended: it doesn't need the views.
                    Err(TrySendError::Disconnected(_)) => {}
                },
                None => self.held.push(image),
            }
            self.next += 1;
        }
    }
}

impl<Work> ViewSink for StreamSink<Work>
where
    Work: FnOnce(ViewStream, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static,
{
    fn view(&mut self, index: usize, image: ViewImage) {
        if index >= self.next && index < self.len {
            self.back.insert(index, image);
        }
        self.hand_on();
    }

    fn finish(self: Box<Self>, progress: Span<'_>) -> Result<JobOutput, JobError> {
        let StreamSink {
            work, len, held, ..
        } = *self;
        let work = work.ok_or_else(|| JobError::from("The work has run already."))?;
        let views = ViewStream {
            from: StreamFrom::Held(held.into_iter()),
            next: 0,
            len,
            stopped: false,
        };
        work(views, progress)
    }

    fn start(&mut self) -> Option<ViewWork> {
        let work = self.work.take()?;
        let (to, from) = std::sync::mpsc::sync_channel(STREAM_AHEAD);
        self.to = Some(to);
        let views = ViewStream {
            from: StreamFrom::Channel(from),
            next: 0,
            len: self.len,
            stopped: false,
        };
        Some(Box::new(move |progress| work(views, progress)))
    }

    fn ready(&mut self) -> bool {
        self.hand_on();
        !self.back.contains_key(&self.next)
    }
}

/// The sink of [`crate::EditorContext::run_view_stream`].
pub(crate) fn stream_sink(
    views: usize,
    work: impl FnOnce(ViewStream, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static,
) -> Box<dyn ViewSink> {
    Box::new(StreamSink {
        work: Some(work),
        len: views,
        back: std::collections::BTreeMap::new(),
        next: 0,
        to: None,
        held: Vec::new(),
    })
}

/// [`ViewSink`] for [`crate::EditorContext::run_view_job_on_ui`]: views handed to
/// the work in the cameras' order as they come.
struct UiSink<Work> {
    work: Work,
    len: usize,
    /// Views back before one ahead of them, by index.
    back: std::collections::BTreeMap<usize, ViewImage>,
    next: usize,
    /// What a view failed with, to end the job with.
    failed: Option<JobError>,
}

impl<Work: ViewsOnUi> ViewSink for UiSink<Work> {
    fn view(&mut self, index: usize, image: ViewImage) {
        if index >= self.next && index < self.len {
            self.back.insert(index, image);
        }
        while let Some(image) = self.back.remove(&self.next) {
            if self.failed.is_none()
                && let Err(e) = self.work.view(self.next, image)
            {
                self.failed = Some(e);
            }
            self.next += 1;
        }
    }

    fn finish(self: Box<Self>, _progress: Span<'_>) -> Result<JobOutput, JobError> {
        Err("This job's work runs on the UI thread.".into())
    }

    fn ready(&mut self) -> bool {
        self.failed.is_some() || self.work.ready()
    }

    fn on_ui(&self) -> bool {
        true
    }

    fn poll_finish(&mut self) -> Option<Result<JobOutput, JobError>> {
        if let Some(e) = self.failed.take() {
            return Some(Err(e));
        }
        if self.next < self.len {
            return None;
        }
        self.work.finish()
    }
}

/// The sink of [`crate::EditorContext::run_view_job_on_ui`].
pub(crate) fn ui_sink(views: usize, work: impl ViewsOnUi) -> Box<dyn ViewSink> {
    Box::new(UiSink {
        work,
        len: views,
        back: std::collections::BTreeMap::new(),
        next: 0,
        failed: None,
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
    /// Why it failed.
    Failed(Message),
    Cancelled,
}

impl JobOutcome {
    /// What to tell the user: the output's message, why it failed (without
    /// the details), or "Cancelled.".
    pub fn message(&self) -> &str {
        match self {
            Self::Done(message) => message,
            Self::Failed(message) => &message.text,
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

#[cfg(test)]
mod tests {
    use gw_core::views::ShownView;

    use super::*;

    fn view(shade: u8) -> ViewImage {
        ViewImage::Shown(ShownView {
            width: 1,
            height: 1,
            pixels: vec![[shade; 4]],
        })
    }

    fn shade(image: &ViewImage) -> u8 {
        match image {
            ViewImage::Shown(v) => v.pixels[0][0],
            _ => unreachable!("only shown views here"),
        }
    }

    /// What a test's work took of its views: each one's index and shade.
    type Took = std::sync::mpsc::Receiver<Vec<Result<(usize, u8), String>>>;

    /// A sink whose work sends what it took back through a channel.
    fn sink(views: usize) -> (Box<dyn ViewSink>, Took) {
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = stream_sink(views, move |stream, _| {
            let took = stream
                .map(|v| {
                    v.map(|(i, image)| (i, shade(&image)))
                        .map_err(|e| format!("{e:?}"))
                })
                .collect();
            let _ = tx.send(took);
            Ok(JobOutput::default())
        });
        (sink, rx)
    }

    /// Work on the UI thread that keeps the shades it was handed, and fails
    /// on a black view.
    struct Kept(Vec<(usize, u8)>);

    impl ViewsOnUi for Kept {
        fn view(&mut self, index: usize, image: ViewImage) -> Result<(), JobError> {
            match shade(&image) {
                0 => Err("black".into()),
                s => {
                    self.0.push((index, s));
                    Ok(())
                }
            }
        }

        fn finish(&mut self) -> Option<Result<JobOutput, JobError>> {
            let message = format!("{:?}", self.0);
            Some(Ok(JobOutput {
                message,
                ..Default::default()
            }))
        }
    }

    #[test]
    fn work_on_the_ui_thread_gets_the_views_in_order_and_ends_when_they_are_in() {
        let mut sink = ui_sink(3, Kept(Vec::new()));
        assert!(sink.on_ui());
        sink.view(1, view(10));
        assert!(sink.poll_finish().is_none(), "views are still to come");
        sink.view(0, view(5));
        sink.view(2, view(20));
        let output = sink.poll_finish().unwrap().unwrap();
        assert_eq!(output.message, "[(0, 5), (1, 10), (2, 20)]");

        // A view the work refuses ends the job at the next poll.
        let mut sink = ui_sink(3, Kept(Vec::new()));
        sink.view(0, view(0));
        assert!(sink.ready());
        assert!(matches!(sink.poll_finish(), Some(Err(JobError::Failed(m))) if m.text == "black"));
    }

    #[test]
    fn views_held_for_the_work_come_in_the_cameras_order() {
        let (mut sink, took) = sink(3);
        sink.view(2, view(20));
        sink.view(0, view(0));
        assert!(sink.ready());
        sink.view(1, view(10));
        let progress = Progress::default();
        sink.finish(progress.span(0.0, 1.0)).unwrap();
        let took = took.recv().unwrap();
        assert_eq!(took, [Ok((0, 0)), Ok((1, 10)), Ok((2, 20))]);
    }

    #[test]
    fn a_started_stream_holds_back_views_its_work_hasnt_taken() {
        let (mut sink, took) = sink(STREAM_AHEAD + 3);
        let work = sink.start().expect("a stream starts its work");
        // Nobody takes the views yet: those past the channel wait.
        for i in 0..STREAM_AHEAD + 2 {
            sink.view(i, view(i as u8));
        }
        assert!(!sink.ready(), "the channel is full");
        // The work takes them as they come; the sink, dropped before the
        // last view, stops its stream with an error.
        let progress = Progress::default();
        #[expect(
            clippy::disallowed_methods,
            reason = "a test, standing in for the app's worker thread"
        )]
        let worker = std::thread::spawn(move || work(progress.span(0.0, 1.0)).is_ok());
        while !sink.ready() {
            std::thread::yield_now();
        }
        drop(sink);
        assert!(worker.join().unwrap());
        let took = took.recv().unwrap();
        assert_eq!(took.len(), STREAM_AHEAD + 3);
        assert_eq!(
            took[STREAM_AHEAD + 1],
            Ok((STREAM_AHEAD + 1, STREAM_AHEAD as u8 + 1))
        );
        assert!(took.last().unwrap().is_err(), "the last view never came");
    }
}
