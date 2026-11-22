//! The Splats to Mesh panel: turns the selected (or all visible) splats
//! into a smooth, closed mesh layer (see `gw_op_meshing`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gw_core::mesh::{Material, Mesh, MeshScene, Primitive};
use gw_core::{AddLayer, Batch, Command, Document, FlagSelected, Layer, SetLayer, SplatState};
use gw_io::capture::{CaptureViews, MapSize, PriorKinds, ViewPick};
use gw_op_meshing::{Cells, EmptySpace, MeshSettings, MeshSource, Width};
use gw_plugin_api::egui;
use gw_plugin_api::{
    EditorContext, JobError, JobOutput, Panel, PanelCategory, Span, ViewOutput, ViewRequest,
    gw_core,
};

use gw_plugin_kit::widgets::{self, PanelJob, format_count};

/// The Splats to Mesh plugin.
pub struct SplatsToMeshPlugin;

impl gw_plugin_api::Plugin for SplatsToMeshPlugin {
    fn name(&self) -> &str {
        "Splats to Mesh"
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
    subject: Subject,
    /// With a selection, the other shown splats shape the surface (they
    /// fill openings, so the flood fill stays out) without being meshed.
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
        let doc = ctx.document;
        let source = if self.others_block {
            MeshSource::gather_with_blockers(doc)
        } else {
            MeshSource::gather(doc)
        };
        let Some(source) = source else {
            return;
        };
        let blockers = source.blockers;
        // Hiding is built against the document as it is now, as the job's
        // command is.
        let hide: Vec<Box<dyn Command>> = if !self.hide_splats {
            Vec::new()
        } else if source.from_selection {
            FlagSelected::new("Hide", doc, SplatState::HIDDEN)
                .into_iter()
                .map(|c| Box::new(c) as Box<dyn Command>)
                .collect()
        } else {
            doc.layers()
                .iter()
                .enumerate()
                .filter(|(_, l)| l.is_shown() && !l.is_mesh())
                .map(|(index, l)| {
                    Box::new(SetLayer {
                        name: "Hide layer".into(),
                        index,
                        old: l.clone(),
                        new: Layer {
                            visible: false,
                            ..l.clone()
                        },
                    }) as Box<dyn Command>
                })
                .collect()
        };
        let empty = match self.subject {
            Subject::Object => EmptySpace::Outside,
            Subject::Room => EmptySpace::Around(ctx.camera.eye),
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
            .capture_layer(doc)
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
                // dimmed saw through sub-pixel bars (porch railings), so the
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
                        message +=
                            &format!(" ({} more disagreed with the splats)", mesh.priors_dropped);
                    }
                    message += ".";
                }
                if mesh.normal_views > 0 {
                    message += &format!(
                        " Normal priors of {} views sharpened the surface",
                        mesh.normal_views
                    );
                    if mesh.normals_dropped > 0 {
                        message +=
                            &format!(" ({} more disagreed with the splats)", mesh.normals_dropped);
                    }
                    message += ".";
                }
            }
            if mesh.point_outside {
                message += " The camera was outside the splats, so empty space was \
                            carved from outside.";
            }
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
            let mut commands: Vec<Box<dyn Command>> = vec![Box::new(AddLayer::mesh(
                "Add mesh",
                Layer::mesh("Mesh", scene),
            ))];
            commands.extend(hide);
            Ok(JobOutput {
                command: Some(Box::new(Batch {
                    name: "Splats to Mesh".into(),
                    commands,
                })),
                message,
                ..Default::default()
            })
        };
        let handle = match views {
            Some((views, request, priors)) => {
                let mut source = source;
                let each = Arc::clone(&views);
                ctx.run_view_job(
                    "Splats to Mesh",
                    request,
                    move |k, image| each.map(k, image),
                    move |maps, progress| {
                        // Adding priors reads and fits a file per view.
                        let split = if priors { 0.15 } else { 0.0 };
                        source.views = Some(views.finish(maps, progress.span(0.0, split))?);
                        work(source, progress.span(split, 1.0))
                    },
                )
            }
            None => ctx.run_job("Splats to Mesh", move |progress| {
                work(source, progress.span(0.0, 1.0))
            }),
        };
        self.job.start(handle);
    }

    /// The splat layer whose capture's views can help: the active layer if
    /// it's shown and has one, else the first shown layer that has one.
    fn capture_layer(&self, doc: &Document) -> Option<usize> {
        let usable = |i: usize| {
            doc.layers()
                .get(i)
                .is_some_and(|l| l.is_shown() && !l.is_mesh() && l.capture.is_some())
        };
        if usable(doc.active_layer()) {
            return Some(doc.active_layer());
        }
        (0..doc.layers().len()).find(|&i| usable(i))
    }
}

impl Panel for MeshPanel {
    fn title(&self) -> &str {
        "Splats to Mesh"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::POLYGON
    }

    fn hint(&self) -> Option<&str> {
        Some("Turn splats into a smooth, closed mesh layer")
    }

    fn keywords(&self) -> &[&str] {
        &["mesh", "surface", "reconstruct", "convert", "meshing"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Process
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if !self.job.ui(ui) {
            let doc = ctx.document;
            let selected = ctx.target.selected;
            let has_splats = selected > 0 || !doc.splats().is_empty();
            ui.horizontal_wrapped(|ui| {
                let why_not = ctx
                    .why_no_job()
                    .or((!has_splats).then(|| "There are no splats to convert.".into()));
                if widgets::add_unless(ui, why_not.as_deref(), egui::Button::new("Convert to mesh"))
                    .on_hover_text(
                        "Makes a smooth mesh of the splats' surface as a new layer. Undo, \
                         change settings and convert again to tweak.",
                    )
                    .clicked()
                {
                    self.convert(ctx);
                }
                let what = if selected > 0 && self.others_block {
                    format!(
                        "{} selected splats, the other shown ones blocking",
                        format_count(selected)
                    )
                } else if selected > 0 {
                    format!("{} selected splats", format_count(selected))
                } else {
                    "all visible splats (select some to mesh only those)".to_owned()
                };
                ui.label(egui::RichText::new(what).small().weak());
                if !self.job.status.is_empty() {
                    ui.label(egui::RichText::new(&self.job.status).small().weak());
                }
            });
        }
        ui.separator();
        self.settings_ui(ui, ctx.target.selected > 0);
        self.capture_ui(ui, ctx.document);
    }
}

impl MeshPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "the panel's settings, section by section"
    )]
    fn settings_ui(&mut self, ui: &mut egui::Ui, has_selection: bool) {
        ui.horizontal(|ui| {
            for subject in Subject::ALL {
                ui.selectable_value(&mut self.subject, subject, subject.label())
                    .on_hover_text(subject.hint());
            }
        });
        ui.add_enabled(
            has_selection,
            egui::Checkbox::new(&mut self.others_block, "Other shown splats block"),
        )
        .on_hover_text(
            "Mesh the selected splats, with the other shown ones shaping the surface \
             but not meshed: plugs over windows keep the inside from being carved \
             out, and a part meshed with the rest of the scene shown is the whole \
             scene's mesh, cut open at the part's edge.",
        )
        .on_disabled_hover_text("Select the splats to mesh first.");
        let simplifying = match self.simplify() {
            Width::Cells(n) => n > 0.0,
            Width::Size(size) => size > 0.0,
        };
        ui.indent("rims", |ui| {
            ui.add_enabled(
                has_selection && self.others_block && simplifying,
                egui::Checkbox::new(&mut self.settings.keep_rims, "Keep the cut exact"),
            )
            .on_hover_text(
                "Don't simplify the rim where the mesh is cut open, so it meets a mesh \
                 of the rest made the same way (the rest selected, these blocking, the \
                 same cells) exactly. Unticked, the rim is smoothed and simplified too, \
                 moving about half as far as Simplify lets the rest.",
            )
            .on_disabled_hover_text("Only with other shown splats blocking, when simplifying.");
        });
        // Borrowing the fields one by one lets the closure below change
        // several of them (borrowing `self` whole would allow only one).
        let Self {
            settings: s,
            by_size,
            count,
            size,
            openings_by_size,
            openings_count,
            openings_size,
            simplify_by_size,
            simplify_cells,
            simplify_size,
            last_cell,
            ..
        } = self;
        let last = f32::from_bits(last_cell.load(Ordering::Relaxed));
        egui::Grid::new("mesh settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Cells");
                ui.horizontal(|ui| {
                    ui.selectable_value(by_size, false, "By count")
                        .on_hover_text(
                            "A number of cells along the longest side of what's meshed: \
                         smaller parts get finer cells.",
                        );
                    ui.selectable_value(by_size, true, "By size").on_hover_text(
                        "Cells of a set size in scene units: the same detail whatever is \
                         meshed, so parts of a scene meshed one by one match.",
                    );
                });
                ui.end_row();
                ui.label("");
                ui.horizontal(|ui| {
                    if *by_size {
                        let value = size.get_or_insert(if last > 0.0 { last } else { 0.01 });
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
                    } else {
                        ui.add(
                            egui::Slider::new(count, 32..=4096)
                                .logarithmic(true)
                                .suffix(" cells"),
                        )
                        .on_hover_text(
                            "Cells along the longest side of what's meshed. Details smaller \
                             than a cell or two are lost. Large grids are worked through in \
                             tiles; doubling it takes about 4 × as long.",
                        );
                    }
                    if last > 0.0
                        && ui
                            .small_button(format!("Last: {last:.5}"))
                            .on_hover_text(
                                "Use the cell size of the last mesh made, to mesh another \
                                 part with the same detail.",
                            )
                            .clicked()
                    {
                        *by_size = true;
                        *size = Some(last);
                    }
                });
                ui.end_row();
                ui.label("Simplify");
                ui.horizontal(|ui| {
                    ui.selectable_value(simplify_by_size, false, "In cells")
                        .on_hover_text(
                            "In cells: finer cells keep more triangles everywhere, flat \
                             areas too.",
                        );
                    ui.selectable_value(simplify_by_size, true, "By size")
                        .on_hover_text(
                            "In scene units: finer cells keep more triangles only where \
                             they show more shape, such as thin bars, not on flat areas.",
                        );
                });
                ui.end_row();
                ui.label("");
                let hint = "Merges triangles where that moves the surface less than this, \
                            so flat areas get large triangles. Edges and corners keep \
                            theirs. 0 keeps them all.";
                if *simplify_by_size {
                    // What the cells gave with the last mesh's cells.
                    let value = simplify_size.get_or_insert(if last > 0.0 {
                        last * *simplify_cells
                    } else {
                        0.003
                    });
                    // Read before `DragValue` borrows `value` mutably.
                    let speed = (*value * 0.01).max(1e-6);
                    ui.add(
                        egui::DragValue::new(value)
                            .speed(speed)
                            .range(0.0..=f32::MAX)
                            .max_decimals(5),
                    )
                    .on_hover_text(hint);
                } else {
                    ui.add(
                        egui::Slider::new(simplify_cells, 0.0..=2.0)
                            .suffix(" cells")
                            .max_decimals(2),
                    )
                    .on_hover_text(hint);
                }
                ui.end_row();
                ui.label("Smoothing");
                ui.add(egui::Slider::new(&mut s.smoothing, 0.0..=4.0).suffix(" cells"))
                    .on_hover_text("Blurs the splats' opacity before finding the surface.");
                ui.end_row();
            });
        ui.checkbox(&mut s.fit, "Fit to splats").on_hover_text(
            "Move the surface into the middle of the splats it wraps. Without it, \
                 surfaces lie around their outermost splats and come out puffed up.",
        );
        ui.checkbox(&mut self.hide_splats, "Hide the splats")
            .on_hover_text("Hide the splats the mesh is made of (undo shows them again).");
        ui.checkbox(&mut self.unlit, "Unlit").on_hover_text(
            "Show the splats' colors as they are. Untick to light the mesh like other \
                 meshes, which shows its shape better.",
        );
        widgets::advanced(ui, "mesh advanced", |ui| {
            egui::Grid::new("mesh advanced settings")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Color detail");
                    ui.add_enabled(
                        simplifying,
                        egui::Slider::new(&mut s.color_detail, 0.0..=4.0),
                    )
                    .on_hover_text(
                        "How much color changes hold back simplifying: higher keeps more \
                         triangles where colors change, 0 simplifies by shape alone.",
                    )
                    .on_disabled_hover_text("Only when simplifying.");
                    ui.end_row();
                    ui.label("Relax");
                    ui.add(egui::Slider::new(&mut s.relax, 0..=50).suffix(" steps"))
                        .on_hover_text("Evens out the mesh's faces without shrinking it.");
                    ui.end_row();
                    ui.label("Surface opacity");
                    ui.add(egui::Slider::new(&mut s.level, 0.05..=0.95))
                        .on_hover_text(
                            "How opaque the splats must be where the surface lies. Lower \
                             makes the mesh fuller and follows fainter splats.",
                        );
                    ui.end_row();
                    ui.label("Close gaps");
                    ui.add(egui::Slider::new(&mut s.close_gaps, 0..=6).suffix(" cells"))
                        .on_hover_text(
                            "Holes about twice this wide are closed when filling the inside \
                             (Object and Room). Wider, it also joins surfaces near each \
                             other, such as a railing's bars: for the gaps around a house's \
                             windows, use Close openings.",
                        );
                    ui.end_row();
                    ui.label("Close openings");
                    ui.horizontal(|ui| {
                        ui.selectable_value(openings_by_size, false, "By count")
                            .on_hover_text("In cells: finer cells close narrower openings.");
                        ui.selectable_value(openings_by_size, true, "By size")
                            .on_hover_text(
                                "In scene units: the same openings close whatever the cells.",
                            );
                    });
                    ui.end_row();
                    ui.label("");
                    let hint = "Openings into a closed-off space, such as the gaps around a \
                                house's windows, stay closed up to about twice this wide, so \
                                its inside is filled. Unlike Close gaps, it doesn't join \
                                surfaces elsewhere, such as a railing's bars. Never less than \
                                Close gaps; a space no wider than this isn't found.";
                    if *openings_by_size {
                        // What the count gave with the last mesh's cells.
                        let value = openings_size.get_or_insert(if last > 0.0 {
                            last * *openings_count as f32
                        } else {
                            0.1
                        });
                        // Read before `DragValue` borrows `value` mutably.
                        let speed = (*value * 0.01).max(1e-6);
                        ui.add(
                            egui::DragValue::new(value)
                                .speed(speed)
                                .range(0.0..=f32::MAX)
                                .max_decimals(5),
                        )
                        .on_hover_text(hint);
                    } else {
                        ui.add(
                            egui::Slider::new(openings_count, 1..=64)
                                .logarithmic(true)
                                .suffix(" cells"),
                        )
                        .on_hover_text(hint);
                    }
                    ui.end_row();
                    ui.label("Drop pieces under");
                    ui.add(
                        egui::Slider::new(&mut s.min_piece, 0.0..=0.5)
                            .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                            .custom_parser(|t| {
                                t.trim_end_matches('%')
                                    .trim()
                                    .parse::<f64>()
                                    .ok()
                                    .map(|v| v / 100.0)
                            }),
                    )
                    .on_hover_text("Pieces smaller than this share of the largest are floaters.");
                    ui.end_row();
                    ui.label("Ignore splats under");
                    ui.add(egui::Slider::new(&mut s.min_opacity, 0.0..=0.5))
                        .on_hover_text("Fainter splats are left out: haze and floaters.");
                    ui.end_row();
                });
        });
    }
}

impl MeshPanel {
    /// The option to use a capture's views, if a shown layer has a capture.
    fn capture_ui(&mut self, ui: &mut egui::Ui, doc: &Document) {
        let Some(layer) = self.capture_layer(doc) else {
            return;
        };
        let name = &doc.layers()[layer].name;
        ui.checkbox(&mut self.use_views, "Use the capture's views")
            .on_hover_text(format!(
                "Render the splats' depth from the cameras of “{name}”'s capture: the \
                 surface goes where the photos see it (not around the outermost \
                 splats), and floaters they saw through go. What's filled as inside \
                 stays the same."
            ));
        let (depth, normals) = (has_priors(doc, layer), has_normals(doc, layer));
        if depth || normals {
            ui.add_enabled_ui(self.use_views, |ui| {
                ui.indent("priors", |ui| {
                    if depth {
                        ui.checkbox(&mut self.use_priors, "Fill thin spots from depth priors")
                            .on_hover_text(
                                "Where the splats are too faint to show a surface from a \
                                 view, use that photo's depth estimate instead (refit to \
                                 the splats' depth; views that still disagree are left \
                                 out). Only near splats: what you deleted stays deleted.",
                            );
                    }
                    if normals {
                        ui.checkbox(&mut self.use_normals, "Sharpen with normal priors")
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
