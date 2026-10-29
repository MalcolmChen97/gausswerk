//! The Primitives panel: creates planes, discs, boxes, spheres and cylinders
//! made of splats or triangles, each as a new layer. Splats patch holes,
//! such as ground that no photo saw from above; meshes make simple
//! stand-ins, such as blockers over a scan's windows.

use std::sync::Arc;

use glam::Vec3;
use gw_core::faces::FaceChange;
use gw_core::mesh::{Material, Mesh, MeshScene};
use gw_core::primitive::{self, ColorSource, MeshDetail, SelectionSample, Shape, SplatStyle};
use gw_core::{AddLayer, Batch, Command, Layer, LayerContent, SelectionChange, Trs};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, widgets};

/// More splats than this in one primitive is almost certainly a typo in
/// the spacing, and would take a while to make.
const MAX_SPLATS: usize = 4_000_000;

/// How many points of the selection (splats, points on faces) to sample
/// for colors and sizes.
const SAMPLE: usize = 4096;

/// The most triangles a mesh primitive may have.
const MAX_TRIANGLES: usize = 2_000_000;

/// What a primitive is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Splats,
    Mesh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Plane,
    Disc,
    Box,
    Sphere,
    Cylinder,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Plane,
        Self::Disc,
        Self::Box,
        Self::Sphere,
        Self::Cylinder,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Plane => "Plane",
            Self::Disc => "Disc",
            Self::Box => "Box",
            Self::Sphere => "Sphere",
            Self::Cylinder => "Cylinder",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorMode {
    Solid,
    /// The selection's average color.
    Average,
    /// Each splat a random selected splat's color.
    Texture,
}

pub struct PrimitivesPanel {
    output: Output,
    kind: Kind,
    /// Full extents along the shape's X, Y and Z. Round shapes use X as their
    /// diameter; the cylinder's height is Y.
    size: Vec3,
    spacing: f32,
    detail: MeshDetail,
    style: SplatStyle,
    jitter: f32,
    /// Place at (and fit to) the selection when there is one, else at the
    /// camera's target.
    at_selection: bool,
    fit_size: bool,
    match_spacing: bool,
    color_mode: ColorMode,
    solid: [u8; 3],
    variation: f32,
    /// Changed per primitive, so two of them don't share a pattern.
    seed: u64,
    /// Whether sizes have been set from the camera distance yet.
    sized: bool,
    status: String,
}

impl Default for PrimitivesPanel {
    fn default() -> Self {
        Self {
            output: Output::Splats,
            kind: Kind::Plane,
            size: Vec3::ONE,
            spacing: 0.02,
            detail: MeshDetail::default(),
            style: SplatStyle::default(),
            jitter: 0.5,
            at_selection: true,
            fit_size: true,
            match_spacing: true,
            color_mode: ColorMode::Texture,
            solid: [128, 128, 128],
            variation: 0.05,
            seed: 1,
            sized: false,
            status: String::new(),
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Rounds `v` to one significant digit (0.0372 → 0.04), for friendly defaults.
fn round_nicely(v: f32) -> f32 {
    let magnitude = 10f32.powf(v.log10().floor());
    (v / magnitude).round() * magnitude
}

impl PrimitivesPanel {
    fn shape(&self) -> Shape {
        let s = self.size.max(Vec3::splat(1e-4));
        match self.kind {
            Kind::Plane => Shape::Plane {
                width: s.x,
                depth: s.z,
            },
            Kind::Disc => Shape::Disc { radius: s.x * 0.5 },
            Kind::Box => Shape::Box { size: s },
            Kind::Sphere => Shape::Sphere { radius: s.x * 0.5 },
            Kind::Cylinder => Shape::Cylinder {
                radius: s.x * 0.5,
                height: s.y,
            },
        }
    }

    /// A plain material of display color `color` (sRGB, 0..1). Planes and
    /// discs are seen from both sides.
    fn material(&self, color: Vec3) -> Material {
        let [r, g, b] = color.to_array().map(srgb_to_linear);
        Material {
            name: self.kind.label().into(),
            base_color: [r, g, b, 1.0],
            roughness: 0.8,
            double_sided: matches!(self.kind, Kind::Plane | Kind::Disc),
            ..Material::default()
        }
    }

    /// How finely a mesh primitive is divided.
    fn detail_fields(&mut self, ui: &mut egui::Ui) {
        match self.kind {
            Kind::Plane | Kind::Box => {
                ui.label("Subdivisions");
                ui.add(egui::DragValue::new(&mut self.detail.subdivisions).range(1..=256))
                    .on_hover_text("Quads along each edge of a face, so parts can be selected.");
            }
            Kind::Disc | Kind::Sphere | Kind::Cylinder => {
                ui.label("Segments");
                ui.add(egui::DragValue::new(&mut self.detail.segments).range(3..=512))
                    .on_hover_text("Vertices around the shape.");
            }
        }
        ui.end_row();
    }

    /// Sets the size fields from the extents of the selection in its own axes.
    fn fit(&mut self, extent: Vec3) {
        // Keep some size along axes the selection is flat in (a box on a
        // patch of floor), but don't let it vanish.
        let floor = extent.max_element() * 0.05;
        let e = extent.max(Vec3::splat(floor));
        self.size = match self.kind {
            Kind::Plane | Kind::Box => e,
            Kind::Disc => Vec3::splat(e.x.max(e.z)),
            Kind::Sphere => Vec3::splat(e.max_element()),
            Kind::Cylinder => Vec3::new(e.x.max(e.z), e.y, e.x.max(e.z)),
        };
    }

    fn size_fields(&mut self, ui: &mut egui::Ui, enabled: bool) {
        let speed = (self.size.max_element() * 0.005).max(1e-4);
        let field = |ui: &mut egui::Ui, label: &str, value: &mut f32| {
            ui.label(label);
            ui.add_enabled(
                enabled,
                egui::DragValue::new(value)
                    .speed(speed)
                    .range(1e-4..=f32::MAX)
                    .max_decimals(4),
            )
            .on_disabled_hover_text("Fitted to the selection.");
            ui.end_row();
        };
        match self.kind {
            Kind::Plane => {
                field(ui, "Width (X)", &mut self.size.x);
                field(ui, "Depth (Z)", &mut self.size.z);
            }
            Kind::Box => {
                field(ui, "Width (X)", &mut self.size.x);
                field(ui, "Height (Y)", &mut self.size.y);
                field(ui, "Depth (Z)", &mut self.size.z);
            }
            Kind::Disc | Kind::Sphere => field(ui, "Diameter", &mut self.size.x),
            Kind::Cylinder => {
                field(ui, "Diameter", &mut self.size.x);
                field(ui, "Height", &mut self.size.y);
            }
        }
    }

    /// The Create button with the expected splat count (or, when fitted to
    /// the selection, which decides the count, what was made last).
    fn create_row(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, fitted: bool) {
        let (estimate, too_many, count) = match self.output {
            Output::Splats => {
                let n = self.shape().estimate_count(self.spacing);
                (
                    n,
                    !fitted && n > MAX_SPLATS,
                    format!("≈ {} splats", widgets::format_count(n)),
                )
            }
            // The size doesn't change the count, so it's known when fitted too.
            Output::Mesh => {
                let n = self.shape().triangle_count(self.detail);
                (
                    n,
                    n > MAX_TRIANGLES,
                    format!("{} triangles", widgets::format_count(n)),
                )
            }
        };
        let fitted = fitted && self.output == Output::Splats;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !too_many,
                    egui::Button::new(format!("Create {}", self.kind.label())),
                )
                .on_hover_text("Adds it as a new layer. Move it with the transform tools.")
                .on_disabled_hover_text("Too many. Make it smaller or coarser.")
                .clicked()
            {
                self.create(ctx);
            }
            let note = if fitted {
                self.status.clone()
            } else if too_many && self.output == Output::Mesh {
                format!(
                    "{} triangles: too many, use fewer.",
                    widgets::format_count(estimate)
                )
            } else if too_many {
                format!(
                    "≈ {} splats: too many, increase the spacing.",
                    widgets::format_count(estimate)
                )
            } else {
                count
            };
            ui.label(egui::RichText::new(note).small().weak());
        });
    }

    fn create(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let use_selection = self.at_selection && ctx.target.is_selection();
        let match_spacing = self.match_spacing && self.output == Output::Splats;
        let sample = if use_selection || self.color_mode != ColorMode::Solid {
            SelectionSample::new(doc, SAMPLE, self.seed)
        } else {
            None
        };

        // Where it goes: centered in the selection, in its axes (Y = the
        // normal of a flat patch), or at the camera's target, upright.
        let (center, rotation) = match (&sample, use_selection) {
            (Some(sample), true) => {
                let rotation = ctx.target.orientation;
                let (min, max) = sample.bounds_in(rotation);
                if self.fit_size {
                    self.fit(max - min);
                }
                if match_spacing {
                    self.spacing = sample.median_size / self.style.size.max(0.1);
                }
                let mut local = (min + max) * 0.5;
                // A plane or disc goes where most of the surface is, not
                // midway between floaters above and below it.
                if matches!(self.kind, Kind::Plane | Kind::Disc) {
                    let inverse = rotation.inverse();
                    let mut heights: Vec<f32> =
                        sample.positions.iter().map(|&p| (inverse * p).y).collect();
                    let mid = heights.len() / 2;
                    local.y = *heights.select_nth_unstable_by(mid, f32::total_cmp).1;
                }
                (rotation * local, rotation)
            }
            _ => (ctx.camera.target, ctx.camera.up_frame),
        };

        let shape = self.shape();
        let solid = Vec3::from(self.solid.map(|c| c as f32 / 255.0));
        // The shape's own axes become the layer's, so moving the layer (with
        // nothing selected) and Local orientation follow the primitive.
        let layer = Layer {
            transform: Trs {
                translation: center,
                rotation,
                scale: Vec3::ONE,
            },
            ..Layer::new(self.kind.label())
        };
        let add = match self.output {
            Output::Splats => {
                // Too fine a spacing for the size (say, fitted to a huge
                // selection of tiny splats): coarsen it rather than make
                // millions of splats.
                let min_spacing = (shape.area() / MAX_SPLATS as f32).sqrt();
                self.spacing = self.spacing.max(min_spacing);

                let source = match (self.color_mode, &sample) {
                    (ColorMode::Average, Some(s)) => ColorSource::Solid(s.mean_color),
                    (ColorMode::Texture, Some(s)) => ColorSource::Palette(s.colors.clone()),
                    _ => ColorSource::Solid(solid),
                };
                let surfels = shape.surfels(self.spacing, self.jitter, self.seed);
                let colors = primitive::colors(&source, surfels.len(), self.variation, self.seed);
                let cloud = primitive::surfels_to_cloud(&surfels, &colors, &self.style);
                self.seed = self.seed.wrapping_add(1);
                self.status = format!(
                    "{}: {} splats",
                    self.kind.label(),
                    widgets::format_count(cloud.len())
                );
                AddLayer::new("Add", cloud, layer, false)
            }
            Output::Mesh => {
                let color = match (self.color_mode, &sample) {
                    (ColorMode::Solid, _) | (_, None) => solid,
                    (_, Some(s)) => s.mean_color,
                };
                let primitive = shape.triangles(self.detail, Arc::new(self.material(color)));
                self.status = format!(
                    "{}: {} triangles",
                    self.kind.label(),
                    widgets::format_count(primitive.triangle_count())
                );
                let mesh = Mesh::new(self.kind.label(), vec![primitive]);
                let layer = Layer {
                    content: LayerContent::Mesh(MeshScene::single(mesh)),
                    ..layer
                };
                AddLayer::mesh("Add", layer)
            }
        };
        let mut commands: Vec<Box<dyn Command>> = Vec::new();
        // Deselect, so transform tools act on the new layer as a whole.
        if let Some(none) = SelectionChange::select_none(doc) {
            commands.push(Box::new(none));
        }
        if let Some(none) = FaceChange::select_none(doc) {
            commands.push(Box::new(none));
        }
        commands.push(Box::new(add));
        ctx.execute(Batch {
            name: format!("Create {}", self.kind.label()),
            commands,
        });
    }
}

impl Panel for PrimitivesPanel {
    fn title(&self) -> &str {
        "Primitives"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::SHAPES
    }

    fn hint(&self) -> Option<&str> {
        Some("Add planes, discs, boxes, spheres and cylinders")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "cube", "box", "sphere", "plane", "cylinder", "shape", "add", "create",
        ]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Generate
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if !self.sized {
            // Start at a size that fits the view.
            let size = round_nicely(ctx.camera.distance * 0.3).max(1e-3);
            self.size = Vec3::splat(size);
            self.spacing = round_nicely(size / 50.0);
            self.sized = true;
        }
        let has_selection = ctx.target.is_selection();
        let mesh = self.output == Output::Mesh;

        ui.horizontal(|ui| {
            ui.label("Make");
            ui.selectable_value(&mut self.output, Output::Splats, "Splats")
                .on_hover_text("Flat splats on the surface, for patching holes.");
            ui.selectable_value(&mut self.output, Output::Mesh, "Mesh")
                .on_hover_text("Triangles, for stand-ins such as blockers over windows.");
        });
        ui.horizontal_wrapped(|ui| {
            for kind in Kind::ALL {
                ui.selectable_value(&mut self.kind, kind, kind.label());
            }
        });
        self.create_row(ui, ctx, self.at_selection && has_selection);
        ui.separator();

        ui.checkbox(&mut self.at_selection, "At the selection")
            .on_hover_text(
                "Place it in the selection, turned to its axes (a plane lies in a flat \
                 selection). Without a selection, or unticked, it goes to the point the \
                 camera orbits around (double-click to move that).",
            );
        ui.add_enabled_ui(self.at_selection, |ui| {
            ui.indent("fit", |ui| {
                ui.checkbox(&mut self.fit_size, "Fit size to it");
                if !mesh {
                    ui.checkbox(&mut self.match_spacing, "Match its splat size")
                        .on_hover_text("Set the spacing from the size of the selected splats.");
                }
            });
        })
        .response
        .on_disabled_hover_text("Only when placed at the selection.");
        let fitted = self.at_selection && has_selection;

        egui::Grid::new("primitive size")
            .num_columns(2)
            .show(ui, |ui| {
                self.size_fields(ui, !(fitted && self.fit_size));
                if mesh {
                    self.detail_fields(ui);
                    return;
                }
                let speed = (self.spacing * 0.01).max(1e-5);
                ui.label("Spacing");
                ui.add_enabled(
                    !(fitted && self.match_spacing),
                    egui::DragValue::new(&mut self.spacing)
                        .speed(speed)
                        .range(1e-5..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text("Distance between neighbouring splats.")
                .on_disabled_hover_text("Matched to the selected splats.");
                ui.end_row();
            });
        ui.separator();

        if mesh && self.color_mode == ColorMode::Texture {
            // A mesh primitive has one color.
            self.color_mode = ColorMode::Average;
        }

        ui.horizontal_wrapped(|ui| {
            ui.label("Color");
            ui.selectable_value(&mut self.color_mode, ColorMode::Solid, "Solid");
            ui.selectable_value(&mut self.color_mode, ColorMode::Average, "Average")
                .on_hover_text("The average color of the selected splats and faces.");
            if !mesh {
                ui.selectable_value(&mut self.color_mode, ColorMode::Texture, "Texture")
                    .on_hover_text(
                        "Each splat gets the color of a random selected splat, so the \
                         primitive takes on the selection's texture.",
                    );
            }
        });
        if self.color_mode == ColorMode::Solid {
            ui.color_edit_button_srgb(&mut self.solid);
        } else if !has_selection {
            ui.label(
                egui::RichText::new("Nothing selected: the solid color is used.")
                    .small()
                    .weak(),
            );
        }
        if !mesh {
            widgets::advanced(ui, "primitive advanced", |ui| {
                splat_style_ui(ui, "primitive style", &mut self.style, &mut self.jitter);
                variation_ui(ui, &mut self.variation);
            });
        }
    }
}

/// Random brightness changes per splat, for the panels that make splats.
pub(crate) fn variation_ui(ui: &mut egui::Ui, variation: &mut f32) {
    ui.horizontal(|ui| {
        ui.label("Variation");
        ui.add(egui::Slider::new(variation, 0.0..=0.5))
            .on_hover_text("Random brightness changes per splat.");
    });
}

/// Settings for how generated splats look, shared by the panels that make them.
pub(crate) fn splat_style_ui(
    ui: &mut egui::Ui,
    id: &str,
    style: &mut SplatStyle,
    jitter: &mut f32,
) {
    egui::Grid::new(id).num_columns(2).show(ui, |ui| {
        ui.label("Splat size");
        ui.add(egui::Slider::new(&mut style.size, 0.3..=1.5).suffix(" × spacing"))
            .on_hover_text("Around 0.7 the splats blend into a closed surface.");
        ui.end_row();
        ui.label("Thickness");
        ui.add(egui::Slider::new(&mut style.thickness, 0.01..=1.0))
            .on_hover_text("1 makes round blobs, small values flat discs.");
        ui.end_row();
        ui.label("Opacity");
        ui.add(egui::Slider::new(&mut style.opacity, 0.01..=1.0));
        ui.end_row();
        ui.label("Jitter");
        ui.add(egui::Slider::new(jitter, 0.0..=1.0))
            .on_hover_text("Moves splats randomly so their regular pattern doesn't show.");
        ui.end_row();
    });
}
