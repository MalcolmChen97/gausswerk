//! The Capture panel: attaching the capture a splat layer was trained from
//! (a COLMAP dataset with optional depth and normal priors), checking the
//! splats' depth against it, and drawing its cameras in the viewport. Also
//! File → Attach Capture (COLMAP)…. See `docs/design/capture-priors.md`.

use std::sync::{Arc, Mutex};

use glam::{DVec2, Vec3};
use gw_core::capture::depth::{self, DepthSummary};
use gw_core::capture::{Capture, CaptureRef, Lens, layer_centers};
use gw_core::{Document, Layer, SetLayer};
use gw_io::capture::{CaptureError, prior_depth, read_capture};
use gw_plugin_api::egui;
use gw_plugin_api::serde_json;
use gw_plugin_api::widgets::PanelJob;
use gw_plugin_api::{
    EditorContext, JobError, JobHandle, JobOutput, MapSize, Menu, MenuItem, OverlayContext, Panel,
    PanelCategory, Registry, ViewDepthRequest, ViewPick,
};

/// Splat centers sampled to check a capture's alignment.
const ALIGNMENT_CENTERS: usize = 4_000_000;

/// At most this many camera frustums are drawn (evenly picked).
const MAX_FRUSTUMS: usize = 2000;

/// Views a depth check renders (evenly picked, anchored ones first).
const CHECK_VIEWS: usize = 48;
/// The longer side of a depth check's maps, in pixels.
const CHECK_SIZE: u32 = 256;

const ATTACH_TITLE: &str = "COLMAP dataset folder (with sparse/0)";

/// The last depth check's findings, with the capture they're about (shown
/// while it is attached). Written by the check's job.
type Report = Arc<Mutex<Option<(CaptureRef, String)>>>;

pub struct CapturePanel {
    /// Draw the active layer's capture's cameras (saved between sessions).
    show_cameras: bool,
    job: PanelJob,
    report: Report,
}

impl Default for CapturePanel {
    fn default() -> Self {
        Self {
            show_cameras: true,
            job: PanelJob::default(),
            report: Report::default(),
        }
    }
}

/// The active layer, if it's a splat layer a capture can go with.
fn capture_layer(doc: &Document) -> Option<usize> {
    let layer = doc.layers.get(doc.active_layer)?;
    (!layer.removed && !layer.is_mesh()).then_some(doc.active_layer)
}

/// Asks for a dataset folder and attaches it to the active splat layer: a
/// background job, then one undoable edit.
fn attach(ctx: &mut EditorContext<'_>) -> Option<JobHandle> {
    let index = capture_layer(ctx.document)?;
    let old = ctx.document.layers[index].clone();
    // Copied now: the job runs on another thread.
    let centers = layer_centers(ctx.document, index, ALIGNMENT_CENTERS);
    let work = move |path: std::path::PathBuf, progress: &gw_core::progress::Progress| {
        let mut capture = read_capture(&path, progress.span(0.0, 0.95)).map_err(|e| match e {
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
            ..Default::default()
        })
    };
    Some(ctx.run_folder_job("Attach Capture", ATTACH_TITLE, work))
}

/// Removes the active layer's capture (undoable).
fn detach(ctx: &mut EditorContext<'_>) {
    let Some(index) = capture_layer(ctx.document) else {
        return;
    };
    let old = ctx.document.layers[index].clone();
    if old.capture.is_none() {
        return;
    }
    let new = Layer {
        capture: None,
        ..old.clone()
    };
    ctx.execute(SetLayer {
        name: "Detach Capture".into(),
        index,
        old,
        new,
    });
}

impl CapturePanel {
    /// Renders the layer's splats from some of its capture's views and
    /// compares their depth with the views' depth priors.
    fn compare_depth(&mut self, ctx: &mut EditorContext<'_>, layer: usize, capture: CaptureRef) {
        let request = ViewDepthRequest {
            layer,
            size: MapSize::Pixels(CHECK_SIZE),
            views: ViewPick::Spread(CHECK_VIEWS),
            only_selected: false,
            alone: true,
            priors: false,
            normals: false,
        };
        let report = Arc::clone(&self.report);
        let work = move |maps: depth::ViewMaps, progress: gw_core::progress::Span<'_>| {
            let mut comparisons = Vec::with_capacity(maps.views.len());
            for (k, map) in maps.views.iter().enumerate() {
                progress.set(k as f32 / maps.views.len() as f32)?;
                let view = &capture.views[maps.view(k)];
                // A prior that can't be read counts as none.
                let prior = prior_depth(&capture, view, &map.lens)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| vec![f32::NAN; map.depth.len()]);
                comparisons.push(depth::compare_map(map, &prior));
            }
            let summary = depth::summarize(&comparisons);
            let least = summary
                .least_covered
                .map(|(k, _)| capture.views[maps.view(k)].name.clone());
            let text = depth_report(&summary, least.as_deref());
            *report.lock().unwrap_or_else(|e| e.into_inner()) = Some((capture, text.clone()));
            Ok(JobOutput {
                command: None,
                message: text,
                ..Default::default()
            })
        };
        self.job
            .start(ctx.run_view_job("Compare Depth", request, work));
    }
}

impl Panel for CapturePanel {
    fn title(&self) -> &str {
        "Capture"
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Setup
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(&self.show_cameras).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(show) = serde_json::from_str(saved) {
            self.show_cameras = show;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(index) = capture_layer(ctx.document) else {
            ui.label(
                egui::RichText::new("Make a splat layer active to attach its capture.").weak(),
            );
            return;
        };
        let capture = ctx.document.layers[index].capture.clone();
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
        let busy = self.job.ui(ui);
        let can_edit = ctx.can_edit && !busy;
        ui.horizontal(|ui| {
            let attach_button = ui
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
            if attach_button.clicked()
                && let Some(handle) = attach(ctx)
            {
                self.job.start(handle);
            }
            if capture.is_some()
                && ui
                    .add_enabled(can_edit, egui::Button::new("Detach"))
                    .clicked()
            {
                detach(ctx);
            }
        });
        let Some(capture) = capture else {
            return;
        };
        ui.checkbox(&mut self.show_cameras, "Show cameras");
        let check = ui
            .add_enabled(can_edit, egui::Button::new("Compare depth"))
            .on_hover_text(
                "Render the splats' depth from some of the capture's views: how much of \
                 each view they cover as surface, and how well that agrees with the \
                 depth priors",
            );
        if check.clicked() {
            self.compare_depth(ctx, index, capture.clone());
        }
        let report = self.report.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((checked, text)) = report.as_ref()
            && *checked == capture
        {
            ui.label(text);
        } else if !self.job.status.is_empty() {
            ui.label(&self.job.status);
        }
    }

    /// Draws the cameras of the active layer's capture as frustums.
    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !self.show_cameras {
            return;
        }
        let doc = ctx.document;
        let Some(index) = capture_layer(doc) else {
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
        let view_proj = ctx.view.proj * ctx.view.view;
        let rect = ctx.rect;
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
        ctx.painter.extend(shapes);
    }
}

/// File → Attach Capture (COLMAP)….
struct AttachCapture;

impl MenuItem for AttachCapture {
    fn name(&self) -> &str {
        "Attach Capture (COLMAP)…"
    }

    fn menu(&self) -> Menu {
        Menu::File
    }

    fn hint(&self) -> Option<&str> {
        Some(
            "Attach the dataset the active splat layer was trained from: \
             cameras, sparse points, depth and normal priors",
        )
    }

    fn disabled_hint(&self) -> Option<&str> {
        Some("Make a splat layer active (desktop app only).")
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit && !cfg!(target_arch = "wasm32") && capture_layer(ctx.document).is_some()
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        // Its progress and outcome show in the status bar.
        attach(ctx);
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register_panel(CapturePanel::default());
    registry.register_menu_item(AttachCapture);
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
fn summary(capture: &Capture) -> String {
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
