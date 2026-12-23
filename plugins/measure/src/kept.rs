//! Kept measurements: the tool's Keep makes its measurement an object of
//! the scene, listed in the outliner. Every visible one is drawn over the
//! viewport whatever tool is active (the Measurement section's overlay);
//! the active one's Measurement section holds its points for exact input,
//! and the points are handles: dragging one moves it onto the surface under
//! the pointer (or, where there's none, across the screen at its depth),
//! and a press on another measurement's point makes that one active.

use std::cell::RefCell;

use gausswerk_plugin::editing::change_measurement;
use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::format_length;
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::ObjectRef;

use crate::draw::{Canvas, handle_of};
use crate::geometry::{format_signed, vec3};
use crate::measurement::{Kept, Kind};

pub const ID: &str = "measurement";

/// A point being dragged.
struct Drag {
    /// The measurement and its point (in [`Kept::points`]' order).
    measurement: usize,
    point: usize,
    start: Kept,
    /// Where the point is now.
    at: Vec3,
}

#[derive(Default)]
struct Section {
    drag: Option<Drag>,
    /// The fields being edited on measurement `.0`, shown until they're
    /// let go.
    editing: Option<(usize, Kept)>,
}

thread_local! {
    static SECTION: RefCell<Section> = RefCell::default();
}

pub fn register(app: &Registrar) -> Result<(), String> {
    let applies_to = [names::applies_to::MEASUREMENT.to_owned()];
    let panel = app.add_panel(ID, "Measurement")?;
    panel.set_description("What the active measurement measures, and its points.")?;
    let keywords = ["measure", "distance", "length", "height", "points"];
    panel.set_keywords(&keywords.map(String::from))?;
    panel.set_icon(names::icon::RULER)?;
    panel.set_order(0)?;
    panel.set_section(names::section_group::PLACEMENT, &applies_to)
}

impl Section {
    /// Measurement `k` as it shows now: dragged or edited, else as kept.
    fn shown(&self, k: usize, kept: Kept) -> Kept {
        if let Some(drag) = self.drag.as_ref().filter(|d| d.measurement == k) {
            return drag.start.with_point(drag.point, drag.at);
        }
        if let Some((_, m)) = self.editing.as_ref().filter(|(e, _)| *e == k) {
            return m.clone();
        }
        kept
    }
}

/// The active object, if it's a measurement the document has.
fn active(doc: &Document) -> Option<usize> {
    let object = doc.active_object();
    let k = *object.at.first()? as usize;
    let count = doc.measurements().len();
    (object.kind == names::object::MEASUREMENT && k < count).then_some(k)
}

/// The kept measurements, by their index in the document (`None` for one
/// of a kind this plugin doesn't know).
fn kept(doc: &Document) -> Vec<Option<Kept>> {
    doc.measurements().iter().map(Kept::from_wit).collect()
}

/// Draws the visible measurements, the active one on top.
pub fn overlay(camera: &Camera, painter: &Painter, doc: &Document) {
    let active = active(doc);
    let canvas = Canvas {
        painter,
        camera,
        units: doc.units_per_meter(),
    };
    SECTION.with_borrow(|section| {
        let all = kept(doc).into_iter().enumerate();
        let shown: Vec<(usize, Kept)> = all
            .filter_map(|(k, m)| Some((k, section.shown(k, m?))))
            .filter(|(k, m)| m.visible || Some(*k) == active)
            .collect();
        for (k, m) in &shown {
            if Some(*k) != active {
                canvas.kept(*k, m, false);
            }
        }
        if let Some((k, m)) = shown.iter().find(|(k, _)| Some(*k) == active) {
            canvas.kept(*k, m, true);
        }
    });
}

/// Follows a point's handle while it's dragged, a press on another
/// measurement's point making that one active, and moves the point where
/// it's let go: one undoable edit.
pub fn handle_moved(drag: &HandleDrag, doc: &Document) -> Result<(), String> {
    let (k, i) = handle_of(drag.id());
    SECTION.with_borrow_mut(|section| {
        if drag.started() {
            let Some(start) = doc.measurements().get(k).and_then(Kept::from_wit) else {
                return Ok(());
            };
            if active(doc) != Some(k) {
                let object = ObjectRef {
                    kind: names::object::MEASUREMENT.into(),
                    at: vec![k as u32],
                };
                app_control::set_active_object(&object)?;
            }
            section.drag = Some(Drag {
                measurement: k,
                point: i,
                start,
                at: vec3(drag.at()),
            });
        } else if let Some(dragged) = &mut section.drag {
            dragged.at = vec3(drag.at());
        }
        if !drag.done() {
            return Ok(());
        }
        let Some(dragged) = section.drag.take() else {
            return Ok(());
        };
        let moved = dragged.start.with_point(dragged.point, dragged.at);
        if moved == dragged.start || !moved.is_valid() {
            return Ok(());
        }
        let index = dragged.measurement as u32;
        change_measurement(index, &moved.to_wit(), "Move Measurement Point")
    })
}

/// The names of a measurement's points, in [`Kept::points`]' order.
fn point_names(m: &Kept) -> Vec<String> {
    match &m.kind {
        Kind::Distance(points) => (1..=points.len()).map(|i| format!("Point {i}")).collect(),
        Kind::FromPlane { targets, .. } => std::iter::once("Plane".to_owned())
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
fn readout(m: &Kept, units: Option<f32>, up: Vec3) -> Vec<Row> {
    match &m.kind {
        Kind::Distance(points) => {
            let mut out: Vec<Row> = points
                .windows(2)
                .enumerate()
                .map(|(i, w)| {
                    let d = w[1] - w[0];
                    let parts = crate::geometry::format_deltas(d, units);
                    let name = format!("{} → {}", i + 1, i + 2);
                    (name, format_length(d.length(), units), Some(parts))
                })
                .collect();
            if points.len() > 2 {
                out.push(("Total".into(), format_length(m.length(), units), None));
            }
            out
        }
        Kind::FromPlane {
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

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// What the active measurement measures, then its points, as X, Y and Z.
pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let Some(k) = active(doc) else {
        return Ok(());
    };
    let Some(kept) = doc.measurements().get(k).and_then(Kept::from_wit) else {
        return Ok(());
    };
    let shown = SECTION.with_borrow(|section| section.shown(k, kept));
    for (name, value, more) in readout(&shown, doc.units_per_meter(), vec3(doc.up())) {
        ui.begin_row();
        ui.text(&name);
        let value = ui.text(&value);
        if let Some(more) = more {
            value.set_hint(&more);
        }
        ui.end();
    }
    ui.separator();
    for (i, (name, p)) in point_names(&shown).iter().zip(shown.points()).enumerate() {
        ui.begin_row();
        ui.text(name);
        for (axis, value) in AXES.iter().zip(p.to_array()) {
            let field = ui.number(&format!("{i} {axis}"), axis, f64::from(value));
            field.set_speed(0.01)?;
        }
        ui.end();
    }
    Ok(())
}

/// A point's X, Y or Z, edited: shown as edited until the field is let go,
/// then kept, one undoable edit.
pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let Some(k) = active(doc) else {
        return Ok(());
    };
    let Some(kept) = doc.measurements().get(k).and_then(Kept::from_wit) else {
        return Ok(());
    };
    let id = event.id();
    let (i, axis) = id.split_once(' ').ok_or("not a point's field")?;
    let i: usize = i.parse().map_err(|_| "not a point's field")?;
    let axis = AXES.iter().position(|a| *a == axis).ok_or("not an axis")?;
    let value = event.number().ok_or("not a number")? as f32;
    SECTION.with_borrow_mut(|section| {
        let shown = section.shown(k, kept.clone());
        let mut p = *shown.points().get(i).ok_or("no such point")?;
        p[axis] = value;
        let edited = shown.with_point(i, p);
        if !event.done() {
            section.editing = Some((k, edited));
            return Ok(());
        }
        section.editing = None;
        if edited == kept || !edited.is_valid() {
            return Ok(());
        }
        change_measurement(k as u32, &edited.to_wit(), "Edit Measurement")
    })
}
