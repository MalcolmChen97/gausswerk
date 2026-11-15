//! The Outer Shell panel: selects the faces of a mesh layer that can't be
//! seen from outside (the inside of a scanned building, seen at most through
//! a window; see [`visibility`]), to be fixed up with the selection
//! tools and then split off or deleted.

pub mod visibility;

use std::sync::{Arc, Mutex};

use crate::visibility::{FaceVisibility, Split, VisibilitySettings, face_visibility};
use glam::{Mat4, Vec3};
use gw_core::faces::{FaceChange, split_off_selected_faces};
use gw_core::layer::LayerContent;
use gw_core::mesh::{Id, Material, Mesh, MeshScene, Primitive};
use gw_core::{Layer, SelectionMode};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, JobOutput, Panel, PanelCategory, glam, gw_core};
use gw_plugin_kit::widgets;

use gw_plugin_kit::widgets::{PanelJob, format_count};

/// The Outer Shell plugin.
pub struct OuterShellPlugin;

impl gw_plugin_api::Plugin for OuterShellPlugin {
    fn name(&self) -> &str {
        "Outer Shell"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(ShellPanel::default());
    }
}

/// What a measurement was made of: the document and layer, and the
/// layer's meshes and placement then. (Other edits, like selecting faces,
/// keep a measurement.)
#[derive(Clone, PartialEq)]
struct Key {
    doc: Id,
    layer: usize,
    /// Compares meshes by identity, so quickly.
    scene: MeshScene,
    transform: Mat4,
    /// The other shown mesh layers' scenes and transforms, if they block.
    blockers: Vec<(MeshScene, Mat4)>,
}

struct Measured {
    key: Key,
    visibility: FaceVisibility,
    /// Every triangle's share, sorted, to count the hidden ones at any
    /// threshold without a pass over them all.
    sorted: Vec<f32>,
}

/// The preview of the split at a threshold.
struct Shown {
    key: Key,
    threshold: f32,
    preview: MeshScene,
}

pub struct ShellPanel {
    settings: VisibilitySettings,
    /// Faces seen from less than this share of the directions are hidden.
    threshold: f32,
    /// Other shown mesh layers block the views.
    blockers: bool,
    preview: bool,
    /// How "Select hidden faces" combines with the selection.
    mode: SelectionMode,
    /// Filled in by the measuring job.
    measured: Arc<Mutex<Option<Measured>>>,
    shown: Option<Shown>,
    /// The hidden faces' look in the preview.
    tint: Arc<Material>,
    job: PanelJob,
}

impl Default for ShellPanel {
    fn default() -> Self {
        Self {
            settings: VisibilitySettings::default(),
            threshold: 0.05,
            blockers: true,
            preview: true,
            mode: SelectionMode::Set,
            measured: Arc::default(),
            shown: None,
            tint: Arc::new(Material {
                name: "Hidden faces".into(),
                base_color: [1.0, 0.0, 0.0, 1.0],
                double_sided: true,
                unlit: true,
                ..Material::default()
            }),
            job: PanelJob::default(),
        }
    }
}

impl Panel for ShellPanel {
    fn title(&self) -> &str {
        "Outer Shell"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::CUBE_TRANSPARENT
    }

    fn hint(&self) -> Option<&str> {
        Some("Select the faces of a mesh that can't be seen from outside")
    }

    fn keywords(&self) -> &[&str] {
        &["interior", "inside", "hidden faces", "clean up"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Process
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let index = doc.active_layer();
        let Some((layer, scene)) = doc
            .layers()
            .get(index)
            .filter(|l| !l.removed)
            .and_then(|l| Some((l, l.mesh_scene()?)))
        else {
            ui.label(
                egui::RichText::new(
                    "Make a mesh layer active to split off the faces that can't be seen \
                     from outside, such as the inside of a scanned building.",
                )
                .small()
                .weak(),
            );
            return;
        };
        let key = Key {
            doc: doc.id(),
            layer: index,
            scene: scene.clone(),
            transform: layer.transform.matrix(),
            blockers: if self.blockers {
                doc.layers()
                    .iter()
                    .enumerate()
                    .filter(|(i, l)| *i != index && !l.removed && l.visible)
                    .filter_map(|(_, l)| Some((l.mesh_scene()?.clone(), l.transform.matrix())))
                    .collect()
            } else {
                Vec::new()
            },
        };

        let running = self.job.ui(ui);
        ui.horizontal_wrapped(|ui| {
            if running {
                return;
            }
            if widgets::add_unless(
                ui,
                ctx.why_no_job().as_deref(),
                egui::Button::new("Measure"),
            )
            .on_hover_text(
                "Looks at the layer from every direction and counts, for each face, \
                     the directions it's seen from outside: from the sky, or from below \
                     out of a place open to the sky (so eaves seen from the patio count, \
                     but not ceilings seen through an open underside).",
            )
            .clicked()
            {
                self.measure(ctx, key.clone());
            }
            if !self.job.status.is_empty() {
                ui.label(egui::RichText::new(&self.job.status).small().weak());
            }
        });
        egui::Grid::new("shell settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Directions");
                ui.add(
                    egui::Slider::new(&mut self.settings.directions, 16..=1024).logarithmic(true),
                )
                .on_hover_text("More directions measure more finely, and take longer.");
                ui.end_row();
                ui.label("Detail");
                ui.add(
                    egui::Slider::new(&mut self.settings.resolution, 256..=4096)
                        .logarithmic(true)
                        .suffix(" px"),
                )
                .on_hover_text(
                    "Pixels across each view from the sky (views from below have half \
                     as many). Faces seen through gaps narrower than a pixel count as \
                     hidden there.",
                );
                ui.end_row();
            });
        let others = key.blockers.len();
        ui.checkbox(&mut self.blockers, "Other mesh layers block")
            .on_hover_text(
                "The other shown mesh layers block the views like the measured one, without \
                 being measured: put stand-ins over windows or other openings that let the \
                 sky in. Showing, hiding or changing them takes a new measurement.",
            );
        if self.blockers && others > 0 {
            ui.label(
                egui::RichText::new(format!(
                    "{others} blocking layer{}",
                    if others == 1 { "" } else { "s" }
                ))
                .small()
                .weak(),
            );
        }

        let slot = self.measured.clone();
        let measured = slot.lock().unwrap_or_else(|e| e.into_inner());
        match measured.as_ref().filter(|m| m.key == key) {
            Some(measured) => self.measured_ui(ui, ctx, &key, layer, measured),
            None => self.shown = None,
        }
        drop(measured);

        let selected = doc.selected_face_count();
        if ui
            .add_enabled(selected > 0, egui::Button::new("Split off selected faces"))
            .on_hover_text(
                "Moves the selected faces to a new mesh layer, so the outer shell and the \
                 inside can be exported separately (also Edit → Split Off Selected \
                 Faces). Undo puts them back.",
            )
            .on_disabled_hover_text("Select some faces first.")
            .clicked()
            && let Some(split) = split_off_selected_faces(doc)
        {
            ctx.execute(split);
            // Adding the layer made it the active one; the shell stays active.
            ctx.set_active_layer(index);
        }
    }
}

impl ShellPanel {
    /// The threshold, preview and selecting, once the layer is measured.
    fn measured_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        key: &Key,
        layer: &Layer,
        measured: &Measured,
    ) {
        let (doc, index, scene) = (ctx.document, key.layer, &key.scene);
        ui.separator();
        let mut dragging = false;
        egui::Grid::new("shell split")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Hidden under");
                dragging = ui
                    .add(
                        egui::Slider::new(&mut self.threshold, 0.0..=0.5)
                            .custom_formatter(|v, _| format!("{:.1} %", v * 100.0))
                            .custom_parser(|t| {
                                let v = t.trim_end_matches('%').trim().parse::<f64>().ok()?;
                                Some(v / 100.0)
                            }),
                    )
                    .on_hover_text(
                        "Faces seen from less than this share of the directions count as \
                     hidden. Outer walls see about half of them.",
                    )
                    .dragged();
                ui.end_row();
            });
        let total = measured.sorted.len();
        let hidden = measured.sorted.partition_point(|&s| s < self.threshold);
        ui.label(
            egui::RichText::new(format!(
                "{} of {} faces hidden ({:.1} %)",
                format_count(hidden),
                format_count(total),
                hidden as f64 / total.max(1) as f64 * 100.0
            ))
            .small()
            .weak(),
        );
        ui.checkbox(&mut self.preview, "Preview")
            .on_hover_text("Shows the hidden faces in red.");

        // Splitting takes a pass over the mesh: not on every step of a drag.
        let stale = self
            .shown
            .as_ref()
            .is_none_or(|s| s.key != *key || s.threshold != self.threshold);
        if stale && !dragging {
            let split = measured.visibility.split(scene, self.threshold);
            let preview = preview_scene(&split, &self.tint);
            self.shown = Some(Shown {
                key: key.clone(),
                threshold: self.threshold,
                preview,
            });
        }
        let shown = self.shown.as_ref().filter(|s| s.key == *key);
        if self.preview
            && let Some(shown) = shown
        {
            let mut layer = layer.clone();
            layer.content = LayerContent::Mesh(shown.preview.clone());
            ctx.preview_layer(index, layer);
        }
        ui.horizontal_wrapped(|ui| {
            widgets::selection_mode(ui, &mut self.mode, false);
            let select = ui
                .add_enabled(hidden > 0, egui::Button::new("Select hidden faces"))
                .on_hover_text(
                    "Selects the hidden faces. Fix the selection up with the selection \
                     tools (a click picks a face), then split them off or delete them.",
                )
                .on_disabled_hover_text("No face is hidden from outside.")
                .clicked();
            if select
                && let Some(change) = FaceChange::from_hits(
                    "Select Hidden Faces",
                    doc,
                    &measured
                        .visibility
                        .hidden_faces(scene, index, self.threshold),
                    self.mode,
                )
            {
                ctx.execute(change);
                // The preview would hide the selection.
                self.preview = false;
            }
        });
    }

    /// Measures the layer's faces in a background job, which leaves the
    /// result in `self.measured`.
    fn measure(&mut self, ctx: &mut EditorContext<'_>, key: Key) {
        // Cloning a scene copies only its node list; the meshes are shared.
        let scene = key.scene.clone();
        let to_world = key.transform;
        let blockers = key.blockers.clone();
        let up = ctx.camera.up_frame * Vec3::Y;
        let settings = self.settings;
        let slot = self.measured.clone();
        let handle = ctx.run_job("Measure visibility", move |progress| {
            let span = progress.span(0.0, 1.0);
            let visibility = face_visibility(&scene, to_world, &blockers, up, &settings, span)?;
            let mut sorted: Vec<f32> = visibility.all().collect();
            sorted.sort_unstable_by(f32::total_cmp);
            let message = format!(
                "Measured {} faces from {} directions.",
                format_count(sorted.len()),
                settings.directions
            );
            let measured = Measured {
                key,
                visibility,
                sorted,
            };
            // Stored from the UI thread, which reads `slot` every frame:
            // on the web it mustn't wait for a lock a worker holds.
            Ok(JobOutput {
                command: None,
                message,
                ..Default::default()
            }
            .then(move |_| *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(measured)))
        });
        self.job.start(handle);
    }
}

/// The seen faces as they are and the hidden ones in `tint`.
fn preview_scene(split: &Split, tint: &Arc<Material>) -> MeshScene {
    let mut scene = split.seen.clone();
    let offset = scene.nodes.len();
    for node in &split.hidden.nodes {
        let mut node = node.clone();
        node.parent = node.parent.map(|p| p + offset);
        node.mesh = node.mesh.map(|mesh| {
            let primitives = mesh
                .primitives
                .iter()
                .map(|p| Primitive {
                    id: Id::new(),
                    material: tint.clone(),
                    ..p.clone()
                })
                .collect();
            Arc::new(Mesh::new(mesh.name.clone(), primitives))
        });
        scene.nodes.push(node);
    }
    scene
}
