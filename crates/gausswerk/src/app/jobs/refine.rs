//! A job's refine ([`SplatRefine`]): each part's splats trained on the GPU
//! against views of its target splats ([`SplatViews`]), a part at a time,
//! a few steps a frame, then the plugin's `then` in the background.

use eframe::{egui, egui_wgpu};
use gw_core::progress::Progress;
use gw_plugin_api::{JobError, JobHandle, JobOutput, RefinePart, RefineThen, Refined, SplatRefine};
use gw_render::train::{SplatViews, TrainJob, TrainSettings, Trained};

use super::Background;

pub(super) struct RefineTask {
    /// The parts not started yet, in order.
    parts: std::vec::IntoIter<RefinePart>,
    count: usize,
    /// The part being trained.
    training: Option<Training>,
    done: Vec<Refined>,
    progress: [f32; 2],
    then: Option<RefineThen>,
    /// `then` at work, and its own progress (0 to 1).
    finishing: Option<(Background<Result<JobOutput, JobError>>, Progress)>,
}

struct Training {
    job: TrainJob,
    views: SplatViews,
}

impl Drop for RefineTask {
    fn drop(&mut self) {
        // A cancelled job is dropped: `then` stops at its next check.
        if let Some((_, progress)) = &self.finishing {
            progress.cancel();
        }
    }
}

impl RefineTask {
    pub(super) fn new(refine: SplatRefine) -> Self {
        let SplatRefine {
            parts,
            progress,
            then,
            ..
        } = refine;
        Self {
            count: parts.len(),
            parts: parts.into_iter(),
            training: None,
            done: Vec::new(),
            progress,
            then: Some(then),
            finishing: None,
        }
    }

    pub(super) fn poll(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Option<Result<JobOutput, JobError>> {
        self.advance(ctx, render_state, handle)
            .map_err(JobError::Failed)
            .and_then(|done| done.map_or(Ok(None), |output| output.map(Some)))
            .transpose()
    }

    /// `Ok(None)` while it runs, `Ok(Some(..))` with `then`'s result.
    fn advance(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Result<Option<Result<JobOutput, JobError>>, String> {
        let [from, to] = self.progress;
        if let Some((work, progress)) = &mut self.finishing {
            let _ = handle.progress().span(to, 1.0).set(progress.fraction());
            let Some(done) = work.poll() else {
                return Ok(None);
            };
            return Ok(Some(done?.and_then(|output| {
                if output.refine.is_some() {
                    return Err("A refine's output asked for another refine.".into());
                }
                Ok(output)
            })));
        }
        let rs = render_state.ok_or("Refining needs the GPU renderer.")?;
        let Some(training) = &mut self.training else {
            let Some(part) = self.parts.next() else {
                let then = self
                    .then
                    .take()
                    .expect("taken once, when the parts are done");
                let done = std::mem::take(&mut self.done);
                let progress = Progress::default();
                let report = progress.clone();
                let work = Background::spawn(ctx, move || then(done, &report));
                self.finishing = Some((work, progress));
                return Ok(None);
            };
            let RefinePart {
                splats,
                target,
                request,
                ..
            } = part;
            let views = SplatViews::new(&rs.device, &rs.queue, &target, request.cameras)?;
            let settings = TrainSettings {
                steps: request.steps,
            };
            let job = TrainJob::new(&rs.device, &splats, views.cameras(), &settings)?;
            self.training = Some(Training { job, views });
            return Ok(None);
        };
        let Training { job, views } = training;
        let part = self.done.len() as f32;
        let fraction = (part + job.fraction()) / self.count.max(1) as f32;
        let _ = handle.progress().span(from, to).set(fraction);
        if let Some(Trained {
            cloud,
            kept,
            report,
        }) = job.step(&rs.device, &rs.queue, views)?
        {
            let measured =
                report.held_out > 0 && report.before.is_finite() && report.after.is_finite();
            let psnr = measured.then_some([report.before, report.after]);
            self.done.push(Refined::new(cloud, kept, psnr));
            self.training = None;
        }
        Ok(None)
    }
}
