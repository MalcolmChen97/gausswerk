//! The Mesh from Splats panel: turns the selected (or the active layer's) splats
//! into a smooth, closed mesh layer (see `gw_op_meshing`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gw_core::mesh::{Material, Mesh, MeshScene, Primitive};
use gw_core::{Document, Edit, LayerChange, NewLayer, Splats, StateChange};
use gw_io::capture::{CaptureViews, MapSize, PriorKinds, ViewPick};
use gw_op_meshing::{Cells, EmptySpace, MeshSettings, MeshSource, SplatMesh, Width};
use gw_plugin_api::{
    CommandAction, EditorContext, JobError, JobOutput, Message, Panel, PanelAbout, PanelKind, Role,
    Span, ViewOutput, ViewRequest, egui, gw_core,
};
use gw_plugin_kit::active_splat_layer;
use gw_plugin_kit::widgets::{
    self, PanelJob, checkbox_line, choice, format_count, labeled_line, value_line,
};

/// The Mesh from Splats plugin.
pub struct SplatsToMeshPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    SplatsToMeshPlugin
}

impl gw_plugin_api::Plugin for SplatsToMeshPlugin {
    fn id(&self) -> &str {
        "gausswerk.splats-to-mesh"
    }

    fn name(&self) -> &str {
        "Mesh from Splats"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(MeshPanel::default());
    }
}

/// What the splats show, which decides where empty space is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Subject {
    /// Seen from outside: empty space surrounds it.
    Object,
    /// Seen from inside: empty space is around the camera.
    Room,
    /// No carving: thin sheets get both sides.
    Open,
}

impl Subject {
    const ALL: [Self; 3] = [Self::Object, Self::Room, Self::Open];

    fn label(self) -> &'static str {
        match self {
            Self::Object => "Object",
            Self::Room => "Room",
            Self::Open => "Open",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Object => {
                "Seen from outside. Everything empty space from outside can't reach is \
                 filled, so the mesh is closed and has no back faces."
            }
            Self::Room => {
                "Seen from inside, like a room. Empty space is carved from the camera's \
                 position, so put the camera inside first."
            }
            Self::Open => {
                "No filling: every sheet of splats gets a surface on both sides. For \
                 thin things neither of the others suits."
            }
        }
    }
}

pub struct MeshPanel {
    /// `settings.cells` is set from the three fields below when converting.
    settings: MeshSettings,
    /// Cells by size (in scene units) rather than by count.
    by_size: bool,
    count: usize,
    size: Option<f32>,
    /// `settings.close_openings` likewise: by size rather than in cells.
    openings_by_size: bool,
    openings_count: usize,
    openings_size: Option<f32>,
    /// `settings.simplify` likewise.
    simplify_by_size: bool,
    simplify_cells: f32,
    simplify_size: Option<f32>,
    /// The cell size of the last mesh made, as `f32` bits (0 = none yet).
    /// The job sets it from its thread, hence an atomic in an `Arc`.
    last_cell: Arc<AtomicU32>,
    /// The layer the last conversion meshed. Once it's made, the mesh is the
    /// active layer, but the settings for that layer still count: Update
    /// meshes it again.
    meshed: Option<usize>,
    subject: Subject,
    /// The other shown splats shape the surface (they fill openings, so the
    /// flood fill stays out) without being meshed.
    others_block: bool,
    hide_splats: bool,
    /// Show the splats' colors as they are, without the scene's lighting.
    unlit: bool,
    /// Use the views of a meshed layer's capture, if one has a capture.
    use_views: bool,
    /// With the views, fill where the splats are thin from their depth
    /// priors, if the capture has any.
    use_priors: bool,
    /// With the views, weigh their rays and sharpen the mesh by their
    /// normal priors, if the capture has any.
    use_normals: bool,
    job: PanelJob,
}

impl Default for MeshPanel {
    fn default() -> Self {
        Self {
            settings: MeshSettings::default(),
            by_size: false,
            count: 256,
            size: None,
            openings_by_size: false,
            openings_count: 1,
            openings_size: None,
            simplify_by_size: false,
            simplify_cells: 0.3,
            simplify_size: None,
            last_cell: Arc::default(),
            meshed: None,
            subject: Subject::Object,
            others_block: false,
            hide_splats: true,
            unlit: true,
            use_views: true,
            use_priors: true,
            use_normals: true,
            job: PanelJob::default(),
        }
    }
}

impl MeshPanel {
    fn cells(&self) -> Cells {
        match (self.by_size, self.size) {
            (true, Some(size)) => Cells::Size(size),
            _ => Cells::Count(self.count),
        }
    }

    fn close_openings(&self) -> Width {
        match (self.openings_by_size, self.openings_size) {
            (true, Some(size)) => Width::Size(size),
            _ => Width::Cells(self.openings_count as f32),
        }
    }

    fn simplify(&self) -> Width {
        match (self.simplify_by_size, self.simplify_size) {
            (true, Some(size)) => Width::Size(size),
            _ => Width::Cells(self.simplify_cells),
        }
    }

    /// Gathers the splats here (that needs the document) and meshes them in
    /// a background job.
    fn convert(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let layer = active_splat_layer(ctx);
        let source = match (ctx.target().selected > 0, layer) {
            (false, None) => None,
            _ if self.others_block => MeshSource::gather_with_blockers(doc, layer),
            (true, _) => MeshSource::gather(doc),
            (false, Some(layer)) => MeshSource::gather_in(doc, layer),
        };
        let Some(source) = source else {
            return;
        };
        // The selection lies in the active layer.
        let meshed_layer = layer.unwrap_or(doc.active_layer());
        let blockers = source.blockers;
        self.meshed = Some(meshed_layer);
        // Hiding is built against the document as it is now, as the job's
        // edit is.
        let hide = if self.hide_splats {
            hide_edits(meshed_layer, source.from_selection)
        } else {
            Vec::new()
        };
        let empty = match self.subject {
            Subject::Object => EmptySpace::Outside,
            Subject::Room => EmptySpace::Around(ctx.camera().eye),
            Subject::Open => EmptySpace::Off,
        };
        let settings = MeshSettings {
            cells: self.cells(),
            close_openings: self.close_openings(),
            simplify: self.simplify(),
            ..self.settings
        };
        let (unlit, double_sided) = (self.unlit, self.subject == Subject::Open);
        let last_cell = self.last_cell.clone();
        // The views of the chosen layer's capture, rendered at the lattice's
        // detail, if they're used.
        let views = self
            .capture_layer(doc, meshed_layer)
            .filter(|_| self.use_views)
            .zip(source.cell(&settings))
            .and_then(|(layer, cell)| {
                let l = &doc.layers()[layer];
                let priors = PriorKinds {
                    depth: self.use_priors && has_priors(doc, layer),
                    normals: self.use_normals && has_normals(doc, layer),
                };
                let views = CaptureViews::new(
                    l.capture.clone()?,
                    &l.transform,
                    MapSize::Cell(cell),
                    ViewPick::All,
                    priors,
                );
                // Without the Mip filter (`ViewRequest::new`'s default): the
                // field widens splats without dimming them, and views drawn
                // dimmed saw through sub-pixel bars (railings, say), so the
                // free space and the TSDF carved them away.
                // Blockers are drawn too: the views see the plugs.
                let request = ViewRequest {
                    only_selected: source.from_selection && source.blockers == 0,
                    ..ViewRequest::new(views.cameras(), ViewOutput::Depth)
                };
                Some((Arc::new(views), request, priors.depth || priors.normals))
            });
        let work = move |source: MeshSource, progress: Span<'_>| -> Result<JobOutput, JobError> {
            let Some(mesh) = source.mesh(&settings, empty, progress)? else {
                return Err("No surface found. Try a lower surface opacity.".into());
            };
            last_cell.store(mesh.cell.to_bits(), Ordering::Relaxed);
            let message = report(&mesh, blockers);
            let material = Material {
                name: "Splat colors".into(),
                roughness: 0.9,
                double_sided,
                unlit,
                ..Material::default()
            };
            let mut primitive =
                Primitive::new(mesh.positions, None, mesh.indices, Arc::new(material));
            primitive.colors = Some(mesh.colors);
            let scene = MeshScene::single(Mesh::new("Splat mesh", vec![primitive]));
            let mut parts = vec![Edit::AddLayer {
                name: "Mesh".into(),
                content: NewLayer::Mesh(scene),
                settings: Vec::new(),
                select: false,
            }];
            parts.extend(hide);
            Ok(JobOutput {
                message,
                ..JobOutput::edit("Mesh from Splats", Edit::Batch(parts))
            })
        };
        let handle = match views {
            Some((views, request, priors)) => {
                let mut source = source;
                let each = Arc::clone(&views);
                ctx.run_view_job(
                    "Mesh from Splats",
                    request,
                    move |k, image| each.map(k, image),
                    move |maps, progress| {
                        // Adding priors reads and fits a file per view.
                        let split = if priors { 0.15 } else { 0.0 };
                        let (maps, unread) = views.finish(maps, progress.span(0.0, split))?;
                        source.views = Some(maps);
                        let warning = (!unread.is_empty()).then(|| {
                            Message::new(unread.headline()).with_details(unread.details())
                        });
                        let output = work(source, progress.span(split, 1.0))?;
                        Ok(JobOutput { warning, ..output })
                    },
                )
            }
            None => ctx.run_job("Mesh from Splats", move |progress| {
                work(source, progress.span(0.0, 1.0))
            }),
        };
        self.job.start(handle);
    }

    /// `layer`, the one meshed, if its capture's views can help: it's
    /// shown and has one.
    fn capture_layer(&self, doc: &Document, layer: usize) -> Option<usize> {
        doc.layers()
            .get(layer)
            .is_some_and(|l| l.is_shown() && !l.is_mesh() && l.capture.is_some())
            .then_some(layer)
    }
}

/// The edit hiding the splats meshed: the selected ones if
/// `from_selection`, else `layer`.
fn hide_edits(layer: usize, from_selection: bool) -> Vec<Edit> {
    if from_selection {
        vec![Edit::SetStates {
            splats: Splats::Selected,
            change: StateChange::Hide,
        }]
    } else {
        vec![Edit::ChangeLayer {
            layer,
            change: LayerChange::Visible(false),
        }]
    }
}

/// What the job says it made of `mesh`, with `blockers` other splats
/// blocking.
fn report(mesh: &SplatMesh, blockers: usize) -> String {
    let triangles = mesh.indices.len() / 3;
    let [nx, ny, nz] = mesh.grid;
    let mut message = format!("Made {} triangles", format_count(triangles));
    if mesh.triangles_before > triangles {
        message += &format!(" (simplified from {})", format_count(mesh.triangles_before));
    }
    message += &format!(
        ", {nx} × {ny} × {nz} grid in {} tiles, cells {:.4} wide",
        mesh.tiles, mesh.cell
    );
    if mesh.pieces_removed > 0 {
        message += &format!(", dropped {} small pieces", mesh.pieces_removed);
    }
    message += ".";
    if blockers > 0 {
        message += &format!(
            " {} other splats blocked without being meshed.",
            format_count(blockers)
        );
    }
    if mesh.views > 0 {
        message += &format!(" Used {} capture views", mesh.views);
        if mesh.floaters > 0 {
            message += &format!(", which saw through {} floater cells", mesh.floaters);
        }
        message += ".";
        if mesh.prior_views > 0 {
            message += &format!(
                " Depth priors of {} views filled where the splats were thin",
                mesh.prior_views
            );
            if mesh.priors_dropped > 0 {
                message += &format!(" ({} more disagreed with the splats)", mesh.priors_dropped);
            }
            message += ".";
        }
        if mesh.normal_views > 0 {
            message += &format!(
                " Normal priors of {} views sharpened the surface",
                mesh.normal_views
            );
            if mesh.normals_dropped > 0 {
                message += &format!(" ({} more disagreed with the splats)", mesh.normals_dropped);
            }
            message += ".";
        }
    }
    if mesh.point_outside {
        message += " The camera was outside the splats, so empty space was \
                    carved from outside.";
    }
    message
}

impl Panel for MeshPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::Create),
            icon: gw_plugin_api::icons::POLYGON,
            description: "Turns splats into a smooth, closed mesh layer.",
            help: "Turns the selected splats, or the active layer's, into a smooth, closed \
                  mesh as a new layer. You choose how fine the mesh is and how much to \
                  simplify it.",
            keywords: &["mesh", "surface", "reconstruct", "convert", "meshing"],
            order: 20,
            ..PanelAbout::new("splats-to-mesh", "Mesh from Splats")
        }
    }

    /// Suggested for selected splats, which it then meshes.
    fn selection_bar(&self, ctx: &EditorContext<'_>) -> Option<gw_plugin_api::BarButton<'_>> {
        (ctx.target().selected > 0).then(|| gw_plugin_api::BarButton {
            order: 20,
            ..gw_plugin_api::BarButton::new(self.about().icon)
        })
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let selected = ctx.target().selected;
        let layer = active_splat_layer(ctx);
        let why_not = ctx
            .why_no_job()
            .or(self
                .job
                .is_running()
                .then(|| "Converting. Wait for it to finish.".into()))
            .or((selected == 0 && layer.is_none())
                .then(|| "Pick a splat layer, or select splats.".into()));
        Some(CommandAction {
            hint: "Makes a smooth mesh of the splats' surface as a new layer: of the \
                   selected splats, otherwise of the active layer. Undo, change settings \
                   and convert again to tweak."
                .into(),
            why_not,
            outcome: self.subject_line(selected, layer.map(|l| &*ctx.document().layers()[l].name)),
            ..CommandAction::new("Convert to mesh")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.convert(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        // What it would mesh is the result line (`CommandAction::outcome`),
        // what it made the panel's header.
        self.job.poll();
        self.settings_ui(ui);
        // The selection lies in the active layer. With neither, as once a
        // mesh is made, the layer it was made of.
        let meshed = active_splat_layer(ctx)
            .or((ctx.target().selected > 0).then(|| ctx.document().active_layer()))
            .or(self.meshed);
        if let Some(layer) = meshed {
            self.capture_ui(ui, ctx.document(), layer);
        }
    }
}

impl MeshPanel {
    /// Which splats converting now would mesh, given how many are selected
    /// and the name of the splat layer that's active, if one is.
    fn subject_line(&self, selected: usize, layer: Option<&str>) -> String {
        if selected > 0 && self.others_block {
            format!(
                "{} selected splats, the other shown ones blocking",
                format_count(selected)
            )
        } else if selected > 0 {
            format!("{} selected splats", format_count(selected))
        } else if let Some(name) = layer
            && self.others_block
        {
            format!("The visible splats of “{name}”, the other shown ones blocking")
        } else if let Some(name) = layer {
            format!("The visible splats of “{name}”")
        } else {
            String::new()
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let d = Self::default();
        value_line(
            ui,
            "Mesh",
            (&mut self.subject, &d.subject),
            d.subject.label(),
            |ui, v| {
                choice(ui, |ui| {
                    Subject::ALL
                        .into_iter()
                        .map(|subject| {
                            ui.selectable_value(v, subject, subject.label())
                                .on_hover_text(subject.hint())
                        })
                        .reduce(|a, b| a | b)
                        .expect("a subject")
                })
            },
        );
        checkbox_line(
            ui,
            "Other shown splats block",
            (&mut self.others_block, d.others_block),
        )
        .on_hover_text(
            "Mesh the selected splats (or the active layer's), with the other shown \
             ones, in this layer or others, shaping the surface but not meshed: plugs \
             over windows keep the inside from being carved out, and a part meshed \
             with the rest of the scene shown is the whole scene's mesh, cut open at \
             the part's edge.",
        );
        let simplifying = match self.simplify() {
            Width::Cells(n) => n > 0.0,
            Width::Size(size) => size > 0.0,
        };
        ui.indent("rims", |ui| {
            ui.add_enabled_ui(self.others_block && simplifying, |ui| {
                checkbox_line(
                    ui,
                    "Keep the cut exact",
                    (&mut self.settings.keep_rims, d.settings.keep_rims),
                )
            })
            .inner
            .on_hover_text(
                "Don't simplify the rim where the mesh is cut open, so it meets a mesh \
                 of the rest made the same way (the rest selected, these blocking, the \
                 same cells) exactly. Unticked, the rim is smoothed and simplified too, \
                 moving about half as far as Simplify lets the rest.",
            )
            .on_disabled_hover_text("Only with other shown splats blocking, when simplifying.");
        });
        let last = f32::from_bits(self.last_cell.load(Ordering::Relaxed));
        self.main_rows(ui, last);
        checkbox_line(
            ui,
            "Fit to splats",
            (&mut self.settings.fit, d.settings.fit),
        )
        .on_hover_text(
            "Move the surface into the middle of the splats it wraps. Without it, \
                 surfaces lie around their outermost splats and come out puffed up.",
        );
        checkbox_line(
            ui,
            "Hide the splats",
            (&mut self.hide_splats, d.hide_splats),
        )
        .on_hover_text("Hide the splats the mesh is made of (undo shows them again).");
        checkbox_line(ui, "Unlit", (&mut self.unlit, d.unlit)).on_hover_text(
            "Show the splats' colors as they are. Untick to light the mesh like other \
                 meshes, which shows its shape better.",
        );
        widgets::advanced(ui, "mesh advanced", |ui| {
            self.advanced_rows(ui, simplifying, last);
        });
    }

    /// The settings' lines: the cells, simplifying and smoothing. `last` is
    /// the last mesh's cell size (0 for none).
    fn main_rows(&mut self, ui: &mut egui::Ui, last: f32) {
        let d = Self::default();
        let mut picked_last = false;
        value_line(
            ui,
            "Cells",
            (&mut self.by_size, &d.by_size),
            "By count",
            |ui, v| {
                let picked = count_or_size(ui, v, CELLS_BY);
                // The last mesh's cell size, to mesh another part with the
                // same detail: an icon, as a number on the line takes the
                // room of the value column's sliders.
                if last > 0.0 {
                    let button = ui.add(
                        egui::Button::new(gw_plugin_api::icons::CLOCK_COUNTER_CLOCKWISE)
                            .frame(false),
                    );
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            "Use the last mesh's cells",
                        )
                    });
                    picked_last = button
                        .on_hover_text(format!(
                            "Use the cell size of the last mesh made, {last:.5}, to mesh \
                             another part with the same detail."
                        ))
                        .clicked();
                }
                picked
            },
        );
        if self.by_size {
            // No default: a size in scene units depends on the scene.
            let value = self
                .size
                .get_or_insert(if last > 0.0 { last } else { 0.01 });
            labeled_line(ui, "Size", |ui| {
                // Read before `DragValue` borrows `value` mutably.
                let speed = *value * 0.01;
                ui.add(
                    egui::DragValue::new(value)
                        .speed(speed)
                        .range(1e-6..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text(
                    "Cell width in scene units. Details smaller than a cell or two \
                     are lost; halving it takes about 4 × as long.",
                );
            });
        } else {
            value_line(
                ui,
                "Count",
                (&mut self.count, &d.count),
                &format!("{} cells", d.count),
                |ui, v| {
                    ui.add(
                        egui::Slider::new(v, 32..=4096)
                            .logarithmic(true)
                            .suffix(" cells"),
                    )
                    .on_hover_text(
                        "Cells along the longest side of what's meshed. Details smaller \
                             than a cell or two are lost. Large grids are worked through in \
                             tiles; doubling it takes about 4 × as long.",
                    )
                },
            );
        }
        if picked_last {
            self.by_size = true;
            self.size = Some(last);
        }
        value_line(
            ui,
            "Simplify",
            (&mut self.simplify_by_size, &d.simplify_by_size),
            "In cells",
            |ui, v| count_or_size(ui, v, SIMPLIFY_BY),
        );
        let hint = "Merges triangles where that moves the surface less than this, \
                    so flat areas get large triangles. Edges and corners keep \
                    theirs. 0 keeps them all.";
        if self.simplify_by_size {
            // What the cells gave with the last mesh's cells.
            let value = self.simplify_size.get_or_insert(if last > 0.0 {
                last * self.simplify_cells
            } else {
                0.003
            });
            labeled_line(ui, "Distance", |ui| {
                // Read before `DragValue` borrows `value` mutably.
                let speed = (*value * 0.01).max(1e-6);
                ui.add(
                    egui::DragValue::new(value)
                        .speed(speed)
                        .range(0.0..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text(hint);
            });
        } else {
            value_line(
                ui,
                "Distance",
                (&mut self.simplify_cells, &d.simplify_cells),
                &format!("{} cells", d.simplify_cells),
                |ui, v| {
                    ui.add(
                        egui::Slider::new(v, 0.0..=2.0)
                            .suffix(" cells")
                            .max_decimals(2),
                    )
                    .on_hover_text(hint)
                },
            );
        }
        let smoothing = d.settings.smoothing;
        value_line(
            ui,
            "Smoothing",
            (&mut self.settings.smoothing, &smoothing),
            &format!("{smoothing} cells"),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=4.0).suffix(" cells"))
                    .on_hover_text("Blurs the splats' opacity before finding the surface.")
            },
        );
    }

    /// The advanced settings' lines (color detail only counts when
    /// `simplifying`).
    fn advanced_rows(&mut self, ui: &mut egui::Ui, simplifying: bool, last: f32) {
        let d = Self::default();
        let ds = d.settings;
        let s = &mut self.settings;
        value_line(
            ui,
            "Color detail",
            (&mut s.color_detail, &ds.color_detail),
            &ds.color_detail.to_string(),
            |ui, v| {
                ui.add_enabled(simplifying, egui::Slider::new(v, 0.0..=4.0))
                    .on_hover_text(
                        "How much color changes hold back simplifying: higher keeps more \
                         triangles where colors change, 0 simplifies by shape alone.",
                    )
                    .on_disabled_hover_text("Only when simplifying.")
            },
        );
        value_line(
            ui,
            "Relax",
            (&mut s.relax, &ds.relax),
            &format!("{} steps", ds.relax),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0..=50).suffix(" steps"))
                    .on_hover_text("Evens out the mesh's faces without shrinking it.")
            },
        );
        value_line(
            ui,
            "Surface opacity",
            (&mut s.level, &ds.level),
            &ds.level.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.05..=0.95)).on_hover_text(
                    "How opaque the splats must be where the surface lies. Lower \
                     makes the mesh fuller and follows fainter splats.",
                )
            },
        );
        value_line(
            ui,
            "Close gaps",
            (&mut s.close_gaps, &ds.close_gaps),
            &format!("{} cells", ds.close_gaps),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0..=6).suffix(" cells"))
                    .on_hover_text(
                        "Holes about twice this wide are closed when filling the inside \
                         (Object and Room). Wider, it also joins surfaces near each \
                         other, such as a railing's bars: for the gaps around a house's \
                         windows, use Close openings.",
                    )
            },
        );
        value_line(
            ui,
            "Close openings",
            (&mut self.openings_by_size, &d.openings_by_size),
            "By count",
            |ui, v| count_or_size(ui, v, OPENINGS_BY),
        );
        let hint = "Openings into a closed-off space, such as the gaps around a \
                    house's windows, stay closed up to about twice this wide, so \
                    its inside is filled. Unlike Close gaps, it doesn't join \
                    surfaces elsewhere, such as a railing's bars. Never less than \
                    Close gaps; a space no wider than this isn't found.";
        if self.openings_by_size {
            // What the count gave with the last mesh's cells.
            let value = self.openings_size.get_or_insert(if last > 0.0 {
                last * self.openings_count as f32
            } else {
                0.1
            });
            labeled_line(ui, "Width", |ui| {
                // Read before `DragValue` borrows `value` mutably.
                let speed = (*value * 0.01).max(1e-6);
                ui.add(
                    egui::DragValue::new(value)
                        .speed(speed)
                        .range(0.0..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text(hint);
            });
        } else {
            value_line(
                ui,
                "Width",
                (&mut self.openings_count, &d.openings_count),
                &format!("{} cells", d.openings_count),
                |ui, v| {
                    ui.add(
                        egui::Slider::new(v, 1..=64)
                            .logarithmic(true)
                            .suffix(" cells"),
                    )
                    .on_hover_text(hint)
                },
            );
        }
        let s = &mut self.settings;
        value_line(
            ui,
            "Drop pieces under",
            (&mut s.min_piece, &ds.min_piece),
            &format!("{:.0} %", ds.min_piece * 100.0),
            |ui, v| {
                ui.add(
                    egui::Slider::new(v, 0.0..=0.5)
                        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                        .custom_parser(|t| {
                            t.trim_end_matches('%')
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .map(|v| v / 100.0)
                        }),
                )
                .on_hover_text("Pieces smaller than this share of the largest are floaters.")
            },
        );
        value_line(
            ui,
            "Ignore splats under",
            (&mut s.min_opacity, &ds.min_opacity),
            &ds.min_opacity.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=0.5))
                    .on_hover_text("Fainter splats are left out: haze and floaters.")
            },
        );
    }
}

impl MeshPanel {
    /// The option to use a capture's views, if `layer`, the one meshed, has
    /// a capture.
    fn capture_ui(&mut self, ui: &mut egui::Ui, doc: &Document, layer: usize) {
        // The layer meshed last counts while hidden: its mesh hid it ("Hide
        // the splats"), and Update undoes that before meshing it again.
        let hidden_by_mesh = self.meshed == Some(layer)
            && doc
                .layers()
                .get(layer)
                .is_some_and(|l| !l.is_shown() && !l.is_mesh() && l.capture.is_some());
        let Some(layer) = self
            .capture_layer(doc, layer)
            .or(hidden_by_mesh.then_some(layer))
        else {
            return;
        };
        let name = &doc.layers()[layer].name;
        let d = Self::default();
        checkbox_line(
            ui,
            "Use the capture's views",
            (&mut self.use_views, d.use_views),
        )
        .on_hover_text(format!(
            "Render the splats' depth from the cameras of “{name}”'s capture: the \
                 surface goes where the photos see it (not around the outermost \
                 splats), and floaters they saw through go."
        ));
        let (depth, normals) = (has_priors(doc, layer), has_normals(doc, layer));
        let carving = self.subject != Subject::Open;
        ui.add_enabled_ui(self.use_views, |ui| {
            ui.indent("views", |ui| {
                ui.add_enabled_ui(carving, |ui| {
                    checkbox_line(
                        ui,
                        "Fill what no camera saw",
                        (&mut self.settings.fill_unseen, d.settings.fill_unseen),
                    )
                })
                .inner
                .on_hover_text(
                    "Count space none of the photos saw as inside: the backs of things \
                     (under a deck, behind where the splats were cropped, inside walls) \
                     aren't meshed. Where that space meets space the photos saw, the mesh \
                     is left open.",
                )
                .on_disabled_hover_text("Not with Open, which fills nothing.");
                if depth {
                    checkbox_line(
                        ui,
                        "Fill thin spots from depth priors",
                        (&mut self.use_priors, d.use_priors),
                    )
                    .on_hover_text(
                        "Where the splats are too faint to show a surface from a \
                                 view, use that photo's depth estimate instead (refit to \
                                 the splats' depth; views that still disagree are left \
                                 out). Only near splats: what you deleted stays deleted.",
                    );
                }
                if normals {
                    checkbox_line(
                        ui,
                        "Sharpen with normal priors",
                        (&mut self.use_normals, d.use_normals),
                    )
                    .on_hover_text(
                        "Use the photos' normal estimates: rays they show grazing \
                                 a surface count less, and the mesh's vertices move onto \
                                 the surfaces the views see, which brings back edges and \
                                 corners that smoothing rounds off (by up to a cell). \
                                 Views whose normals disagree with the splats are left \
                                 out.",
                    );
                }
            });
        });
    }
}

/// Whether layer `layer`'s capture has normal priors whose convention is
/// known.
fn has_normals(doc: &Document, layer: usize) -> bool {
    doc.layers()
        .get(layer)
        .and_then(|l| l.capture.as_ref())
        .is_some_and(|c| c.priors.normals.is_some() && c.views_with_normals() > 0)
}

/// Whether layer `layer`'s capture has depth priors to use.
fn has_priors(doc: &Document, layer: usize) -> bool {
    doc.layers()
        .get(layer)
        .and_then(|l| l.capture.as_ref())
        .is_some_and(|c| c.anchored_views() > 0)
}

/// The cells line's ways to give its length, for [`count_or_size`].
const CELLS_BY: [(&str, &str); 2] = [
    (
        "By count",
        "A number of cells along the longest side of what's meshed: \
                             smaller parts get finer cells.",
    ),
    (
        "By size",
        "Cells of a set size in scene units: the same detail whatever is \
                             meshed, so parts of a scene meshed one by one match.",
    ),
];

/// The simplify line's ways to give its length, for [`count_or_size`].
const SIMPLIFY_BY: [(&str, &str); 2] = [
    (
        "In cells",
        "In cells: finer cells keep more triangles everywhere, flat \
                             areas too.",
    ),
    (
        "By size",
        "In scene units: finer cells keep more triangles only where \
                             they show more shape, such as thin bars, not on flat areas.",
    ),
];

/// The openings line's ways to give its length, for [`count_or_size`].
const OPENINGS_BY: [(&str, &str); 2] = [
    ("By count", "In cells: finer cells close narrower openings."),
    (
        "By size",
        "In scene units: the same openings close whatever the cells.",
    ),
];

/// How a length is given: in cells (`false`) or in scene units (`true`),
/// each option's word and tooltip.
fn count_or_size(
    ui: &mut egui::Ui,
    by_size: &mut bool,
    options: [(&str, &str); 2],
) -> egui::Response {
    let [(cells, cells_hint), (size, size_hint)] = options;
    choice(ui, |ui| {
        ui.selectable_value(by_size, false, cells)
            .on_hover_text(cells_hint)
            | ui.selectable_value(by_size, true, size)
                .on_hover_text(size_hint)
    })
}
