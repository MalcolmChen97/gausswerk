//! For plugins' tests: a panel's, tool's or menu item's code run on a
//! session, and what it asks for done, without the app.

use gw_core::Named;
use gw_plugin_api::{
    Busy, CameraFocus, EditorContext, Job, JobError, JobOutcome, JobOutput, Message, Notice,
    ToolAction,
};

use crate::Session;

impl Session {
    /// Runs `plugin` with the context it gets in the app while nothing
    /// keeps edits from running, seen by the default camera, then does what
    /// it asked for ([`Self::perform`]). Returns what only the app can do.
    ///
    /// ```
    /// # use gw_core::{Document, Edit, SelectionMode, SplatCloud, Splats};
    /// # let mut cloud = SplatCloud::with_capacity(1, 0);
    /// # cloud.positions.push([0.0; 3]);
    /// # cloud.scales.push([0.0; 3]);
    /// # cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
    /// # cloud.opacities.push(0.0);
    /// # cloud.sh_dc.push([0.0; 3]);
    /// # let document = Document::new(cloud, "one");
    /// let mut session = gw_session::Session::default();
    /// session.open("one.ply".into(), document);
    /// // In a test, `|ctx| panel.run_action(ctx)` or `|ctx| item.run(ctx)`.
    /// let left = session.run(|ctx| {
    ///     let (splats, mode) = (Splats::All, SelectionMode::Set);
    ///     ctx.edit("Select All", Edit::Select { splats, mode });
    /// });
    /// assert!(left.is_empty());
    /// assert_eq!(session.document().unwrap().selected_count(), 1);
    /// assert!(session.undo());
    /// ```
    ///
    /// # Panics
    ///
    /// With no scene open, or as [`Self::perform`].
    pub fn run(&mut self, plugin: impl FnOnce(&mut EditorContext<'_>)) -> Vec<ToolAction> {
        self.count_states();
        self.shared.takes_soft = true;
        let camera = CameraFocus::default();
        let mut actions = Vec::new();
        let mut ctx = self
            .context(Busy::default(), camera, &mut actions)
            .expect("a scene is open");
        plugin(&mut ctx);
        self.perform(actions, camera)
    }

    /// Does what `actions`, asked for in a [`Self::context`] seen by
    /// `camera`, ask of the document, in order, as the app does after a
    /// frame: edits, transforms (with soft selection if it's on, as for a
    /// tool that offers it), and which layer, object and axes are active. A
    /// job runs here and now, and its edit is made. Returns the rest, which
    /// takes a window or a GPU, and a job's warning as the notice it's shown
    /// in.
    ///
    /// # Panics
    ///
    /// If an edit doesn't fit the document, or while that's shared
    /// ([`Self::share`]): the app says so in a notice, which a test would
    /// miss.
    pub fn perform(&mut self, actions: Vec<ToolAction>, camera: CameraFocus) -> Vec<ToolAction> {
        assert!(!self.is_saving(), "the document is shared: it can't change");
        self.shared.takes_soft = true;
        let free = Busy::default();
        let mut left = Vec::new();
        for action in actions {
            match action {
                ToolAction::Edit(named) => self.make(named),
                ToolAction::ReplaceEdit { key, named } => {
                    let name = named.name.clone();
                    self.replace(key, named)
                        .unwrap_or_else(|e| panic!("{name}: {e}"));
                }
                ToolAction::CommitTransform { delta, name } => {
                    self.commit_transform(name.as_str(), delta, camera.up_frame)
                        .unwrap_or_else(|e| panic!("{name}: {e}"));
                }
                ToolAction::SetActiveLayer(layer) => {
                    self.set_active_layer(layer, &free).expect("edits run");
                }
                ToolAction::SetActiveObject(object) => {
                    self.set_active_object(object, &free).expect("edits run");
                }
                ToolAction::SetLocalAxes(axes) => self.set_local_axes(axes),
                ToolAction::RunJob(job) => {
                    let warning = self.run_job(job);
                    left.extend(warning.map(|w| ToolAction::Notify(Notice::Warning, w)));
                }
                other => left.push(other),
            }
        }
        self.count_states();
        left
    }

    fn make(&mut self, named: Named) {
        let name = named.name.clone();
        self.apply(named).unwrap_or_else(|e| panic!("{name}: {e}"));
    }

    /// Runs `job` to its end on this thread, and makes its edit. Its handle
    /// says how it ended. Returns its warning, if it has one.
    fn run_job(&mut self, job: Job) -> Option<Message> {
        let mut warning = None;
        let outcome = match (job.work)(job.handle.progress()) {
            Ok(JobOutput {
                refine: Some(_), ..
            }) => JobOutcome::Failed("Training splats takes a GPU.".into()),
            Ok(output) => {
                if let (Some((name, edit)), Some(doc)) = (output.edit, self.document()) {
                    self.make(Named::new(name, edit, doc));
                }
                if let Some(hand_back) = output.hand_back {
                    hand_back();
                }
                warning = output.warning;
                JobOutcome::Done(output.message)
            }
            Err(JobError::Failed(why)) => JobOutcome::Failed(why),
            Err(JobError::Cancelled) => JobOutcome::Cancelled,
        };
        job.handle.finish(outcome);
        warning
    }
}
