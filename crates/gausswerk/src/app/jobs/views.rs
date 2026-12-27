//! View jobs: views of the splats drawn a few a frame and read back, then
//! the job's CPU work run with them.

use eframe::{egui, egui_wgpu};
use gw_core::Document;
use gw_plugin_api::{JobError, JobHandle, JobOutput, ViewJob, ViewOutput, ViewRequest, ViewSink};
use gw_render::views::{ShownScene, ViewRenders};
use gw_render::{FrameParams, SceneFrame};

use super::Background;
use crate::app::SceneSplats;
use crate::app::gpu_sync::layer_params;
use crate::viewport::ViewportResources;

/// Rendering readbacks in flight for a view job.
const VIEW_IN_FLIGHT: usize = 8;

/// Where a view job is.
enum ViewPhase {
    /// Drawing the views, a few a frame.
    Rendering(Box<ViewRendering>),
    /// The job's work, with what it kept of the views.
    Working(Background<Result<JobOutput, JobError>>),
    /// Between the two (for `std::mem::replace`).
    Done,
}

struct ViewRendering {
    render: ViewRenders,
    frame: FrameParams,
    /// For the scene as shown ([`ViewOutput::Shown`]): how it's drawn.
    scene: Option<SceneFrame>,
    sink: Box<dyn ViewSink>,
    /// The share of the job's progress drawing counts for.
    share: f32,
    /// Whether the sink was asked to start its work ([`ViewSink::start`]).
    asked: bool,
    /// The work it started, which takes the views as they come.
    started: Option<Background<Result<JobOutput, JobError>>>,
}

/// A [`ViewJob`]: its views drawn, then its work run with them.
pub(super) struct ViewTask {
    phase: ViewPhase,
}

impl ViewTask {
    pub(crate) fn new(
        rs: Option<&egui_wgpu::RenderState>,
        job: ViewJob,
        frame: FrameParams,
        scene: Option<SceneFrame>,
    ) -> Result<Self, String> {
        let ViewJob { request, sink, .. } = job;
        let Some(rs) = rs else {
            return Err("Drawing the views needs the GPU renderer.".into());
        };
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            return Err("The viewport isn't set up yet.".into());
        };
        let render = ViewRenders::new(
            &rs.device,
            &res.renderer,
            request.cameras,
            request.output,
            VIEW_IN_FLIGHT,
        )?;
        Ok(Self {
            phase: ViewPhase::Rendering(Box::new(ViewRendering {
                render,
                frame,
                scene,
                sink,
                share: request.progress_share.clamp(0.0, 1.0),
                asked: false,
                started: None,
            })),
        })
    }

    pub(crate) fn poll(
        &mut self,
        ctx: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        handle: &JobHandle,
    ) -> Option<Result<JobOutput, JobError>> {
        match &mut self.phase {
            ViewPhase::Rendering(r) => {
                if !std::mem::replace(&mut r.asked, true) {
                    r.started = start_work(ctx, &mut *r.sink, handle, r.share);
                }
                // Work that ends before its views ends the job.
                if let Some(work) = &mut r.started
                    && let Some(result) = work.poll()
                {
                    return Some(result.unwrap_or_else(|e| Err(e.into())));
                }
                if r.sink.on_ui() {
                    if let Some(result) = r.sink.poll_finish() {
                        return Some(result);
                    }
                    // What it waits for (the browser's events) doesn't
                    // wake the interface.
                    ctx.request_repaint();
                }
                // The views wait for the work to take those it was handed.
                if !r.sink.ready() {
                    ctx.request_repaint();
                    return None;
                }
                let Some(rs) = render_state else {
                    return Some(Err("Drawing the views needs the GPU renderer.".into()));
                };
                let done = {
                    let mut renderer = rs.renderer.write();
                    let Some(ViewportResources {
                        renderer,
                        splats,
                        scene,
                        ..
                    }) = renderer.callback_resources.get_mut::<ViewportResources>()
                    else {
                        return Some(Err("The viewport isn't set up yet.".into()));
                    };
                    // A scene just opened is still on its way to the GPU: the
                    // interface sends more of it every frame.
                    if splats.as_ref().is_some_and(|s| !s.is_whole()) {
                        return None;
                    }
                    let splats = splats.as_mut().and_then(SceneSplats::whole);
                    if let Some(scene_frame) = &r.scene {
                        let shown = ShownScene {
                            renderer,
                            splats,
                            scene,
                            frame: &r.frame,
                            scene_frame,
                        };
                        r.render.step_shown(&rs.device, &rs.queue, shown)
                    } else {
                        let Some(splats) = splats else {
                            return Some(Err("There are no splats to draw.".into()));
                        };
                        r.render
                            .step(&rs.device, &rs.queue, renderer, splats, &r.frame)
                    }
                };
                // Each view is handed over as it arrives, so the full images
                // aren't all held at once.
                for (i, image) in r.render.take_finished() {
                    r.sink.view(i, image);
                }
                let _ = handle
                    .progress()
                    .span(0.0, r.share)
                    .set(r.render.progress());
                // Work on the UI thread ends at a poll above.
                if !done || !r.sink.ready() || r.sink.on_ui() {
                    return None;
                }
                let ViewPhase::Rendering(r) = std::mem::replace(&mut self.phase, ViewPhase::Done)
                else {
                    unreachable!("matched above");
                };
                let progress = handle.progress().clone();
                let ViewRendering {
                    sink,
                    share,
                    started,
                    ..
                } = *r;
                self.phase = ViewPhase::Working(match started {
                    // Dropping the sink ends the work's views.
                    Some(work) => work,
                    None => Background::spawn(ctx, move || sink.finish(progress.span(share, 1.0))),
                });
                None
            }
            ViewPhase::Working(work) => work.poll().map(|r| r.unwrap_or_else(|e| Err(e.into()))),
            ViewPhase::Done => Some(Err(JobError::Cancelled)),
        }
    }
}

/// Starts the work `sink` runs beside its views, if it has such work
/// ([`ViewSink::start`]).
fn start_work(
    ctx: &egui::Context,
    sink: &mut dyn ViewSink,
    handle: &JobHandle,
    share: f32,
) -> Option<Background<Result<JobOutput, JobError>>> {
    let work = sink.start()?;
    let progress = handle.progress().clone();
    Some(Background::spawn(ctx, move || {
        work(progress.span(share, 1.0))
    }))
}

/// How a view job draws `doc`'s splats: placed and shown as in the viewport
/// (`layers`, or the request's own), without previews, tints or relighting
/// (the camera is set per view).
pub(crate) fn view_frame(doc: &Document, request: &ViewRequest) -> FrameParams {
    let mut layers = layer_params(doc, &[]);
    if let Some(only) = &request.layers {
        for (i, (params, layer)) in layers.iter_mut().zip(doc.layers()).enumerate() {
            params.visible = only.contains(&i) && !layer.removed;
        }
    }
    let max_sh_degree = match request.output {
        ViewOutput::Color | ViewOutput::Shown { .. } => request.max_sh_degree.min(3),
        ViewOutput::Depth => 0,
    };
    FrameParams::still(
        layers,
        max_sh_degree,
        request.mip_filter,
        request.only_selected,
    )
}
