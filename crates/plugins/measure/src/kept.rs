//! Kept measurements: the tool's Keep makes its measurement an object of
//! the scene (`gw_core::measure`), listed in the outliner. Every visible
//! one is drawn in the viewport whatever tool is active; the active one's
//! Measurement section holds its points for exact input, and its points
//! are handles: dragging one moves it onto the surface under the pointer
//! (or, where there's none, across the screen at its depth), and a press on
//! another measurement's point makes that one active.

use glam::{Mat4, Vec3};
use gw_core::Edit;
use gw_core::measure::{MeasureKind, Measurement};
use gw_plugin_api::egui::{self, Color32, Painter, Pos2, Rect, Stroke};
use gw_plugin_api::{
    ActiveObject, Answer, AppliesTo, EditorContext, OverlayContext, Panel, RequestId, Section,
    SectionGroup, ToolContext, ViewInfo, glam, gw_core, icons,
};
use gw_plugin_kit::SurfacePicker;
use gw_plugin_kit::overlay::{label, to_screen};
use gw_plugin_kit::widgets::{self, format_length};

use crate::{LINE, PLANE, format_signed, label_at};

/// How close (in points) the pointer must be to grab a point.
const HANDLE_REACH: f32 = 9.0;

/// Where to draw: the viewport's painter and camera, and the scene's units.
pub(crate) struct Canvas<'a> {
    pub painter: &'a Painter,
    pub view: ViewInfo,
    pub rect: Rect,
    pub units: Option<f32>,
}

impl Canvas<'_> {
    fn screen(&self, p: Vec3) -> Option<Pos2> {
        to_screen(&self.view, self.rect, p)
    }

    /// The plane through `center` square to `normal`, as a circle of
    /// `radius` with a tick along the normal.
    pub(crate) fn disc(&self, center: Vec3, normal: Vec3, radius: f32, color: Color32) {
        let (u, v) = normal.any_orthonormal_pair();
        let ring: Option<Vec<Pos2>> = (0..=48)
            .map(|k| {
                let a = k as f32 / 48.0 * std::f32::consts::TAU;
                self.screen(center + (u * a.cos() + v * a.sin()) * radius)
            })
            .collect();
        let stroke = Stroke::new(1.5, color);
        if let Some(ring) = ring {
            self.painter.add(egui::Shape::line(ring, stroke));
        }
        if let (Some(a), Some(b)) = (
            self.screen(center),
            self.screen(center + normal * radius * 0.5),
        ) {
            self.painter.line_segment([a, b], stroke);
        }
    }

    /// Draws kept measurement `m`; the active one with bigger points.
    fn measurement(&self, m: &Measurement, active: bool) {
        let alpha = if active { 1.0 } else { 0.7 };
        let line = LINE.gamma_multiply(alpha);
        let dot = if active { 4.5 } else { 3.5 };
        match &m.kind {
            MeasureKind::Distance { points } => {
                for w in points.windows(2) {
                    if let (Some(a), Some(b)) = (self.screen(w[0]), self.screen(w[1])) {
                        self.painter.line_segment([a, b], Stroke::new(2.0, line));
                        let length = format_length(w[0].distance(w[1]), self.units);
                        label(self.painter, a.lerp(b, 0.5), &length);
                    }
                }
                for p in points.iter().filter_map(|p| self.screen(*p)) {
                    self.painter.circle_filled(p, dot, line);
                }
                if points.len() > 2
                    && let Some(end) = points.last().and_then(|p| self.screen(*p))
                {
                    let total = format!("Total {}", format_length(m.length(), self.units));
                    label(self.painter, end + egui::vec2(0.0, -18.0), &total);
                }
            }
            MeasureKind::FromPlane {
                point,
                normal,
                targets,
            } => {
                let foot = |t: Vec3| t - *normal * (t - *point).dot(*normal);
                let reach = targets
                    .iter()
                    .map(|t| foot(*t).distance(*point))
                    .fold(m.length().abs() * 0.5, f32::max);
                self.disc(
                    *point,
                    *normal,
                    reach.max(1e-3),
                    PLANE.gamma_multiply(alpha),
                );
                if let Some(p) = self.screen(*point) {
                    self.painter
                        .circle_filled(p, dot, PLANE.gamma_multiply(alpha));
                }
                for t in targets {
                    if let (Some(a), Some(b)) = (self.screen(*t), self.screen(foot(*t))) {
                        self.painter.line_segment([a, b], Stroke::new(2.0, line));
                        self.painter.circle_filled(a, dot, line);
                        self.painter.circle_stroke(b, 3.0, Stroke::new(1.5, line));
                        let distance = format_signed((*t - *point).dot(*normal), self.units);
                        label(self.painter, label_at(a, b), &distance);
                    }
                }
            }
        }
        if active && let Some(at) = m.points().first().and_then(|p| self.screen(*p)) {
            label(self.painter, at + egui::vec2(0.0, 18.0), &m.name);
        }
    }
}

/// A point being dragged.
struct PointDrag {
    /// The measurement and its point (in [`Measurement::points`]' order).
    measurement: usize,
    point: usize,
    start: Measurement,
    /// Where the point is now.
    at: Vec3,
}

/// The Measurement section, and the kept measurements' drawing and
/// handles.
#[derive(Default)]
pub(crate) struct MeasurementSection {
    drag: Option<PointDrag>,
    /// Finds the surface under the pointer while a point is dragged.
    picker: SurfacePicker,
    /// The fields being edited on measurement `.0`, shown until they're
    /// let go.
    editing: Option<(usize, Measurement)>,
    /// The active measurement, as the handles last saw it (they run only
    /// while one is active): the overlay draws it on top.
    active: Option<usize>,
}

impl MeasurementSection {
    /// Measurement `k` as it shows now: dragged or edited, else as kept.
    fn shown(&self, k: usize, kept: &Measurement) -> Measurement {
        if let Some(drag) = self.drag.as_ref().filter(|d| d.measurement == k) {
            return drag.start.with_point(drag.point, drag.at);
        }
        if let Some((_, m)) = self.editing.as_ref().filter(|(e, _)| *e == k) {
            return m.clone();
        }
        kept.clone()
    }

    /// Starts, follows and ends a drag of a point; returns whether the
    /// pointer is on a point or dragging one.
    fn drag_points(&mut self, ctx: &mut ToolContext<'_>, active: usize) -> bool {
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let nearest = pointer.and_then(|pos| self.nearest_point(ctx, active, pos));
        let near = nearest.is_some_and(|(d, ..)| d <= HANDLE_REACH);
        if self.drag.is_none()
            && pressed
            && ctx.response().hovered()
            && let Some((d, measurement, point)) = nearest
            && d <= HANDLE_REACH
        {
            if measurement != active {
                ctx.set_active_object(ActiveObject::Measurement(measurement));
            }
            let start = ctx.document().measurements()[measurement].clone();
            let at = start.points()[point];
            self.picker.reset();
            self.drag = Some(PointDrag {
                measurement,
                point,
                start,
                at,
            });
        }
        if self.drag.is_none() {
            return near && ctx.response().hovered();
        }
        // The surface under the pointer, else the pointer's ray across the
        // plane facing the camera through where the point was.
        let _ = self.picker.update(ctx);
        let view = ctx.view();
        let rect = ctx.response().rect;
        let drag = self.drag.as_mut().expect("dragging");
        if let Some(hover) = self.picker.hover() {
            drag.at = hover;
        } else if let Some(pos) = pointer
            && let Some(at) = across_screen(&view, rect, pos, drag.at)
        {
            drag.at = at;
        }
        if down {
            return true;
        }
        let drag = self.drag.take().expect("dragging");
        self.picker.reset();
        let moved = drag.start.with_point(drag.point, drag.at);
        if moved != drag.start && moved.is_valid() {
            let edit = Edit::ChangeMeasurement {
                index: drag.measurement,
                measurement: moved,
            };
            ctx.edit("Move Measurement Point", edit);
        }
        true
    }

    /// The point of a visible measurement nearest `pos`: its distance in
    /// points, measurement and index. The active measurement's win a tie.
    fn nearest_point(
        &self,
        ctx: &ToolContext<'_>,
        active: usize,
        pos: Pos2,
    ) -> Option<(f32, usize, usize)> {
        let (view, rect) = (ctx.view(), ctx.response().rect);
        ctx.document()
            .measurements()
            .iter()
            .enumerate()
            .filter(|(k, m)| m.visible || *k == active)
            .flat_map(|(k, m)| {
                self.shown(k, m)
                    .points()
                    .into_iter()
                    .enumerate()
                    .map(move |(i, p)| (k, i, p))
            })
            .filter_map(|(k, i, p)| {
                let d = to_screen(&view, rect, p)?.distance(pos);
                Some((d - if k == active { 0.5 } else { 0.0 }, k, i))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// The fields of measurement `k`: its points, as X, Y and Z.
    fn fields(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let kept = ctx.document().measurements()[k].clone();
        let mut shown = self.shown(k, &kept);
        let names = point_names(&shown);
        let (mut changed, mut active) = (false, false);
        egui::Grid::new("measurement points")
            .num_columns(4)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for (i, name) in names.iter().enumerate() {
                    let mut p = shown.points()[i];
                    ui.label(name);
                    for (axis, value) in [&mut p.x, &mut p.y, &mut p.z].into_iter().enumerate() {
                        let r = ui.add_sized(
                            [60.0, 18.0],
                            egui::DragValue::new(value).speed(0.01).max_decimals(4),
                        );
                        widgets::axis_stripe(ui, &r, axis);
                        changed |= r.changed();
                        active |= r.dragged() || r.has_focus();
                    }
                    ui.end_row();
                    if changed {
                        shown = shown.with_point(i, p);
                    }
                }
            });
        if changed {
            self.editing = Some((k, shown.clone()));
        }
        if self.editing.as_ref().is_some_and(|(e, _)| *e == k) && !active {
            let (_, edited) = self.editing.take().expect("editing");
            if edited != kept {
                let edit = Edit::ChangeMeasurement {
                    index: k,
                    measurement: edited,
                };
                ctx.edit("Edit Measurement", edit);
            }
        }
    }
}

/// The names of a measurement's points, in [`Measurement::points`]' order.
fn point_names(m: &Measurement) -> Vec<String> {
    match &m.kind {
        MeasureKind::Distance { points } => {
            (1..=points.len()).map(|i| format!("Point {i}")).collect()
        }
        MeasureKind::FromPlane { targets, .. } => std::iter::once("Plane".to_owned())
            .chain((1..=targets.len()).map(|i| format!("Point {i}")))
            .collect(),
    }
}

/// One row of what a measurement measures: its name, its value, and
/// more on hover.
type Row = (String, String, Option<String>);

/// What `m` measures, a row each: a chain's segments (their parts along
/// the axes on hover) and total, or the plane's tilt and each point's
/// distance from it.
fn readout(m: &Measurement, units: Option<f32>, up: Vec3) -> Vec<Row> {
    match &m.kind {
        MeasureKind::Distance { points } => {
            let mut out: Vec<Row> = points
                .windows(2)
                .enumerate()
                .map(|(i, w)| {
                    let d = w[1] - w[0];
                    let parts = format!(
                        "ΔX {} · ΔY {} · ΔZ {}",
                        format_signed(d.x, units),
                        format_signed(d.y, units),
                        format_signed(d.z, units)
                    );
                    (
                        format!("{} → {}", i + 1, i + 2),
                        format_length(d.length(), units),
                        Some(parts),
                    )
                })
                .collect();
            if points.len() > 2 {
                out.push(("Total".into(), format_length(m.length(), units), None));
            }
            out
        }
        MeasureKind::FromPlane {
            point,
            normal,
            targets,
        } => {
            let tilt = normal.dot(up).abs().min(1.0).acos().to_degrees();
            let plane = ("Plane".to_owned(), format!("{tilt:.2}° from level"), None);
            std::iter::once(plane)
                .chain(targets.iter().enumerate().map(|(i, t)| {
                    let d = (*t - *point).dot(*normal);
                    (format!("Point {}", i + 1), format_signed(d, units), None)
                }))
                .collect()
        }
    }
}

/// Where the pointer at `pos` is on the plane facing the camera through
/// `through`; `None` if its ray runs along that plane.
fn across_screen(view: &ViewInfo, rect: Rect, pos: Pos2, through: Vec3) -> Option<Vec3> {
    let ndc = glam::vec2(
        (pos.x - rect.left()) / rect.width() * 2.0 - 1.0,
        1.0 - (pos.y - rect.top()) / rect.height() * 2.0,
    );
    let inverse: Mat4 = (view.proj * view.view).inverse();
    // Two points on the pointer's ray, whatever depth range the projection
    // maps to: this works for orthographic views too.
    let a = inverse.project_point3(ndc.extend(0.25));
    let b = inverse.project_point3(ndc.extend(0.75));
    let forward = -view.view.inverse().z_axis.truncate();
    let along = (b - a).dot(forward);
    if along.abs() < 1e-9 {
        return None;
    }
    let t = (through - a).dot(forward) / along;
    let at = a + (b - a) * t;
    at.is_finite().then_some(at)
}

/// The active object, if it's a measurement the document has.
fn active_measurement(ctx: &EditorContext<'_>) -> Option<usize> {
    let ActiveObject::Measurement(k) = ctx.active_object() else {
        return None;
    };
    (k < ctx.document().measurements().len()).then_some(k)
}

impl Panel for MeasurementSection {
    fn title(&self) -> &str {
        "Measurement"
    }

    fn icon(&self) -> &str {
        icons::RULER
    }

    fn hint(&self) -> Option<&str> {
        Some("The active measurement: what it measures, and its points")
    }

    fn keywords(&self) -> &[&str] {
        &["measure", "distance", "length", "height", "points"]
    }

    fn in_properties(&self) -> bool {
        true
    }

    fn section(&self) -> Section {
        Section {
            applies_to: AppliesTo::MEASUREMENTS,
            ..Section::new(SectionGroup::Placement)
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_measurement(ctx) else {
            return;
        };
        let kept = &ctx.document().measurements()[k];
        let up = ctx.camera().up_frame * Vec3::Y;
        let rows = readout(&self.shown(k, kept), ctx.document().units_per_meter(), up);
        egui::Grid::new("measurement readout")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for (name, value, more) in rows {
                    ui.label(egui::RichText::new(name).weak());
                    let value = ui.label(value);
                    if let Some(more) = more {
                        value.on_hover_text(more);
                    }
                    ui.end_row();
                }
            });
        ui.add_space(4.0);
        self.fields(ui, ctx, k);
    }

    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some(active) = active_measurement(ctx) else {
            self.drag = None;
            self.active = None;
            return false;
        };
        self.active = Some(active);
        let hot = self.drag_points(ctx, active);
        let canvas = Canvas {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.response().rect,
            units: ctx.document().units_per_meter(),
        };
        // The active one on top of what the overlay drew.
        canvas.measurement(
            &self.shown(active, &ctx.document().measurements()[active]),
            true,
        );
        hot
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.picker.answered(id, &answer);
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        // The handles run after this, while a measurement is active, and say
        // which one it is again.
        let active = self.active.take();
        let doc = ctx.document();
        let canvas = Canvas {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.rect(),
            units: doc.units_per_meter(),
        };
        for (k, m) in doc.measurements().iter().enumerate() {
            if m.visible && Some(k) != active {
                canvas.measurement(&self.shown(k, m), false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_crosses_the_plane_through_the_point() {
        let view = ViewInfo {
            view: glam::camera::rh::view::look_to_mat4(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z, Vec3::Y),
            proj: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0),
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let through = Vec3::new(0.5, 0.0, 1.0);
        let at = across_screen(&view, rect, Pos2::new(50.0, 50.0), through).unwrap();
        // The view's center, at the point's depth.
        assert!(at.abs_diff_eq(Vec3::new(0.0, 0.0, 1.0), 1e-4), "{at}");
        let on = to_screen(&view, rect, through).unwrap();
        let back = across_screen(&view, rect, on, Vec3::ZERO).unwrap();
        assert!((back.z).abs() < 1e-4 && back.x > 0.0, "{back}");
    }

    #[test]
    fn readouts_name_each_segment_and_target() {
        let m = Measurement {
            name: "m".into(),
            visible: true,
            kind: MeasureKind::FromPlane {
                point: Vec3::ZERO,
                normal: Vec3::Y,
                targets: vec![Vec3::new(1.0, 2.0, 0.0)],
            },
        };
        let rows: Vec<String> = readout(&m, Some(1.0), Vec3::Y)
            .into_iter()
            .map(|(name, value, _)| format!("{name}: {value}"))
            .collect();
        assert_eq!(rows, ["Plane: 0.00° from level", "Point 1: 2.000 m"]);
        assert_eq!(point_names(&m), ["Plane", "Point 1"]);
    }
}
