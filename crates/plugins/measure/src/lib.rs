//! Measuring on the surface, and giving the scene its real-world scale from
//! one measurement (Set length). Keep makes the measurement an object of the
//! scene ([`kept`]).
//!
//! Two modes: Distance measures between clicked points (a chain of them),
//! with each segment's ΔX, ΔY and ΔZ; From plane fits the plane of the
//! surface around a click ([`PlanePicker`]) and measures how far later
//! clicks are from it, square to it: the height between two floors doesn't
//! depend on clicking two points exactly above each other. The Scene's
//! Units section ([`units`]) sets the scale by hand.

mod kept;
pub mod units;

use glam::Vec3;
use gw_core::Edit;
use gw_core::measure::{MeasureKind, Measurement};
use gw_core::scene_setup::{SceneMove, SetLength, set_length};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::{
    ActiveObject, Answer, EditorContext, RequestId, Tool, ToolContext, ToolKey, glam, gw_core,
    icons,
};
use gw_plugin_kit::plane::Plane;
use gw_plugin_kit::widgets;

use gw_plugin_kit::overlay::{label, to_screen};
use gw_plugin_kit::widgets::format_length;
use gw_plugin_kit::{PlanePicker, SurfacePicker, SurfacePoint, plane_of};

/// The Measure plugin.
pub struct MeasurePlugin;

impl gw_plugin_api::Plugin for MeasurePlugin {
    fn name(&self) -> &str {
        "Measure"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(MeasureTool::default());
        registry.register_panel(units::UnitsSection::default());
        registry.register_panel(kept::MeasurementSection::default());
    }
}

const LINE: Color32 = Color32::from_rgb(255, 210, 60);
const PLANE: Color32 = Color32::from_rgb(120, 220, 255);
/// The X, Y and Z axes' colors, as on the gizmos.
const AXES: [Color32; 3] = [
    Color32::from_rgb(230, 80, 80),
    Color32::from_rgb(110, 200, 90),
    Color32::from_rgb(80, 140, 240),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Between clicked points.
    #[default]
    Distance,
    /// From a plane fitted to the surface, square to it.
    FromPlane,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Distance => "Distance",
            Self::FromPlane => "From plane",
        }
    }
}

/// What a click in From plane mode is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// Defines the plane.
    Plane,
    /// Measured from the plane.
    Target,
}

/// Click points to measure; Set length scales the scene so the measurement
/// is as long as typed.
pub struct MeasureTool {
    mode: Mode,
    /// Distance: the measured points, in world space.
    points: Vec<Vec3>,
    picker: SurfacePicker,
    /// From plane: the clicks, in order.
    clicks: Vec<(Role, SurfacePoint)>,
    /// Points (or clicks) placed since Set length last edited the document:
    /// undo takes these back first, then undoes the document as usual, so
    /// Ctrl+Z goes back in the order things happened.
    steps: usize,
    plane_picker: PlanePicker,
    /// Distance: draw each segment's legs along the axes.
    axis_legs: bool,
    /// What the measurement says, for the options panel (which has no
    /// context): worked out in `update`.
    readout: Vec<String>,
    /// There's a measurement for Set length (also worked out in `update`).
    measured: bool,
    /// The real length typed in for Set length, in meters.
    meters: f32,
    /// Set length only records the scale; nothing moves.
    units_only: bool,
    /// What Set length did.
    note: Option<String>,
}

impl Default for MeasureTool {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            points: Vec::new(),
            picker: SurfacePicker::default(),
            clicks: Vec::new(),
            steps: 0,
            plane_picker: PlanePicker::default(),
            axis_legs: false,
            readout: Vec::new(),
            measured: false,
            meters: 1.0,
            units_only: false,
            note: None,
        }
    }
}

impl MeasureTool {
    fn with_role(&self, role: Role) -> impl Iterator<Item = &SurfacePoint> {
        self.clicks
            .iter()
            .filter(move |(r, _)| *r == role)
            .map(|(_, p)| p)
    }

    /// From plane: the plane, its normal turned up for a floor or ceiling
    /// (so heights above it are positive), else towards where the camera
    /// was at the first click.
    fn plane(&self, up: Vec3) -> Result<Plane, &'static str> {
        let defining: Vec<SurfacePoint> = self.with_role(Role::Plane).copied().collect();
        let plane = plane_of(&defining)?;
        Ok(if plane.normal.dot(up).abs() > 0.7 {
            plane.facing(up)
        } else {
            plane.facing(defining[0].eye - plane.point)
        })
    }

    /// The measured length: the chain's total, or the last target's
    /// distance from the plane, in world units. With it, the point Set
    /// length scales about.
    fn measurement(&self, up: Vec3) -> Option<(f32, Vec3)> {
        match self.mode {
            Mode::Distance => (self.points.len() >= 2).then(|| {
                let length = self.points.windows(2).map(|w| w[0].distance(w[1])).sum();
                let center = self.points.iter().sum::<Vec3>() / self.points.len() as f32;
                (length, center)
            }),
            Mode::FromPlane => {
                let plane = self.plane(up).ok()?;
                let target = self.with_role(Role::Target).last()?.point;
                let foot = plane.project(target);
                Some((target.distance(foot), (target + foot) * 0.5))
            }
        }
    }

    /// From plane: a click adds a target once there's a plane; before
    /// that, or with Shift, it adds to the plane. A click while the plane
    /// can't be made starts it again.
    fn click_plane(&mut self, point: SurfacePoint, shift: bool) {
        let defining: Vec<SurfacePoint> = self.with_role(Role::Plane).copied().collect();
        let role = if shift {
            Role::Plane
        } else if plane_of(&defining).is_err() {
            self.clicks.clear();
            Role::Plane
        } else {
            Role::Target
        };
        self.clicks.push((role, point));
    }

    /// The measurement as an object to keep, named after its kind and
    /// numbered after the kept ones of that kind.
    fn to_keep(&self, up: Vec3, kept: &[Measurement]) -> Option<Measurement> {
        let (what, kind) = match self.mode {
            Mode::Distance => (
                "Distance",
                MeasureKind::Distance {
                    points: self.points.clone(),
                },
            ),
            Mode::FromPlane => {
                let plane = self.plane(up).ok()?;
                let targets: Vec<Vec3> = self.with_role(Role::Target).map(|p| p.point).collect();
                (
                    "From plane",
                    MeasureKind::FromPlane {
                        point: plane.point,
                        normal: plane.normal.normalize(),
                        targets,
                    },
                )
            }
        };
        let same = kept
            .iter()
            .filter(|m| std::mem::discriminant(&m.kind) == std::mem::discriminant(&kind))
            .count();
        let m = Measurement {
            name: format!("{what} {}", same + 1),
            visible: true,
            kind,
        };
        m.is_valid().then_some(m)
    }

    /// Keeps the measurement as an object, which becomes the active one,
    /// and starts a new one.
    fn keep(&mut self, ctx: &mut EditorContext<'_>) {
        let up = ctx.camera().up_frame * Vec3::Y;
        let kept = ctx.document().measurements();
        let Some(measurement) = self.to_keep(up, kept) else {
            return;
        };
        let index = kept.len();
        // Picking a measurement clears the selection: here in the same
        // undo step (deselecting nothing changes nothing).
        let mode = gw_core::SelectionMode::Subtract;
        let edit = Edit::Batch(vec![
            Edit::AddMeasurement { measurement },
            Edit::Select {
                splats: gw_core::Splats::All,
                mode,
            },
            Edit::SelectFaces {
                faces: gw_core::Faces::All,
                mode,
            },
        ]);
        ctx.edit("Keep Measurement", edit);
        ctx.set_active_object(ActiveObject::Measurement(index));
        self.points.clear();
        self.clicks.clear();
        self.steps = 0;
        self.readout.clear();
        self.measured = false;
        self.note = None;
    }

    /// Gives the scene its scale from the measurement (Set length).
    fn set_length(&mut self, ctx: &mut EditorContext<'_>) {
        let up = ctx.camera().up_frame * Vec3::Y;
        let Some((length, center)) = self.measurement(up) else {
            return;
        };
        let how = if self.units_only {
            SetLength::UnitsOnly
        } else {
            SetLength::Rescale
        };
        let Some((edit, factor)) = set_length(ctx.document(), length, self.meters, center, how)
        else {
            self.note = Some("Can't scale by that much".into());
            return;
        };
        ctx.edit("Set Length", edit);
        self.steps = 0;
        // The measurement moves with the scene.
        let scene_move = SceneMove::scale_about(center, factor);
        for p in &mut self.points {
            *p = scene_move.point(*p);
        }
        for (_, p) in &mut self.clicks {
            *p = p.moved(&scene_move);
        }
        self.picker.moved();
        self.plane_picker.moved();
        self.note = Some(match how {
            SetLength::Rescale => format!("Scaled the scene by {factor:.4}"),
            SetLength::UnitsOnly => "Scale recorded; nothing moved".into(),
        });
    }

    /// What the measurement says, in short, for the end of the options
    /// bar (the viewport shows the rest).
    fn readout(&self, units: Option<f32>, up: Vec3) -> Vec<String> {
        let mut out = Vec::new();
        match self.mode {
            Mode::Distance => {
                // The last segment's parts along the axes.
                if let [.., a, b] = self.points[..] {
                    out.push(format_deltas(b - a, units));
                }
            }
            Mode::FromPlane => match self.plane(up) {
                Err(why) => {
                    if !self.clicks.is_empty() {
                        out.push(why.into());
                    }
                }
                Ok(plane) => {
                    let tilt = plane.normal.dot(up).abs().min(1.0).acos().to_degrees();
                    let defining: Vec<_> = self.with_role(Role::Plane).collect();
                    let from = match defining[0].fit {
                        _ if defining.len() >= 3 => format!("through {} points", defining.len()),
                        Ok(f) if f.mesh && f.samples == 1 => "of the clicked mesh face".into(),
                        Ok(f) if f.mesh => format!("fitted to {} mesh faces", f.samples),
                        Ok(f) => format!("fitted to {} splats", f.samples),
                        Err(_) => String::new(),
                    };
                    out.push(format!("Plane {from}, {tilt:.2}° from level"));
                    if let Some(target) = self.with_role(Role::Target).last() {
                        out.push(format!(
                            "Last distance: {}",
                            target_text(&plane, target, units)
                        ));
                    }
                }
            },
        }
        out
    }

    fn draw_distance(&self, ctx: &ToolContext<'_>, chaining: bool) {
        let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
        let units = ctx.document().units_per_meter();
        for w in self.points.windows(2) {
            if self.axis_legs {
                draw_legs(ctx, w[0], w[1]);
            }
            if let (Some(a), Some(b)) = (screen(w[0]), screen(w[1])) {
                ctx.painter().line_segment([a, b], Stroke::new(2.0, LINE));
                label(
                    ctx.painter(),
                    a.lerp(b, 0.5),
                    &format_length(w[0].distance(w[1]), units),
                );
            }
        }
        for p in self.points.iter().filter_map(|p| screen(*p)) {
            ctx.painter().circle_filled(p, 4.0, LINE);
        }
        // The segment a click would add.
        let open = self.points.len() == 1 || (chaining && !self.points.is_empty());
        if let (true, Some(last), Some(hover)) = (open, self.points.last(), self.picker.hover())
            && let (Some(a), Some(b)) = (screen(*last), screen(hover))
        {
            ctx.painter()
                .line_segment([a, b], Stroke::new(1.5, LINE.gamma_multiply(0.6)));
            label(
                ctx.painter(),
                a.lerp(b, 0.5),
                &format_length(last.distance(hover), units),
            );
        }
        if self.points.len() > 2
            && let Some(end) = self.points.last().and_then(|p| screen(*p))
        {
            let total: f32 = self.points.windows(2).map(|w| w[0].distance(w[1])).sum();
            let total = format!("Total {}", format_length(total, units));
            label(ctx.painter(), end + egui::vec2(0.0, -18.0), &total);
        }
        self.picker.draw(ctx, LINE);
    }

    fn draw_plane(&self, ctx: &ToolContext<'_>, up: Vec3, shift: bool) {
        let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
        let units = ctx.document().units_per_meter();
        let defining: Vec<&SurfacePoint> = self.with_role(Role::Plane).collect();
        for p in defining.iter().filter_map(|p| screen(p.point)) {
            ctx.painter().circle_filled(p, 4.0, PLANE);
        }
        match self.plane(up) {
            Ok(plane) => {
                // A disc as wide as the fit area, or reaching every point.
                let center = plane.project(defining[0].point);
                let reach = defining
                    .iter()
                    .map(|p| plane.project(p.point).distance(center))
                    .chain(defining[0].fit.ok().map(|f| f.radius))
                    .fold(0.0, f32::max);
                draw_disc(ctx, &plane, center, reach);
                let mut placed = Vec::new();
                for target in self.with_role(Role::Target) {
                    let foot = plane.project(target.point);
                    if let (Some(a), Some(b)) = (screen(target.point), screen(foot)) {
                        ctx.painter().line_segment([a, b], Stroke::new(2.0, LINE));
                        ctx.painter().circle_filled(a, 4.0, LINE);
                        ctx.painter().circle_stroke(b, 3.0, Stroke::new(1.5, LINE));
                        let text = target_text(&plane, target, units);
                        label(ctx.painter(), label_at(a, b), &text);
                        placed.push(a);
                    }
                }
                // Where a click would measure (unfitted, so it may differ a
                // little), unless the cursor is on a measured point.
                if !shift
                    && let Some(hover) = self.plane_picker.hover()
                    && let (Some(a), Some(b)) = (screen(hover), screen(plane.project(hover)))
                    && placed.iter().all(|p| p.distance(a) > 10.0)
                {
                    ctx.painter()
                        .line_segment([a, b], Stroke::new(1.5, LINE.gamma_multiply(0.6)));
                    label(
                        ctx.painter(),
                        label_at(a, b),
                        &format_signed(plane.distance(hover), units),
                    );
                }
            }
            Err(why) => {
                if let Some(at) = defining.last().and_then(|p| screen(p.point)) {
                    label(ctx.painter(), at + egui::vec2(0.0, -18.0), why);
                }
            }
        }
        self.plane_picker.draw(
            ctx,
            if self.clicks.is_empty() || shift {
                PLANE
            } else {
                LINE
            },
        );
    }
}

/// Where to label the perpendicular from `point` to `foot` on screen: its
/// middle, or above the point when it's too short to see (looking along
/// the plane's normal).
fn label_at(point: Pos2, foot: Pos2) -> Pos2 {
    if point.distance(foot) < 30.0 {
        point + egui::vec2(0.0, -20.0)
    } else {
        point.lerp(foot, 0.5)
    }
}

/// How far `target` is from `plane`, and how far its own surface is from
/// parallel to the plane.
fn target_text(plane: &Plane, target: &SurfacePoint, units: Option<f32>) -> String {
    let distance = format_signed(plane.distance(target.point), units);
    match target.plane() {
        Some(own) => format!(
            "{distance} ({:.1}° off parallel)",
            plane.angle_degrees(&own)
        ),
        None => distance,
    }
}

/// The plane as a circle of `radius` about `center`, with a tick along its
/// normal.
fn draw_disc(ctx: &ToolContext<'_>, plane: &Plane, center: Vec3, radius: f32) {
    let canvas = kept::Canvas {
        painter: ctx.painter(),
        view: ctx.view(),
        rect: ctx.response().rect,
        units: None,
    };
    canvas.disc(center, plane.normal, radius, PLANE);
}

/// The segment `a`–`b` as legs along X, then Y, then Z, each labeled.
fn draw_legs(ctx: &ToolContext<'_>, a: Vec3, b: Vec3) {
    let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
    let units = ctx.document().units_per_meter();
    let d = b - a;
    let mut from = a;
    for (axis, color) in AXES.into_iter().enumerate() {
        let mut to = from;
        to[axis] = b[axis];
        if let (Some(p), Some(q)) = (screen(from), screen(to))
            && d[axis].abs() > d.length() * 0.01
        {
            ctx.painter().line_segment([p, q], Stroke::new(1.5, color));
            let name = ["ΔX", "ΔY", "ΔZ"][axis];
            label(
                ctx.painter(),
                p.lerp(q, 0.5),
                &format!("{name} {}", format_length(d[axis].abs(), units)),
            );
        }
        from = to;
    }
}

/// Like [`format_length`], with a minus sign when negative.
fn format_signed(length: f32, units_per_meter: Option<f32>) -> String {
    let sign = if length < 0.0 { "−" } else { "" };
    format!("{sign}{}", format_length(length.abs(), units_per_meter))
}

/// A vector's X, Y and Z, as lengths.
fn format_deltas(d: Vec3, units_per_meter: Option<f32>) -> String {
    format!(
        "ΔX {} · ΔY {} · ΔZ {}",
        format_signed(d.x, units_per_meter),
        format_signed(d.y, units_per_meter),
        format_signed(d.z, units_per_meter)
    )
}

impl Tool for MeasureTool {
    fn role(&self) -> gw_plugin_api::Role {
        gw_plugin_api::Role::Measure
    }

    fn name(&self) -> &str {
        "Measure"
    }

    fn keywords(&self) -> &[&str] {
        &[
            "distance",
            "ruler",
            "length",
            "units",
            "scale",
            "height",
            "plane",
            "perpendicular",
            "delta",
            "keep",
            "annotation",
        ]
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::U)
    }

    fn icon(&self) -> &str {
        icons::RULER
    }

    fn description(&self) -> Option<&str> {
        Some(
            "Measures distances, or heights square to a surface, and scales the scene to a \
             known length.",
        )
    }

    fn hint(&self) -> Option<String> {
        Some(match self.mode {
            Mode::Distance => "Click two points to measure · Shift+click: chain · Keep lists \
                               it, Set length scales the scene"
                .into(),
            Mode::FromPlane if self.clicks.is_empty() => "Click a flat surface for the plane \
                                                          (Shift+click 3 or more points to \
                                                          fit through them)"
                .into(),
            Mode::FromPlane => {
                "Click to measure from the plane · Shift+click: add to the plane".into()
            }
        })
    }

    fn keys(&self) -> Vec<ToolKey> {
        match self.mode {
            Mode::Distance => vec![
                ToolKey::undo("last point"),
                ToolKey::new(egui::Key::Escape, "cancel"),
            ],
            Mode::FromPlane if self.clicks.is_empty() => {
                vec![ToolKey::new(egui::Key::Escape, "cancel")]
            }
            Mode::FromPlane => vec![
                ToolKey::undo("last point"),
                ToolKey::new(egui::Key::Escape, "start over"),
            ],
        }
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let before = self.mode;
        egui::ComboBox::from_id_salt("measure mode")
            .selected_text(self.mode.label())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.mode, Mode::Distance, Mode::Distance.label())
                    .on_hover_text("Between clicked points, with their ΔX, ΔY and ΔZ");
                ui.selectable_value(&mut self.mode, Mode::FromPlane, Mode::FromPlane.label())
                    .on_hover_text(
                        "Square to a plane fitted to the surface: e.g. the height between \
                         two floors, wherever you click on them",
                    );
            })
            .response
            .on_hover_text("What to measure");
        if self.mode != before {
            self.picker.reset();
            self.plane_picker.reset();
            self.readout.clear();
            self.measured = false;
            self.note = None;
        }
        if self.mode == Mode::FromPlane
            && ui
                .add_enabled(!self.clicks.is_empty(), egui::Button::new("New plane"))
                .on_hover_text("Clear the plane and the measurements (Esc)")
                .clicked()
        {
            self.clicks.clear();
            self.readout.clear();
            self.measured = false;
        }
        ui.separator();
        let measured = self.measured;
        ui.add(
            egui::DragValue::new(&mut self.meters)
                .range(1e-4..=1e5)
                .speed(0.01)
                .max_decimals(4)
                .prefix("Real length ")
                .suffix(" m"),
        )
        .on_hover_text("How long the measurement really is");
        if ui
            .add_enabled(measured, egui::Button::new("Set length"))
            .on_hover_text(match self.mode {
                Mode::Distance => "Scale the scene so the measurement is as long as typed",
                Mode::FromPlane => {
                    "Scale the scene so the last distance from the plane is as long as typed"
                }
            })
            .on_disabled_hover_text("Measure something first")
            .clicked()
        {
            self.set_length(ctx);
        }
        if ui
            .add_enabled(measured, egui::Button::new("Keep"))
            .on_hover_text(
                "Keep the measurement: it's listed under Measurements, drawn whatever tool \
                 is active and saved with the project",
            )
            .on_disabled_hover_text("Measure something first")
            .clicked()
        {
            self.keep(ctx);
        }
        if let Some(note) = &self.note {
            ui.label(egui::RichText::new(note).small().weak());
        }
        widgets::more_options(ui, |ui| {
            match self.mode {
                Mode::Distance => {
                    ui.checkbox(&mut self.axis_legs, "Axis legs")
                        .on_hover_text("Draw each segment's X, Y and Z parts");
                }
                Mode::FromPlane => self.plane_picker.radius_ui(ui),
            }
            ui.checkbox(&mut self.units_only, "Units only")
                .on_hover_text(
                    "Set length records the scene's units per meter without scaling it, \
                     to keep its coordinates (e.g. to stay aligned with another model)",
                );
        });
        // Last, so long readings don't push the buttons out of the bar.
        for line in &self.readout {
            ui.separator();
            ui.label(line);
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let up = ctx.camera().up_frame * Vec3::Y;
        let shift = ctx.ui().input(|i| i.modifiers.shift);
        match self.mode {
            Mode::Distance => {
                if let Some((point, keys)) = self.picker.update(ctx) {
                    if !keys.shift && self.points.len() >= 2 {
                        self.points.clear();
                    }
                    self.points.push(point);
                    self.steps = (self.steps + 1).min(self.points.len());
                    self.note = None;
                }
                self.draw_distance(ctx, shift);
            }
            Mode::FromPlane => {
                if let Some((point, keys)) = self.plane_picker.update(ctx) {
                    self.click_plane(point, keys.shift);
                    self.steps = (self.steps + 1).min(self.clicks.len());
                    self.note = None;
                }
                self.draw_plane(ctx, up, shift);
            }
        }
        self.readout = self.readout(ctx.document().units_per_meter(), up);
        self.measured = self.measurement(up).is_some();
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        if !self.picker.answered(id, &answer) {
            self.plane_picker.answered(id, &answer);
        }
    }

    fn deactivate(&mut self) {
        self.picker.reset();
        self.plane_picker.reset();
    }

    fn cancel(&mut self) -> bool {
        let had = !self.points.is_empty() || !self.clicks.is_empty();
        self.points.clear();
        self.clicks.clear();
        self.steps = 0;
        self.readout.clear();
        self.picker.reset();
        self.plane_picker.reset();
        self.note = None;
        had
    }

    /// Undo takes back the last point placed since Set length (as Level
    /// does its points).
    fn undo(&mut self) -> bool {
        if self.steps == 0 {
            return false;
        }
        let popped = match self.mode {
            Mode::Distance => self.points.pop().is_some(),
            Mode::FromPlane => self.clicks.pop().is_some(),
        };
        if popped {
            self.steps -= 1;
            self.note = None;
        }
        popped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_show_in_meters_once_the_scale_is_known() {
        assert_eq!(format_length(2.5, None), "2.5000 units");
        assert_eq!(format_length(5.0, Some(2.0)), "2.500 m");
        assert_eq!(format_length(0.5, Some(2.0)), "25.0 cm");
        assert_eq!(format_signed(-0.5, Some(2.0)), "−25.0 cm");
        assert_eq!(format_length(0.99999, Some(1.0)), "1.000 m");
        assert_eq!(
            format_deltas(Vec3::new(1.0, -4.0, 0.0), Some(2.0)),
            "ΔX 50.0 cm · ΔY −2.000 m · ΔZ 0.0 cm"
        );
    }
}
