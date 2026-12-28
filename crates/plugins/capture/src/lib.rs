//! The Capture panel: attaching the capture a splat layer was trained from
//! (a COLMAP dataset with optional depth and normal priors), checking the
//! splats' depth against it, and drawing its cameras in the viewport. Also
//! File → Attach Capture (COLMAP)….

pub mod frame;

use std::sync::Arc;

use glam::{DQuat, DVec2, DVec3, Vec3};
use gw_core::capture::depth::{self, DepthSummary};
use gw_core::capture::{Capture, CaptureRef, Lens, LostCapture, Similarity, layer_centers};
use gw_core::{Document, Edit, LayerChange};
use gw_io::IoError;
use gw_io::capture::{
    CaptureError, CaptureViews, MapSize, PriorKinds, Unread, ViewPick, export_moved, prior_depth,
    read_capture,
};
use gw_plugin_api::{
    AppliesTo, EditorContext, JobError, JobHandle, JobOutput, Menu, MenuAbout, MenuItem, Message,
    OverlayContext, Panel, PanelAbout, PanelKind, Registry, Section, SectionGroup, SectionRow,
    ViewOutput, ViewRequest, egui, glam, gw_core, serde_json,
};
use gw_plugin_kit::files::file_error;
use gw_plugin_kit::form::{self, Form};
use gw_plugin_kit::widgets::{PanelJob, format_count};
use gw_plugin_kit::{Slot, overlay};

use crate::frame::find_frame;

/// The Capture plugin.
pub struct CapturePlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    CapturePlugin
}

impl gw_plugin_api::Plugin for CapturePlugin {
    fn id(&self) -> &str {
        "gausswerk.capture"
    }

    fn name(&self) -> &str {
        "Capture"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        register(registry);
    }
}

/// Splat centers sampled to check a capture's alignment.
const ALIGNMENT_CENTERS: usize = 4_000_000;

/// At most this many camera frustums are drawn (evenly picked).
const MAX_FRUSTUMS: usize = 2000;

/// Views a depth check renders (evenly picked, anchored ones first).
const CHECK_VIEWS: usize = 48;
/// The longer side of a depth check's maps, in pixels.
const CHECK_SIZE: u32 = 256;

const ATTACH_TITLE: &str = "COLMAP dataset folder (with sparse/0)";
const EXPORT_TITLE: &str = "Empty folder for the aligned dataset";

/// The last depth check's findings, with the capture they're about (shown
/// while it is attached). Written by the check's job.
type Report = Slot<(CaptureRef, String)>;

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
    let layer = doc.layers().get(doc.active_layer())?;
    (!layer.removed && !layer.is_mesh()).then_some(doc.active_layer())
}

/// Why the job that was to `verb` the dataset at `root` (into the folder
/// `to`) has no output.
fn failed(verb: &str, root: &str, error: CaptureError, to: Option<&std::path::Path>) -> JobError {
    let error = match error {
        CaptureError::Cancelled => return JobError::Cancelled,
        // It's a folder: not an "invalid file".
        CaptureError::Io(IoError::Invalid(why)) => why,
        CaptureError::Io(e) => e.to_string(),
    };
    let error = Message {
        text: error,
        details: to.map(|to| format!("Into {}", to.display())),
    };
    file_error(verb, root, error).into()
}

/// The warning that `unread` priors didn't read, if any.
fn warning(unread: &Unread) -> Option<Message> {
    (!unread.is_empty()).then(|| Message::new(unread.headline()).with_details(unread.details()))
}

/// `capture`, just read, moved as the layer's lost one was, unless it then
/// fits the splats at `centers` worse than in its own frame: the folder
/// picked may be another dataset's.
fn as_lost(capture: Capture, lost: &LostCapture, centers: &[[f32; 3]]) -> Capture {
    if lost.frame == Similarity::IDENTITY {
        return capture;
    }
    let share = |c: &Capture| c.alignment.map_or(0.0, |a| a.share);
    let mut moved = capture.moved(&lost.frame);
    moved.alignment = moved.alignment(centers);
    if share(&moved) >= share(&capture) {
        moved
    } else {
        capture
    }
}

/// Asks for a dataset folder and attaches it to the active splat layer (in
/// the place of the one it lost, if it did): a background job, then one
/// undoable edit.
fn attach(ctx: &mut EditorContext<'_>) -> Option<JobHandle> {
    let index = capture_layer(ctx.document())?;
    // Copied now: the job runs on another thread.
    let centers = layer_centers(ctx.document(), index, ALIGNMENT_CENTERS);
    let lost = ctx.document().layers()[index].lost_capture.clone();
    let work = move |path: std::path::PathBuf, progress: &gw_core::progress::Progress| {
        let read = read_capture(&path, progress.span(0.0, 0.8));
        let (mut capture, unread) =
            read.map_err(|e| failed("read", &path.display().to_string(), e, None))?;
        capture.alignment = capture.alignment(&centers);
        if let Some(lost) = &lost {
            capture = as_lost(capture, lost, &centers);
        }
        // Not where the splats are: maybe they were turned or rescaled after
        // training. Take a frame that fits clearly better, if there is one.
        let mut message = String::new();
        if capture.alignment.is_some_and(|a| !a.is_good())
            && let Some(fit) = find_frame(&capture, &centers, progress.span(0.8, 1.0))?
        {
            let mut moved = capture.moved(&fit.delta);
            moved.alignment = moved.alignment(&centers);
            if moved.alignment.is_some_and(|a| a.is_good()) {
                message = format!("{} to fit the splats. ", frame_text(&moved.frame));
                capture = moved;
            }
        }
        message += &summary(&capture);
        let change = LayerChange::Capture(Some(CaptureRef::new(capture)));
        Ok(JobOutput {
            message,
            warning: warning(&unread),
            ..JobOutput::edit(
                "Attach Capture",
                Edit::ChangeLayer {
                    layer: index,
                    change,
                },
            )
        })
    };
    Some(ctx.run_folder_job("Attach Capture", ATTACH_TITLE, work))
}

/// How to change where a capture sits in its layer.
#[derive(Clone, Copy)]
enum Reframe {
    /// The frame that fits the layer's splats best ([`find_frame`]).
    Find,
    /// A quarter turn about the layer's origin, about this axis.
    Turn(DVec3),
    /// Back to the dataset's own frame.
    Reset,
}

/// Moves the active layer's capture to another frame (a background job,
/// then one undoable edit).
fn reframe(ctx: &mut EditorContext<'_>, how: Reframe) -> Option<JobHandle> {
    let index = capture_layer(ctx.document())?;
    let capture = ctx.document().layers()[index].capture.clone()?;
    let centers = layer_centers(ctx.document(), index, ALIGNMENT_CENTERS);
    let name = match how {
        Reframe::Find => "Find Capture Frame",
        Reframe::Turn(_) => "Turn Capture",
        Reframe::Reset => "Reset Capture Frame",
    };
    let work = move |progress: &gw_core::progress::Progress| {
        let delta = match how {
            Reframe::Find => {
                find_frame(&capture, &centers, progress.span(0.0, 0.8))?
                    .ok_or("Too few sparse points or splats to find the frame by.")?
                    .delta
            }
            Reframe::Turn(axis) => Similarity {
                rotation: DQuat::from_axis_angle(axis, std::f64::consts::FRAC_PI_2),
                ..Similarity::IDENTITY
            },
            Reframe::Reset => capture.frame.inverse(),
        };
        if delta.abs_diff_eq(&Similarity::IDENTITY, 1e-9, 1e-9, 1e-9) {
            return Ok(JobOutput {
                message: "The capture already sits there.".into(),
                ..Default::default()
            });
        }
        let mut moved = capture.moved(&delta);
        if matches!(how, Reframe::Reset) {
            // Not just nearly: the frame isn't saved then.
            moved.frame = Similarity::IDENTITY;
        }
        progress.set(0.85)?;
        moved.alignment = moved.alignment(&centers);
        let message = format!("{}. {}", frame_text(&moved.frame), summary(&moved));
        let change = LayerChange::Capture(Some(CaptureRef::new(moved)));
        Ok(JobOutput {
            message,
            ..JobOutput::edit(
                name,
                Edit::ChangeLayer {
                    layer: index,
                    change,
                },
            )
        })
    };
    Some(ctx.run_job(name, work))
}

/// Asks for an empty folder and writes the active layer's capture into it
/// moved like the layer (from the dataset's own frame, through the
/// capture's frame), so splats trained from it need no transform.
fn export_aligned(ctx: &mut EditorContext<'_>, layer: Similarity) -> Option<JobHandle> {
    let index = capture_layer(ctx.document())?;
    let capture = ctx.document().layers()[index].capture.as_ref()?;
    let (root, sim) = (capture.root.clone(), capture.frame.then(&layer));
    let work = move |out: std::path::PathBuf, progress: &gw_core::progress::Progress| {
        let exported = export_moved(
            std::path::Path::new(&root),
            &out,
            &sim,
            progress.span(0.0, 1.0),
        )
        .map_err(|e| failed("export", &root, e, Some(&out)))?;
        let mut message = format!(
            "Exported the capture moved like the layer to {} ({} files linked",
            out.display(),
            exported.linked
        );
        if exported.copied > 0 {
            message += &format!(", {} copied", exported.copied);
        }
        message += "). Splats trained from it need no layer transform.";
        Ok(JobOutput {
            message,
            ..Default::default()
        })
    };
    Some(ctx.run_folder_job("Export Aligned Capture", EXPORT_TITLE, work))
}

/// Removes the active layer's capture, or forgets a lost one (undoable).
fn detach(ctx: &mut EditorContext<'_>) {
    let Some(index) = capture_layer(ctx.document()) else {
        return;
    };
    let change = LayerChange::Capture(None);
    ctx.edit(
        "Detach Capture",
        Edit::ChangeLayer {
            layer: index,
            change,
        },
    );
}

impl CapturePanel {
    /// Renders the layer's splats from some of its capture's views and
    /// compares their depth with the views' depth priors.
    fn compare_depth(&mut self, ctx: &mut EditorContext<'_>, layer: usize, capture: CaptureRef) {
        let Some(transform) = ctx.document().layers().get(layer).map(|l| l.transform) else {
            return;
        };
        let views = Arc::new(CaptureViews::new(
            capture.clone(),
            &transform,
            MapSize::Pixels(CHECK_SIZE),
            ViewPick::Spread(CHECK_VIEWS),
            PriorKinds::default(),
        ));
        // The layer alone, shown or not, as its capture saw it.
        let request = ViewRequest {
            layers: Some(vec![layer]),
            ..ViewRequest::new(views.cameras(), ViewOutput::Depth)
        };
        let each = Arc::clone(&views);
        let report = self.report.clone();
        let work = move |maps, progress: gw_core::progress::Span<'_>| {
            // No priors to add, so putting the maps together takes no time.
            let (maps, mut unread) = views.finish(maps, progress.span(0.0, 0.0))?;
            let mut comparisons = Vec::with_capacity(maps.views.len());
            for (k, map) in maps.views.iter().enumerate() {
                progress.set(k as f32 / maps.views.len() as f32)?;
                let view = &capture.views[maps.view(k)];
                let prior = prior_depth(&capture, view, &map.lens).unwrap_or_else(|e| {
                    unread.add(view.depth.as_deref().unwrap_or_default(), &e);
                    None
                });
                let prior = prior.unwrap_or_else(|| vec![f32::NAN; map.depth.len()]);
                comparisons.push(depth::compare_map(map, &prior));
            }
            let summary = depth::summarize(&comparisons);
            let least = summary
                .least_covered
                .map(|(k, _)| capture.views[maps.view(k)].name.clone());
            let text = depth_report(&summary, least.as_deref());
            let checked = (capture, text.clone());
            Ok(JobOutput {
                message: text,
                warning: warning(&unread),
                ..Default::default()
            }
            .hand_back(move || report.put(checked)))
        };
        self.job.start(ctx.run_view_job(
            "Compare Depth",
            request,
            move |k, image| each.map(k, image),
            work,
        ));
    }
}

/// Why nothing that reads or writes a dataset can be done.
const NOT_NOW: &str = "Desktop app only, and not while a job runs.";

impl CapturePanel {
    /// What there is to do with layer `index`'s `capture`.
    fn capture_lines(
        &mut self,
        form: &mut Form,
        ctx: &mut EditorContext<'_>,
        (index, capture): (usize, &CaptureRef),
        why_not: Option<&str>,
    ) {
        form.checkbox("Show cameras", &mut self.show_cameras);
        let check = form
            .button("Compare depth")
            .hint(
                "Render the splats' depth from some of the capture's views: how much of each view \
                 they cover as surface, and how well that agrees with the depth priors.",
            )
            .unless(why_not);
        if check.clicked() {
            self.compare_depth(ctx, index, capture.clone());
        }
        self.report.with(|report| match report {
            Some((checked, text)) if checked == capture => {
                form.text(text);
            }
            _ if !self.job.status.is_empty() => {
                form.text(&self.job.status);
            }
            _ => {}
        });
        if let Some(how) = frame_line(form, capture, why_not)
            && let Some(handle) = reframe(ctx, how)
        {
            self.job.start(handle);
        }
        let transform = ctx.document().layers()[index].transform;
        let sim = Similarity::from_trs(&transform);
        let unmoved = transform == gw_core::transform::Trs::IDENTITY;
        let why_not = if unmoved {
            Some("The layer isn't moved, turned or scaled.")
        } else if sim.is_none() {
            Some(
                "The layer is scaled differently along its axes (or mirrored): cameras can't \
                 follow that.",
            )
        } else {
            let now = why_not.is_none() && !cfg!(target_arch = "wasm32");
            (!now).then_some(NOT_NOW)
        };
        let export = form
            .button("Export aligned…")
            .hint(
                "Write a copy of the dataset moved, turned and scaled like the layer, so splats \
                 trained from it come out in place. Images and priors are hard-linked, not copied; \
                 depth anchors are left for the trainer to refit.",
            )
            .unless(why_not);
        if export.clicked()
            && let Some(sim) = sim
            && let Some(handle) = export_aligned(ctx, sim)
        {
            self.job.start(handle);
        }
    }
}

/// The buttons that move `capture` to another frame, and which was clicked.
fn frame_line(form: &mut Form, capture: &CaptureRef, why_not: Option<&str>) -> Option<Reframe> {
    let mut how = None;
    form.wrapped_row(|form| {
        form.text("Frame:");
        let find = form
            .button("Find")
            .hint(
                "Turn, move and scale the capture to fit the layer's splats: for splats turned \
                 (Y-up to Z-up), recentred or rescaled after training.",
            )
            .unless(why_not);
        if find.clicked() {
            how = Some(Reframe::Find);
        }
        for (label, axis) in [("X", DVec3::X), ("Y", DVec3::Y), ("Z", DVec3::Z)] {
            let turn = form
                .button(format!("{label} 90°"))
                .hint(format!(
                    "Turn the capture a quarter turn about the layer's {label} axis"
                ))
                .unless(why_not);
            if turn.clicked() {
                how = Some(Reframe::Turn(axis));
            }
        }
        let own = capture.frame == Similarity::IDENTITY;
        let reset = form
            .button("Reset")
            .hint("Back to the dataset's own frame.")
            .unless(why_not.or(own.then_some("It's in the dataset's own frame.")));
        if reset.clicked() {
            how = Some(Reframe::Reset);
        }
    });
    how
}

impl Panel for CapturePanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            // The active layer's capture: with that layer's other properties.
            // First of the information; only splat layers have captures.
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::SPLAT_LAYERS,
                ..Section::new(SectionGroup::Information)
            }),
            icon: gw_plugin_api::icons::CAMERA,
            description: "A COLMAP capture's cameras and images, for meshing and alignment.",
            help: "The COLMAP dataset the layer was trained from: shows its cameras in the \
                  scene, and checks the splats' depth against it. File → Attach Capture \
                  attaches one, in the desktop app.",
            keywords: &["colmap", "cameras", "images", "photos", "dataset"],
            order: 0,
            ..PanelAbout::new("capture", "Capture")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let doc = ctx.document();
        // How many cameras the capture has, or "None".
        let summary = doc
            .layers()
            .get(doc.active_layer())
            .map(|layer| match &layer.capture {
                Some(capture) => match capture.views.len() {
                    1 => "1 camera".into(),
                    n => format!("{} cameras", format_count(n)),
                },
                None if layer.lost_capture.is_none() => "None".into(),
                None if cfg!(target_arch = "wasm32") => "Desktop app only".into(),
                None => "Not found".into(),
            });
        SectionRow {
            summary,
            ..SectionRow::default()
        }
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
        let Some(index) = capture_layer(ctx.document()) else {
            form::show(ui, |form| {
                form.dim("Make a splat layer active to attach its capture.");
            });
            return;
        };
        // Its progress is the top bar's.
        let busy = self.job.poll();
        let why_not = if busy {
            Some("Wait for the capture's job to finish.".to_owned())
        } else {
            ctx.why_no_edit()
        };
        let why_not = why_not.as_deref();
        let layer = &ctx.document().layers()[index];
        let (capture, lost) = (layer.capture.clone(), layer.lost_capture.clone());
        form::show(ui, |form| {
            about_lines(form, capture.as_ref(), lost.as_ref());
            form.row(|form| {
                let folder = match (&capture, &lost) {
                    (Some(_), _) => "Replace…",
                    (None, Some(_)) => "Find folder…",
                    (None, None) => "Attach…",
                };
                let can_attach = why_not.is_none() && !cfg!(target_arch = "wasm32");
                let attached = form
                    .button(folder)
                    .hint("Pick the dataset folder (the one holding sparse/0)")
                    .unless((!can_attach).then_some(NOT_NOW));
                if attached.clicked()
                    && let Some(handle) = attach(ctx)
                {
                    self.job.start(handle);
                }
                if capture.is_some() || lost.is_some() {
                    let detached = form
                        .button("Detach")
                        .hint("Remove the dataset from the layer.")
                        .unless(why_not);
                    if detached.clicked() {
                        detach(ctx);
                    }
                }
            });
            if let Some(capture) = &capture {
                self.capture_lines(form, ctx, (index, capture), why_not);
            }
        });
    }

    /// Draws the cameras of the active layer's capture as frustums.
    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !self.show_cameras {
            return;
        }
        let doc = ctx.document();
        let Some(index) = capture_layer(doc) else {
            return;
        };
        let layer = &doc.layers()[index];
        let Some(capture) = &layer.capture else {
            return;
        };
        if !layer.visible || capture.views.is_empty() {
            return;
        }
        let model = layer.transform.matrix();
        let view = ctx.view();
        let rect = ctx.rect();
        let size = frustum_size(capture);
        let stride = capture.views.len().div_ceil(MAX_FRUSTUMS).max(1);
        let stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(255, 190, 60, 150),
        );
        let to_screen = |p: Vec3| overlay::to_screen(&view, rect, model.transform_point3(p));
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
        ctx.painter().extend(shapes);
    }
}

/// File → Attach Capture (COLMAP)….
struct AttachCapture;

impl MenuItem for AttachCapture {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            description: "Attaches the dataset the active splat layer was trained from: cameras, \
                          sparse points, depth and normal priors.",
            why_disabled: "Make a splat layer active (desktop app only).",
            order: 0,
            ..MenuAbout::new("attach-capture", "Attach Capture (COLMAP)…", Menu::File)
        }
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && !cfg!(target_arch = "wasm32") && capture_layer(ctx.document()).is_some()
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        // Its progress shows in the top bar, its outcome in a notice.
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

/// What the active layer's `capture` is (or what one would be for).
fn about_lines(form: &mut Form, capture: Option<&CaptureRef>, lost: Option<&LostCapture>) {
    match (capture, lost) {
        (None, Some(lost)) => {
            form.note(&lost.root);
            if cfg!(target_arch = "wasm32") {
                form.text("Captures are read in the desktop app. The project keeps this one.");
            } else {
                form.warning(
                    "The project's capture wasn't read from this folder. If it moved, find it to \
                     have the capture back; until then the project keeps this one.",
                );
            }
        }
        (Some(capture), _) => {
            form.note(&capture.root);
            form.text(summary(capture));
            if capture.frame != Similarity::IDENTITY {
                form.text(frame_text(&capture.frame) + " to fit the splats.");
            }
            if capture.alignment.is_some_and(|a| !a.is_good()) {
                form.warning(
                    "Few sparse points lie on the layer's splats: the capture may not be in the \
                     splats' frame (a trainer that turned, recentred or rescaled the scene?). Try \
                     Find frame.",
                );
            }
        }
        (None, None) => {
            form.dim(
                "The COLMAP dataset the layer was trained from (cameras, sparse points, depth and \
                 normal priors) helps Mesh from Splats where the splats are thin.",
            );
        }
    }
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

/// Where a capture's frame puts it, e.g. "Turned 90° about +X, scaled
/// ×2.50".
fn frame_text(frame: &Similarity) -> String {
    let (axis, angle) = frame.rotation.to_axis_angle();
    // The shorter way round: 270° about +X is 90° about −X.
    let (axis, angle) = if angle > std::f64::consts::PI {
        (-axis, std::f64::consts::TAU - angle)
    } else {
        (axis, angle)
    };
    let mut parts = Vec::new();
    if angle.to_degrees() > 0.05 {
        let names = [(DVec3::X, "X"), (DVec3::Y, "Y"), (DVec3::Z, "Z")];
        let about = names
            .iter()
            .find_map(|&(a, name)| {
                let d = axis.dot(a);
                (d.abs() > 0.9999).then(|| format!("{}{name}", if d > 0.0 { "+" } else { "−" }))
            })
            .unwrap_or_else(|| format!("({:.2}, {:.2}, {:.2})", axis.x, axis.y, axis.z));
        parts.push(format!("turned {:.0}° about {about}", angle.to_degrees()));
    }
    if (frame.scale - 1.0).abs() > 1e-4 {
        parts.push(format!("scaled ×{:.3}", frame.scale));
    }
    if frame.translation.length() > 1e-6 {
        let t = frame.translation;
        parts.push(format!("moved by ({:.2}, {:.2}, {:.2})", t.x, t.y, t.z));
    }
    if parts.is_empty() {
        return "In the dataset's own frame".into();
    }
    let text = parts.join(", ");
    // Capitalized for the start of a sentence.
    let mut chars = text.chars();
    chars
        .next()
        .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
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
            " Where the depth priors have depth too, {:.0} % of them agree within 5 % (median \
             error {:.1} %).",
            summary.within * 100.0,
            summary.median * 100.0
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use gw_core::capture::SparsePoints;

    use super::*;

    /// A capture found again sits where the lost one did, unless the
    /// folder is another dataset's, which only fits in its own frame.
    #[test]
    fn a_capture_found_again_sits_as_the_lost_one_did() {
        // Unevenly spaced, so that it fits in one place alone.
        let positions: Vec<Vec3> = (0..400)
            .map(|i| {
                let i = i as f32;
                Vec3::new((i * 0.37).sin(), (i * 0.73).cos(), i / 400.0)
            })
            .collect();
        let n = positions.len();
        let lost = LostCapture {
            root: "gone".into(),
            frame: Similarity {
                translation: DVec3::new(0.0, 0.5, 0.0),
                ..Similarity::IDENTITY
            },
        };
        let own: Vec<[f32; 3]> = positions.iter().map(|p| p.to_array()).collect();
        let moved: Vec<[f32; 3]> = own.iter().map(|&[x, y, z]| [x, y + 0.5, z]).collect();
        let capture = Capture {
            points: SparsePoints {
                positions,
                colors: vec![[200; 3]; n],
                errors: vec![0.5; n],
                tracks: vec![4; n],
            },
            ..Capture::default()
        };
        for (splats, frame) in [(moved, lost.frame), (own, Similarity::IDENTITY)] {
            let mut read = capture.clone();
            read.alignment = read.alignment(&splats);
            let found = as_lost(read, &lost, &splats);
            assert_eq!(found.frame, frame);
            assert!(found.alignment.unwrap().is_good());
        }
    }
}
