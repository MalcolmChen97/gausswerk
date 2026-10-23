//! The Outer Shell panel: splits the faces of a mesh layer that can't be
//! seen from outside (the inside of a scanned building, seen at most through
//! a window) off into a layer of their own (see `gw_core::visibility`).

use std::sync::{Arc, Mutex};

use glam::Vec3;
use gw_core::layer::LayerContent;
use gw_core::mesh::{Id, Material, Mesh, MeshScene, Primitive};
use gw_core::visibility::{FaceVisibility, Split, VisibilitySettings, face_visibility};
use gw_core::{AddLayer, Batch, Command, Layer, SetLayer};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, JobOutput, Panel, PanelCategory};

use crate::bake_panel::format_count;
use crate::job_ui::PanelJob;

/// What a measurement was made of: (document id, revision, layer index).
type Key = (Id, u64, usize);

struct Measured {
    key: Key,
    visibility: FaceVisibility,
    /// Every triangle's share, sorted, to count the hidden ones at any
    /// threshold without a pass over them all.
    sorted: Vec<f32>,
}

/// The split at a threshold, and the preview drawn from it.
struct Shown {
    key: Key,
    threshold: f32,
    split: Split,
    preview: MeshScene,
}

pub struct ShellPanel {
    settings: VisibilitySettings,
    /// Faces seen from less than this share of the directions are hidden.
    threshold: f32,
    preview: bool,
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
            preview: true,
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

    fn category(&self) -> PanelCategory {
        PanelCategory::Process
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let index = doc.active_layer;
        let Some((layer, scene)) = doc
            .layers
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
        let key = (doc.id, doc.revision, index);

        let running = self.job.ui(ui);
        ui.horizontal_wrapped(|ui| {
            if running {
                return;
            }
            if ui
                .add_enabled(ctx.running_job.is_none(), egui::Button::new("Measure"))
                .on_hover_text(
                    "Looks at the layer from every direction and counts, for each face, \
                     the directions it's seen from outside: from the sky, or from below \
                     out of a place open to the sky (so eaves seen from the patio count, \
                     but not ceilings seen through an open underside).",
                )
                .clicked()
            {
                self.measure(ctx, key, layer, scene);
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

        let measured = self.measured.lock().unwrap_or_else(|e| e.into_inner());
        let Some(measured) = measured.as_ref().filter(|m| m.key == key) else {
            self.shown = None;
            return;
        };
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
            .is_none_or(|s| s.key != key || s.threshold != self.threshold);
        if stale && !dragging {
            let split = measured.visibility.split(scene, self.threshold);
            let preview = preview_scene(&split, &self.tint);
            self.shown = Some(Shown {
                key,
                threshold: self.threshold,
                split,
                preview,
            });
        }
        let shown = self.shown.as_ref().filter(|s| s.key == key);
        if self.preview
            && let Some(shown) = shown
        {
            let mut layer = layer.clone();
            layer.content = LayerContent::Mesh(shown.preview.clone());
            ctx.preview_layer(index, layer);
        }
        if ui
            .add_enabled(
                hidden > 0 && shown.is_some_and(|s| s.threshold == self.threshold),
                egui::Button::new("Split off hidden faces"),
            )
            .on_hover_text(
                "Moves the hidden faces to a new mesh layer, hidden, so the outer shell \
                 and the inside can be exported separately. Undo puts them back.",
            )
            .clicked()
            && let Some(shown) = shown
        {
            let mut shell = layer.clone();
            shell.content = LayerContent::Mesh(shown.split.seen.clone());
            let mut inside = layer.clone();
            inside.name = format!("{} inside", layer.name);
            inside.visible = false;
            inside.content = LayerContent::Mesh(shown.split.hidden.clone());
            let commands: Vec<Box<dyn Command>> = vec![
                Box::new(SetLayer {
                    name: "Split off".into(),
                    index,
                    old: layer.clone(),
                    new: shell,
                }),
                Box::new(AddLayer::mesh("Split off", inside)),
            ];
            ctx.execute(Batch {
                name: "Split Off Hidden Faces".into(),
                commands,
            });
            // Adding the layer made it the active one; the shell stays active.
            ctx.set_active_layer(index);
        }
    }
}

impl ShellPanel {
    /// Measures the layer's faces in a background job, which leaves the
    /// result in `self.measured`.
    fn measure(&mut self, ctx: &mut EditorContext<'_>, key: Key, layer: &Layer, scene: &MeshScene) {
        // Cloning a scene copies only its node list; the meshes are shared.
        let scene = scene.clone();
        let to_world = layer.transform.matrix();
        let up = ctx.camera.up_frame * Vec3::Y;
        let settings = self.settings;
        let slot = self.measured.clone();
        let handle = ctx.run_job("Measure visibility", move |progress| {
            let visibility =
                face_visibility(&scene, to_world, up, &settings, progress.span(0.0, 1.0))?;
            let mut sorted: Vec<f32> = visibility.all().collect();
            sorted.sort_unstable_by(f32::total_cmp);
            let message = format!(
                "Measured {} faces from {} directions.",
                format_count(sorted.len()),
                settings.directions
            );
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Measured {
                key,
                visibility,
                sorted,
            });
            Ok(JobOutput {
                command: None,
                message,
            })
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
