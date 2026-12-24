//! The Primitives panel: creates planes, discs, boxes, spheres and cylinders
//! made of splats or triangles, each as a new layer. Splats patch holes,
//! such as ground that no photo saw from above; meshes make simple
//! stand-ins, such as blockers over a scan's windows.

use std::sync::Arc;

use glam::Vec3;
use gw_core::color::srgb_to_linear;
use gw_core::maths::median;
use gw_core::mesh::{Material, Mesh, MeshScene};
use gw_core::primitive::{self, ColorSource, MeshDetail, SelectionSample, Shape, SplatStyle};
use gw_core::{Edit, LayerChange, NewLayer, Trs};
use gw_plugin_api::{
    CommandAction, EditorContext, Panel, PanelAbout, PanelKind, Role, egui, glam, gw_core, icons,
};
use gw_plugin_kit::widgets::{self, checkbox_line, choice, icon_value, labeled_line, value_line};

/// The Primitives plugin.
pub struct PrimitivesPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    PrimitivesPlugin
}

impl gw_plugin_api::Plugin for PrimitivesPlugin {
    fn id(&self) -> &str {
        "gausswerk.primitives"
    }

    fn name(&self) -> &str {
        "Primitives"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(PrimitivesPanel::default());
    }
}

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

    fn icon(self) -> &'static str {
        match self {
            Self::Plane => icons::SQUARE,
            Self::Disc => icons::CIRCLE,
            Self::Box => icons::CUBE,
            Self::Sphere => icons::SPHERE,
            Self::Cylinder => icons::CYLINDER,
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
        }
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
        let d = MeshDetail::default();
        match self.kind {
            Kind::Plane | Kind::Box => value_line(
                ui,
                "Subdivisions",
                (&mut self.detail.subdivisions, &d.subdivisions),
                &d.subdivisions.to_string(),
                |ui, v| {
                    ui.add(egui::DragValue::new(v).range(1..=256))
                        .on_hover_text("Quads along each edge of a face, so parts can be selected.")
                },
            ),
            Kind::Disc | Kind::Sphere | Kind::Cylinder => value_line(
                ui,
                "Segments",
                (&mut self.detail.segments, &d.segments),
                &d.segments.to_string(),
                |ui, v| {
                    ui.add(egui::DragValue::new(v).range(3..=512))
                        .on_hover_text("Vertices around the shape.")
                },
            ),
        };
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

    /// The Make and Shape lines: what it makes.
    fn what_lines(&mut self, ui: &mut egui::Ui) {
        let d = Self::default();
        value_line(
            ui,
            "Make",
            (&mut self.output, &d.output),
            "Splats",
            |ui, v| {
                choice(ui, |ui| {
                    ui.selectable_value(v, Output::Splats, "Splats")
                        .on_hover_text("Flat splats on the surface, for patching holes.")
                        | ui.selectable_value(v, Output::Mesh, "Mesh").on_hover_text(
                            "Triangles, for stand-ins such as blockers over windows.",
                        )
                })
            },
        );
        value_line(
            ui,
            "Shape",
            (&mut self.kind, &d.kind),
            d.kind.label(),
            |ui, v| {
                choice(ui, |ui| {
                    Kind::ALL
                        .into_iter()
                        .map(|kind| icon_value(ui, v, kind, kind.icon(), kind.label()))
                        .reduce(|a, b| a | b)
                        .expect("a kind")
                })
            },
        );
    }

    fn size_fields(&mut self, ui: &mut egui::Ui, enabled: bool) {
        let speed = (self.size.max_element() * 0.005).max(1e-4);
        // No defaults: a shape starts sized to the view.
        let field = |ui: &mut egui::Ui, label: &str, value: &mut f32| {
            labeled_line(ui, label, |ui| {
                ui.add_enabled(
                    enabled,
                    egui::DragValue::new(value)
                        .speed(speed)
                        .range(1e-4..=f32::MAX)
                        .max_decimals(4),
                )
                .on_disabled_hover_text("Fitted to the selection.");
            });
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
    /// Whether the shape would be too many splats or triangles to create
    /// (`fitted`: sized to the selection, so its count isn't known yet).
    fn too_many(&self, fitted: bool) -> bool {
        match self.output {
            Output::Splats => !fitted && self.shape().estimate_count(self.spacing) > MAX_SPLATS,
            Output::Mesh => self.shape().triangle_count(self.detail) > MAX_TRIANGLES,
        }
    }

    /// The result line: how many splats or triangles it will make. The
    /// count of splats sized to the selection is known once they're made.
    fn outcome(&self, fitted: bool) -> String {
        match self.output {
            Output::Splats if fitted => "Sized to the selection".to_owned(),
            Output::Splats => format!(
                "≈ {} splats",
                widgets::format_count(self.shape().estimate_count(self.spacing))
            ),
            // The size doesn't change the count, so it's known when fitted too.
            Output::Mesh => format!(
                "{} triangles",
                widgets::format_count(self.shape().triangle_count(self.detail))
            ),
        }
    }

    fn create(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let use_selection = self.at_selection && ctx.target().is_selection();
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
                let rotation = ctx.target().orientation;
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
                    local.y = median(&mut heights).unwrap_or(local.y);
                }
                (rotation * local, rotation)
            }
            _ => (ctx.camera().target, ctx.camera().up_frame),
        };

        let shape = self.shape();
        let solid = Vec3::from(self.solid.map(|c| c as f32 / 255.0));
        // The shape's own axes become the layer's, so moving the layer (with
        // nothing selected) and Local orientation follow the primitive.
        let transform = Trs {
            translation: center,
            rotation,
            scale: Vec3::ONE,
        };
        // What it made, said in passing.
        let made;
        let content = match self.output {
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
                made = format!(
                    "{}: {} splats",
                    self.kind.label(),
                    widgets::format_count(cloud.len())
                );
                NewLayer::Splats(cloud)
            }
            Output::Mesh => {
                let color = match (self.color_mode, &sample) {
                    (ColorMode::Solid, _) | (_, None) => solid,
                    (_, Some(s)) => s.mean_color,
                };
                let material = Arc::new(self.material(color));
                let primitive = primitive::to_mesh(shape.triangles(self.detail), material);
                made = format!(
                    "{}: {} triangles",
                    self.kind.label(),
                    widgets::format_count(primitive.triangle_count())
                );
                let mesh = Mesh::new(self.kind.label(), vec![primitive]);
                NewLayer::Mesh(MeshScene::single(mesh))
            }
        };
        let edit = Edit::Batch(vec![
            // Deselect, so transform tools act on the new layer as a whole.
            Edit::deselect_all(),
            Edit::AddLayer {
                name: self.kind.label().into(),
                content,
                settings: vec![LayerChange::Transform(transform)],
                select: false,
            },
        ]);
        ctx.edit(format!("Create {}", self.kind.label()), edit);
        ctx.say(made);
    }
}

impl Panel for PrimitivesPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::Create),
            icon: gw_plugin_api::icons::SHAPES,
            description: "Adds planes, discs, boxes, spheres and cylinders.",
            help: "Adds a plane, disc, box, sphere or cylinder, made of splats or \
                  triangles, as a new layer. Splats patch holes, such as ground that no \
                  photo saw; meshes make simple stand-ins, such as blockers over windows.",
            keywords: &[
                "cube", "box", "sphere", "plane", "cylinder", "shape", "add", "create",
            ],
            order: 0,
            ..PanelAbout::new("primitives", "Primitives")
        }
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let fitted = self.at_selection && ctx.target().is_selection();
        let why_not = ctx.why_no_edit().or(self
            .too_many(fitted)
            .then(|| "Too many. Make it smaller or coarser.".into()));
        Some(CommandAction {
            hint: "Adds it as a new layer. Move it with the transform tools.".into(),
            why_not,
            outcome: self.outcome(fitted),
            ..CommandAction::new(format!("Create {}", self.kind.label()))
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.create(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if !self.sized {
            // Start at a size that fits the view.
            let size = round_nicely(ctx.camera().distance * 0.3).max(1e-3);
            self.size = Vec3::splat(size);
            self.spacing = round_nicely(size / 50.0);
            self.sized = true;
        }
        let has_selection = ctx.target().is_selection();
        let d = Self::default();

        self.what_lines(ui);
        let mesh = self.output == Output::Mesh;
        ui.separator();

        checkbox_line(
            ui,
            "At the selection",
            (&mut self.at_selection, d.at_selection),
        )
        .on_hover_text(
            "Place it in the selection, turned to its axes (a plane lies in a flat \
             selection). Without a selection, or unticked, it goes to the point the \
             camera orbits around (middle-click to move that).",
        );
        ui.add_enabled_ui(self.at_selection, |ui| {
            ui.indent("fit", |ui| {
                checkbox_line(ui, "Fit size to it", (&mut self.fit_size, d.fit_size));
                if !mesh {
                    checkbox_line(
                        ui,
                        "Match its splat size",
                        (&mut self.match_spacing, d.match_spacing),
                    )
                    .on_hover_text("Set the spacing from the size of the selected splats.");
                }
            });
        })
        .response
        .on_disabled_hover_text("Only when placed at the selection.");
        let fitted = self.at_selection && has_selection;

        self.size_fields(ui, !(fitted && self.fit_size));
        if mesh {
            self.detail_fields(ui);
        } else {
            let speed = (self.spacing * 0.01).max(1e-5);
            labeled_line(ui, "Spacing", |ui| {
                ui.add_enabled(
                    !(fitted && self.match_spacing),
                    egui::DragValue::new(&mut self.spacing)
                        .speed(speed)
                        .range(1e-5..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text("Distance between neighbouring splats.")
                .on_disabled_hover_text("Matched to the selected splats.");
            });
        }
        ui.separator();

        // A mesh primitive has one color: Texture makes it the average
        // (`create`), shown as that, and is its default. The choice is kept
        // for splats unless it's changed here.
        let (mut shown, color_default) = match (mesh, self.color_mode) {
            (true, ColorMode::Texture) => (ColorMode::Average, ColorMode::Average),
            (true, mode) => (mode, ColorMode::Average),
            (false, mode) => (mode, d.color_mode),
        };
        let before = shown;
        let color_text = if mesh { "Average" } else { "Texture" };
        value_line(
            ui,
            "Color",
            (&mut shown, &color_default),
            color_text,
            |ui, v| {
                choice(ui, |ui| {
                    let mut r = ui.selectable_value(v, ColorMode::Solid, "Solid")
                        | ui.selectable_value(v, ColorMode::Average, "Average")
                            .on_hover_text("The average color of the selected splats and faces.");
                    if !mesh {
                        r |= ui
                            .selectable_value(v, ColorMode::Texture, "Texture")
                            .on_hover_text(
                                "Each splat gets the color of a random selected splat, so the \
                                 primitive takes on the selection's texture.",
                            );
                    }
                    r
                })
            },
        );
        if shown != before {
            self.color_mode = shown;
        }
        if self.color_mode == ColorMode::Solid {
            value_line(
                ui,
                "Solid color",
                (&mut self.solid, &d.solid),
                "grey",
                |ui, v| ui.color_edit_button_srgb(v),
            );
        } else if !has_selection {
            ui.label(
                egui::RichText::new("Nothing selected: the solid color is used.")
                    .small()
                    .weak(),
            );
        }
        if !mesh {
            widgets::advanced(ui, "primitive advanced", |ui| {
                widgets::splat_style_ui(
                    ui,
                    (&mut self.style, d.style),
                    (&mut self.jitter, d.jitter),
                );
                widgets::variation_ui(ui, (&mut self.variation, d.variation));
            });
        }
    }
}
