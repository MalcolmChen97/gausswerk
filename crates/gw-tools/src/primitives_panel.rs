//! The Primitives panel: creates planes, discs, boxes, spheres and cylinders
//! made of splats, each as a new layer. Useful for patching holes, such as
//! ground that no photo saw from above.

use glam::Vec3;
use gw_core::primitive::{self, ColorSource, SelectionSample, Shape, SplatStyle};
use gw_core::{AddLayer, Batch, Command, Layer, SelectionChange, Trs};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory};

/// More splats than this in one primitive is almost certainly a typo in
/// the spacing, and would take a while to make.
const MAX_SPLATS: usize = 4_000_000;

/// How many selected splats to sample for colors and sizes.
const SAMPLE: usize = 4096;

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
    kind: Kind,
    /// Full extents along the shape's X, Y and Z. Round shapes use X as their
    /// diameter; the cylinder's height is Y.
    size: Vec3,
    spacing: f32,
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
            kind: Kind::Plane,
            size: Vec3::ONE,
            spacing: 0.02,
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
            );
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
        let estimate = self.shape().estimate_count(self.spacing);
        let too_many = !fitted && estimate > MAX_SPLATS;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !too_many,
                    egui::Button::new(format!("Create {}", self.kind.label())),
                )
                .on_hover_text("Adds it as a new layer. Move it with the transform tools.")
                .clicked()
            {
                self.create(ctx);
            }
            let note = if fitted {
                self.status.clone()
            } else if too_many {
                format!("≈ {estimate} splats: too many, increase the spacing.")
            } else {
                format!("≈ {estimate} splats")
            };
            ui.label(egui::RichText::new(note).small().weak());
        });
    }

    fn create(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let use_selection = self.at_selection && ctx.target.selected > 0;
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
                if self.match_spacing {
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
        // Too fine a spacing for the size (say, fitted to a huge selection
        // of tiny splats): coarsen it rather than make millions of splats.
        let min_spacing = (shape.area() / MAX_SPLATS as f32).sqrt();
        self.spacing = self.spacing.max(min_spacing);

        let source = match (self.color_mode, &sample) {
            (ColorMode::Average, Some(s)) => ColorSource::Solid(s.mean_color),
            (ColorMode::Texture, Some(s)) => ColorSource::Palette(s.colors.clone()),
            _ => ColorSource::Solid(Vec3::from(self.solid.map(|c| c as f32 / 255.0))),
        };
        let surfels = shape.surfels(self.spacing, self.jitter, self.seed);
        let colors = primitive::colors(&source, surfels.len(), self.variation, self.seed);
        let cloud = primitive::surfels_to_cloud(&surfels, &colors, &self.style);
        self.seed = self.seed.wrapping_add(1);
        self.status = format!("{}: {} splats", self.kind.label(), cloud.len());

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
        let mut commands: Vec<Box<dyn Command>> = Vec::new();
        // Deselect, so transform tools act on the new layer as a whole.
        if let Some(none) = SelectionChange::select_none(doc) {
            commands.push(Box::new(none));
        }
        commands.push(Box::new(AddLayer::new("Add", cloud, layer, false)));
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

    fn category(&self) -> PanelCategory {
        PanelCategory::Generate
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if !self.sized {
            // Start at a size that fits the view.
            let size = round_nicely(ctx.camera.distance * 0.3).max(1e-3);
            self.size = Vec3::splat(size);
            self.spacing = round_nicely(size / 50.0);
            self.sized = true;
        }
        let has_selection = ctx.target.selected > 0;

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
                ui.checkbox(&mut self.match_spacing, "Match its splat size")
                    .on_hover_text("Set the spacing from the size of the selected splats.");
            });
        });
        let fitted = self.at_selection && has_selection;

        egui::Grid::new("primitive size")
            .num_columns(2)
            .show(ui, |ui| {
                self.size_fields(ui, !(fitted && self.fit_size));
                let speed = (self.spacing * 0.01).max(1e-5);
                ui.label("Spacing");
                ui.add_enabled(
                    !(fitted && self.match_spacing),
                    egui::DragValue::new(&mut self.spacing)
                        .speed(speed)
                        .range(1e-5..=f32::MAX)
                        .max_decimals(5),
                )
                .on_hover_text("Distance between neighbouring splats.");
                ui.end_row();
            });
        ui.separator();

        splat_style_ui(ui, "primitive style", &mut self.style, &mut self.jitter);
        ui.separator();

        ui.horizontal_wrapped(|ui| {
            ui.label("Color");
            ui.selectable_value(&mut self.color_mode, ColorMode::Solid, "Solid");
            ui.selectable_value(&mut self.color_mode, ColorMode::Average, "Average")
                .on_hover_text("The average color of the selected splats.");
            ui.selectable_value(&mut self.color_mode, ColorMode::Texture, "Texture")
                .on_hover_text(
                    "Each splat gets the color of a random selected splat, so the \
                     primitive takes on the selection's texture.",
                );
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
        ui.horizontal(|ui| {
            ui.label("Variation");
            ui.add(egui::Slider::new(&mut self.variation, 0.0..=0.5))
                .on_hover_text("Random brightness changes per splat.");
        });
    }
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
