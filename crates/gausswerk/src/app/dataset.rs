//! Attaching the capture a splat layer was trained from (a COLMAP dataset
//! with optional depth and normal priors) and drawing its cameras. See
//! `docs/design/capture-priors.md`.

use eframe::egui;
use glam::{DVec2, Vec3};
use gw_core::capture::depth::{self, DepthSummary, ViewRender};
use gw_core::capture::{Capture, CaptureRef, Lens, layer_centers};
use gw_core::{Layer, SetLayer};
use gw_io::capture::{CaptureError, prior_depth, read_capture};
use gw_plugin_api::{Job, JobError, JobHandle, JobOutput};
use gw_render::FrameParams;
use gw_render::view_depth::ViewDepthRender;

use super::{GausswerkApp, edit};
use crate::viewport::ViewportResources;

/// Splat centers sampled to check a capture's alignment.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const ALIGNMENT_CENTERS: usize = 4_000_000;

/// At most this many camera frustums are drawn (evenly picked).
const MAX_FRUSTUMS: usize = 2000;

/// Views a depth check renders (evenly picked, anchored ones first).
const CHECK_VIEWS: usize = 48;
/// The longer side of a depth check's maps, in pixels.
const CHECK_SIZE: u32 = 256;
/// Depth maps read back at once.
const CHECK_IN_FLIGHT: usize = 4;

/// A depth check in progress: the splats' depth seen from some of the
/// capture's views, rendered a few per frame, then compared with the views'
/// depth priors in a background job.
pub(super) struct DepthCheck {
    capture: CaptureRef,
    layer: usize,
    views: Vec<usize>,
    renders: Vec<ViewRender>,
    render: ViewDepthRender,
}

impl DepthCheck {
    pub(super) fn progress(&self) -> f32 {
        self.render.progress()
    }
}

/// The last depth check's findings, shown while its capture is attached.
pub(super) struct DepthReport {
    capture: CaptureRef,
    text: String,
}

impl GausswerkApp {
    /// The active layer, if it's a splat layer a capture can go with.
    pub(super) fn capture_layer(&self) -> Option<usize> {
        let doc = self.document.as_ref()?;
        let layer = doc.layers.get(doc.active_layer)?;
        (!layer.removed && !layer.is_mesh()).then_some(doc.active_layer)
    }

    /// Asks for a dataset folder and attaches it to the active splat layer.
    pub(super) fn attach_capture_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_title("COLMAP dataset folder (with sparse/0)")
            .pick_folder()
        {
            self.attach_capture(ctx, path);
        }
        // The web has no folders to read thousands of files from.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.status = "Captures can only be attached in the desktop app.".into();
        }
    }

    /// Attaches the dataset at `path` to the active splat layer: a
    /// background job, then one undoable edit.
    // Only reached from the folder dialog, which the web doesn't have.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn attach_capture(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        let Some(index) = self.capture_layer() else {
            return;
        };
        let Some(doc) = &self.document else {
            return;
        };
        let old = doc.layers[index].clone();
        // Copied now: the job runs on another thread.
        let centers = layer_centers(doc, index, ALIGNMENT_CENTERS);
        let work = move |progress: &gw_core::progress::Progress| {
            let mut capture =
                read_capture(&path, progress.span(0.0, 0.95)).map_err(|e| match e {
                    CaptureError::Cancelled => JobError::Cancelled,
                    e => JobError::Failed(format!("Couldn't read the capture: {e}")),
                })?;
            capture.alignment = capture.alignment(&centers);
            let message = summary(&capture);
            let new = Layer {
                capture: Some(CaptureRef::new(capture)),
                ..old.clone()
            };
            Ok(JobOutput {
                command: Some(Box::new(SetLayer {
                    name: "Attach Capture".into(),
                    index,
                    old,
                    new,
                })),
                message,
            })
        };
        self.jobs.start(
            ctx,
            Job {
                name: "Attach Capture".into(),
                handle: JobHandle::default(),
                work: Box::new(work),
            },
        );
    }

    /// Removes the active layer's capture (undoable).
    pub(super) fn detach_capture(&mut self) {
        let Some(index) = self.capture_layer() else {
            return;
        };
        let Some(doc) = &self.document else {
            return;
        };
        let old = doc.layers[index].clone();
        if old.capture.is_none() {
            return;
        }
        let new = Layer {
            capture: None,
            ..old.clone()
        };
        self.execute(Box::new(SetLayer {
            name: "Detach Capture".into(),
            index,
            old,
            new,
        }));
    }

    /// Starts rendering the active layer's splats from its capture's views,
    /// to compare with the views' depth priors.
    pub(super) fn start_depth_check(&mut self) {
        let Some(layer) = self.capture_layer() else {
            return;
        };
        let (Some(doc), Some(rs)) = (&self.document, &self.render_state) else {
            return;
        };
        let Some(capture) = doc.layers[layer].capture.clone() else {
            return;
        };
        let views = check_views(&capture);
        let renders: Vec<ViewRender> = views
            .iter()
            .map(|&v| depth::view_render(&capture, &capture.views[v], CHECK_SIZE))
            .collect();
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            return;
        };
        let render = ViewDepthRender::new(
            &rs.device,
            &res.renderer,
            renders.iter().map(|r| r.camera.clone()).collect(),
            doc.layers[layer].transform.matrix(),
            CHECK_IN_FLIGHT,
        );
        self.depth_check = Some(DepthCheck {
            capture,
            layer,
            views,
            renders,
            render,
        });
        self.status = "Rendering depth from the capture's views…".into();
    }

    /// Advances a depth check in progress; once every view is in, compares
    /// them with the priors in a background job.
    pub(super) fn step_depth_check(&mut self, ctx: &egui::Context) {
        let Some(check) = &mut self.depth_check else {
            return;
        };
        let (Some(doc), Some(rs)) = (&self.document, &self.render_state) else {
            self.depth_check = None;
            return;
        };
        // Only the capture's layer, shown or not: the views saw its splats.
        let layer_shown = doc
            .layers
            .get(check.layer)
            .is_some_and(|l| l.capture.as_ref() == Some(&check.capture));
        if !layer_shown {
            self.depth_check = None;
            self.status = "Depth check stopped: the capture was detached.".into();
            return;
        }
        let mut layers = edit::layer_params(doc, &[]);
        for (i, params) in layers.iter_mut().enumerate() {
            params.visible = i == check.layer;
        }
        let frame = depth_frame(layers, self.view_settings.mip_filter, false);
        let done = {
            let mut renderer = rs.renderer.write();
            let Some(ViewportResources {
                renderer, splats, ..
            }) = renderer.callback_resources.get_mut::<ViewportResources>()
            else {
                return;
            };
            let Some(splats) = splats else {
                self.depth_check = None;
                return;
            };
            check
                .render
                .step(&rs.device, &rs.queue, renderer, splats, &frame)
        };
        ctx.request_repaint();
        if !done {
            return;
        }
        let check = self.depth_check.take().expect("checked above");
        let maps = check.render.into_maps();
        let capture = check.capture;
        let (views, renders) = (check.views, check.renders);
        let report = std::sync::Arc::clone(&self.depth_report);
        let work = move |progress: &gw_core::progress::Progress| {
            let mut comparisons = Vec::with_capacity(maps.len());
            for (k, map) in maps.into_iter().enumerate() {
                progress.set(k as f32 / views.len() as f32)?;
                let view = &capture.views[views[k]];
                let map = renders[k].finish(map);
                // A prior that can't be read counts as none.
                let prior = prior_depth(&capture, view, &renders[k].lens)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| vec![f32::NAN; map.alpha.len()]);
                comparisons.push(depth::compare(&map, &prior));
            }
            let summary = depth::summarize(&comparisons);
            let least = summary
                .least_covered
                .map(|(k, _)| capture.views[views[k]].name.clone());
            let text = depth_report(&summary, least.as_deref());
            *report.lock().unwrap_or_else(|e| e.into_inner()) = Some(DepthReport {
                capture: capture.clone(),
                text: text.clone(),
            });
            Ok(JobOutput {
                command: None,
                message: text,
            })
        };
        self.jobs.start(
            ctx,
            Job {
                name: "Compare Depth".into(),
                handle: JobHandle::default(),
                work: Box::new(work),
            },
        );
    }
    /// The Scene tab's section on the active layer's capture.
    pub(super) fn capture_ui(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.capture_layer() else {
            return;
        };
        let capture = self
            .document
            .as_ref()
            .and_then(|d| d.layers[index].capture.clone());
        ui.separator();
        ui.strong("Capture");
        match &capture {
            Some(capture) => {
                ui.label(egui::RichText::new(&capture.root).small().weak());
                ui.label(summary(capture));
                if let Some(a) = capture.alignment
                    && !a.is_good()
                {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Few sparse points lie on the layer's splats: the capture may \
                         not be in the splats' frame (a trainer that recentred or \
                         rescaled the scene?).",
                    );
                }
            }
            None => {
                ui.label(
                    egui::RichText::new(
                        "The COLMAP dataset the layer was trained from (cameras, sparse \
                         points, depth and normal priors) helps Splats to Mesh where the \
                         splats are thin.",
                    )
                    .weak(),
                );
            }
        }
        ui.horizontal(|ui| {
            let can_edit = self.can_edit();
            let attach = ui
                .add_enabled(
                    can_edit && !cfg!(target_arch = "wasm32"),
                    egui::Button::new(if capture.is_some() {
                        "Replace…"
                    } else {
                        "Attach…"
                    }),
                )
                .on_hover_text("Pick the dataset folder (the one holding sparse/0)")
                .on_disabled_hover_text("Desktop app only, and not while a job runs");
            if attach.clicked() {
                self.attach_capture_dialog(ui.ctx());
            }
            if capture.is_some()
                && ui
                    .add_enabled(can_edit, egui::Button::new("Detach"))
                    .clicked()
            {
                self.detach_capture();
            }
        });
        let Some(capture) = capture else {
            return;
        };
        ui.checkbox(&mut self.view_settings.capture_cameras, "Show cameras");
        match self.depth_check.as_ref().map(DepthCheck::progress) {
            Some(progress) => {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .desired_width(120.0)
                            .text("Rendering views"),
                    );
                    if ui.button("Cancel").clicked() {
                        self.depth_check = None;
                    }
                });
            }
            None => {
                let check = ui
                    .add_enabled(
                        self.jobs.running().is_none(),
                        egui::Button::new("Compare depth"),
                    )
                    .on_hover_text(
                        "Render the splats' depth from some of the capture's views: how \
                         much of each view they cover as surface, and how well that \
                         agrees with the depth priors",
                    );
                if check.clicked() {
                    self.start_depth_check();
                }
            }
        }
        let report = self.depth_report.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(report) = report.as_ref()
            && report.capture == capture
        {
            ui.label(&report.text);
        }
    }

    /// Draws the cameras of the active layer's capture as frustums.
    pub(super) fn draw_capture_cameras(&self, painter: &egui::Painter, rect: egui::Rect) {
        if !self.view_settings.capture_cameras {
            return;
        }
        let Some(index) = self.capture_layer() else {
            return;
        };
        let Some(doc) = &self.document else {
            return;
        };
        let layer = &doc.layers[index];
        let Some(capture) = &layer.capture else {
            return;
        };
        if !layer.visible || capture.views.is_empty() {
            return;
        }
        let model = layer.transform.matrix();
        let view_proj = self
            .camera
            .projection_matrix(rect.width() / rect.height().max(1.0))
            * self.camera.view_matrix();
        let size = frustum_size(capture);
        let stride = capture.views.len().div_ceil(MAX_FRUSTUMS).max(1);
        let stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(255, 190, 60, 150),
        );
        let to_screen = |p: Vec3| -> Option<egui::Pos2> {
            let clip = view_proj * model.transform_point3(p).extend(1.0);
            (clip.w > 1e-6).then(|| {
                let ndc = clip.truncate() / clip.w;
                egui::pos2(
                    rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
                    rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
                )
            })
        };
        let mut shapes = Vec::new();
        for view in capture.views.iter().step_by(stride) {
            let Some(corners) = frustum(capture.lens(view), view, size) else {
                continue;
            };
            let center = view.pose.center().as_vec3();
            let Some(c) = to_screen(center) else {
                continue;
            };
            let Some(k) = corners
                .map(to_screen)
                .into_iter()
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            for i in 0..4 {
                shapes.push(egui::Shape::line_segment([c, k[i]], stroke));
                shapes.push(egui::Shape::line_segment([k[i], k[(i + 1) % 4]], stroke));
            }
            // A tick on the top edge shows which way is up in the photo.
            let top = (k[0] + k[1].to_vec2()) / 2.0;
            let up = top + (k[0] - k[3]) * 0.25;
            shapes.push(egui::Shape::line_segment([top, up], stroke));
        }
        painter.with_clip_rect(rect).extend(shapes);
    }
}

/// The image corners (top-left, top-right, bottom-right, bottom-left) of a
/// view, `size` ahead of its camera, in capture space.
fn frustum(lens: &Lens, view: &gw_core::capture::View, size: f32) -> Option<[Vec3; 4]> {
    let (w, h) = (lens.width as f64, lens.height as f64);
    let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    let center = view.pose.center();
    let mut out = [Vec3::ZERO; 4];
    for (o, (x, y)) in out.iter_mut().zip(corners) {
        let ray = lens.ray(DVec2::new(x, y))?;
        // Scaled so the image plane sits `size` ahead (z = size).
        let p = center + view.pose.to_world_direction(ray / ray.z) * size as f64;
        *o = p.as_vec3();
    }
    Some(out)
}

/// How far ahead frustums are drawn: 1/30 of the spread of the cameras.
fn frustum_size(capture: &Capture) -> f32 {
    let centers: Vec<[f32; 3]> = capture
        .views
        .iter()
        .map(|v| v.pose.center().as_vec3().to_array())
        .collect();
    gw_core::bounds::robust_bounds(&centers).map_or(0.1, |(_, r)| (r / 30.0).max(1e-3))
}

/// What a capture holds, in a sentence or two.
pub(super) fn summary(capture: &Capture) -> String {
    let mut models: Vec<&str> = capture.lenses.iter().map(|l| l.model.name()).collect();
    models.sort_unstable();
    models.dedup();
    let mut text = format!(
        "{} cameras ({}), {} sparse points.",
        capture.views.len(),
        models.join(", "),
        capture.points.len()
    );
    let (depth, normals) = (capture.views_with_depth(), capture.views_with_normals());
    if depth > 0 {
        text += &format!(" Depth priors: {depth}");
        match capture.priors.depth {
            Some((reading, error)) => {
                let distance = match reading.distance {
                    gw_core::capture::anchor::Distance::Z => "z",
                    gw_core::capture::anchor::Distance::Ray => "ray",
                };
                let space = match reading.space {
                    gw_core::capture::anchor::PriorSpace::Depth => "depth",
                    gw_core::capture::anchor::PriorSpace::Disparity => "disparity",
                };
                text += &format!(
                    ", {} anchored ({space}, {distance}, {:.1} % median error{}).",
                    capture.anchored_views(),
                    error * 100.0,
                    if capture.priors.anchors_from_file {
                        ", dataset's anchors"
                    } else {
                        ""
                    }
                );
            }
            None => text += ", not anchored (too few sparse points?).",
        }
    }
    if normals > 0 {
        text += &format!(" Normal priors: {normals}");
        match capture.priors.normals {
            Some(n) => {
                let frame = if n.convention.world {
                    "world"
                } else {
                    "camera"
                };
                let gamma = if n.convention.srgb { ", sRGB" } else { "" };
                text += &format!(" ({frame} space{gamma}).");
            }
            None => text += " (convention not recognized; unused).",
        }
    }
    if let Some(a) = capture.alignment {
        text += &format!(
            " {:.0} % of sparse points lie on the splats.",
            a.share * 100.0
        );
    }
    text
}

/// The views a depth check renders: up to [`CHECK_VIEWS`], evenly picked
/// from those with anchored depth priors (or from all, without any).
fn check_views(capture: &Capture) -> Vec<usize> {
    let anchored: Vec<usize> = (0..capture.views.len())
        .filter(|&i| capture.views[i].anchor.is_some())
        .collect();
    let pool = if anchored.is_empty() {
        (0..capture.views.len()).collect()
    } else {
        anchored
    };
    let n = pool.len().min(CHECK_VIEWS);
    (0..n).map(|k| pool[k * pool.len() / n]).collect()
}

/// A depth check's findings in a sentence or two.
fn depth_report(summary: &DepthSummary, least_covered: Option<&str>) -> String {
    let mut text = format!(
        "Depth from {} views: the splats show surface in {:.0} % of the pixels",
        summary.views,
        summary.coverage * 100.0
    );
    if let (Some(name), Some((_, share))) = (least_covered, summary.least_covered) {
        text += &format!(" (least: {name}, {:.0} %)", share * 100.0);
    }
    text += ".";
    if summary.compared_views > 0 {
        text += &format!(
            " Where the depth priors have depth too, {:.0} % of them agree within 5 % \
             (median error {:.1} %).",
            summary.within * 100.0,
            summary.median * 100.0
        );
    }
    text
}

/// How capture views' depth maps draw the splats: placed and shown as in
/// the viewport (`layers`), without previews or tints (the camera is set
/// per view).
pub(super) fn depth_frame(
    layers: Vec<gw_render::LayerParams>,
    mip_filter: bool,
    only_selected: bool,
) -> FrameParams {
    FrameParams {
        view: glam::Mat4::IDENTITY,
        proj: glam::Mat4::IDENTITY,
        viewport_px: [1.0; 2],
        max_sh_degree: 0,
        mip_filter,
        selection: None,
        selection_preview: None,
        tint_locked: false,
        layers,
        selection_transform: None,
        selection_lattice: None,
        pick: None,
        depth_range: None,
        paint_preview: None,
        tint_selected: false,
        only_selected,
        rings: false,
        mesh_occlusion: false,
        exposure: 1.0,
        relight: None,
        split_plane: None,
    }
}
