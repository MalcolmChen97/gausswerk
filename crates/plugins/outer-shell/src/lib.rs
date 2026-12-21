//! The Outer Shell panel: selects the faces of a mesh layer that can't be
//! seen from outside (the inside of a scanned building, seen at most through
//! a window; see [`visibility`]), to be fixed up with the selection
//! tools and then split off or deleted.

pub mod visibility;

use std::sync::Arc;

use glam::{Mat4, Vec3};
use gw_core::layer::LayerContent;
use gw_core::mesh::{Id, Material, Mesh, MeshScene, Primitive};
use gw_core::{Edit, Faces, Layer, SelectionMode};
use gw_plugin_api::{
    CommandAction, EditorContext, JobOutput, Panel, PanelAbout, PanelKind, Role, egui, glam,
    gw_core,
};
use gw_plugin_kit::widgets::{PanelJob, checkbox_line, format_count, value_line};
use gw_plugin_kit::{Slot, active_mesh_layer, widgets};

use crate::visibility::{FaceVisibility, Split, VisibilitySettings, face_visibility};

/// The Outer Shell plugin.
pub struct OuterShellPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    OuterShellPlugin
}

impl gw_plugin_api::Plugin for OuterShellPlugin {
    fn id(&self) -> &str {
        "gausswerk.outer-shell"
    }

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
    measured: Slot<Measured>,
    shown: Option<Shown>,
    /// The hidden faces' look in the preview.
    tint: Arc<Material>,
    /// How many faces are hidden as of the last frame drawn; `None` until
    /// the active layer is measured. For [`Panel::action`].
    hidden_shown: Option<usize>,
    job: PanelJob,
}

/// The share of directions a face is seen from under which it's hidden,
/// to start with.
const DEFAULT_THRESHOLD: f32 = 0.05;

impl Default for ShellPanel {
    fn default() -> Self {
        Self {
            settings: VisibilitySettings::default(),
            threshold: DEFAULT_THRESHOLD,
            blockers: true,
            preview: true,
            mode: SelectionMode::Set,
            measured: Slot::default(),
            shown: None,
            tint: Arc::new(Material {
                name: "Hidden faces".into(),
                base_color: [1.0, 0.0, 0.0, 1.0],
                double_sided: true,
                unlit: true,
                ..Material::default()
            }),
            hidden_shown: None,
            job: PanelJob::default(),
        }
    }
}

impl Panel for ShellPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::Select),
            icon: gw_plugin_api::icons::CUBE_TRANSPARENT,
            description: "Selects the faces of a mesh that can't be seen from outside.",
            help: "Selects the faces of a mesh that can't be seen from outside, such as the \
                  inside of a scanned building, to delete them or split them off.",
            keywords: &["interior", "inside", "hidden faces", "clean up"],
            order: 0,
            ..PanelAbout::new("outer-shell", "Outer Shell")
        }
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let why_not = ctx
            .why_no_edit()
            .or(self
                .job
                .is_running()
                .then(|| "Measuring. Wait for it to finish.".into()))
            .or(match self.hidden_shown {
                None => Some("Measure the active mesh layer first.".into()),
                Some(0) => Some("No face is hidden from outside.".into()),
                Some(_) => None,
            });
        Some(CommandAction {
            hint: "Selects the hidden faces. Fix the selection up with the selection tools \
                   (a click picks a face), then split them off (Edit → Split Off Selected \
                   Faces) or delete them."
                .into(),
            why_not,
            ..CommandAction::new("Select hidden faces")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        let Some(key) = self.key(ctx.document(), active_mesh_layer(ctx)) else {
            return;
        };
        let hidden = self.measured.with(|measured| {
            let measured = measured.filter(|m| m.key == key)?;
            Some(
                measured
                    .visibility
                    .hidden_faces(&key.scene, key.layer, self.threshold),
            )
        });
        if let Some(hidden) = hidden {
            let edit = Edit::SelectFaces {
                faces: Faces::Hits(hidden),
                mode: self.mode,
            };
            ctx.edit("Select Hidden Faces", edit);
            // The preview would hide the selection.
            self.preview = false;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.hidden_shown = None;
        let doc = ctx.document();
        let Some((index, layer, _)) = widgets::mesh_layer(
            ui,
            doc,
            active_mesh_layer(ctx),
            "Make a mesh layer active to split off the faces that can't be seen from \
             outside, such as the inside of a scanned building.",
        ) else {
            return;
        };
        let Some(key) = self.key(doc, active_mesh_layer(ctx)) else {
            return;
        };

        let running = self.job.poll();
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
        let d = VisibilitySettings::default();
        value_line(
            ui,
            "Directions",
            (&mut self.settings.directions, &d.directions),
            &d.directions.to_string(),
            |ui, v| {
                ui.add(egui::Slider::new(v, 16..=1024).logarithmic(true))
                    .on_hover_text("More directions measure more finely, and take longer.")
            },
        );
        value_line(
            ui,
            "Detail",
            (&mut self.settings.resolution, &d.resolution),
            &format!("{} px", d.resolution),
            |ui, v| {
                ui.add(
                    egui::Slider::new(v, 256..=4096)
                        .logarithmic(true)
                        .suffix(" px"),
                )
                .on_hover_text(
                    "Pixels across each view from the sky (views from below have half \
                     as many). Faces seen through gaps narrower than a pixel count as \
                     hidden there.",
                )
            },
        );
        let others = key.blockers.len();
        // Built for its blockers' default: the rest is the panel's state.
        let blockers = Self::default().blockers;
        checkbox_line(
            ui,
            "Other mesh layers block",
            (&mut self.blockers, blockers),
        )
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

        // A clone, so that `measured_ui` can borrow `self` meanwhile.
        let slot = self.measured.clone();
        slot.with(|measured| match measured.filter(|m| m.key == key) {
            Some(measured) => self.measured_ui(ui, ctx, &key, layer, measured),
            None => self.shown = None,
        });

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
        {
            let faces = Faces::Selected;
            ctx.edit("Split Off Selected Faces", Edit::SplitOffFaces { faces });
            // Adding the layer made it the active one; the shell stays active.
            ctx.set_active_layer(index);
        }
    }
}

impl ShellPanel {
    /// What a measurement of mesh layer `index` is for: the layer, its
    /// shown faces and place, and the blockers. `None` without a mesh
    /// layer.
    fn key(&self, doc: &gw_core::Document, index: Option<usize>) -> Option<Key> {
        let index = index?;
        let layer = doc.layers().get(index).filter(|l| !l.removed)?;
        let scene = layer.mesh_scene()?;
        Some(Key {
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
        })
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
        let (index, scene) = (key.layer, &key.scene);
        ui.separator();
        let dragging = value_line(
            ui,
            "Hidden under",
            (&mut self.threshold, &DEFAULT_THRESHOLD),
            &format!("{:.1} %", DEFAULT_THRESHOLD * 100.0),
            |ui, v| {
                ui.add(
                    egui::Slider::new(v, 0.0..=0.5)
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
            },
        )
        .dragged();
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
        // How the action's selection combines with the current one.
        widgets::selection_mode(ui, &mut self.mode, false);
        self.hidden_shown = Some(hidden);
    }

    /// Measures the layer's faces in a background job, which leaves the
    /// result in `self.measured`.
    fn measure(&mut self, ctx: &mut EditorContext<'_>, key: Key) {
        // Cloning a scene copies only its node list; the meshes are shared.
        let scene = key.scene.clone();
        let to_world = key.transform;
        let blockers = key.blockers.clone();
        let up = ctx.camera().up_frame * Vec3::Y;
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
            Ok(JobOutput {
                message,
                ..Default::default()
            }
            .hand_back(move || slot.put(measured)))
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
