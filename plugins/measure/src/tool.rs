//! The Measure tool: Distance measures between clicked points (a chain of
//! them), with each segment's ΔX, ΔY and ΔZ; From plane fits the plane of
//! the surface around a click (`surface-pick.fit`) and measures how far
//! later clicks are from it, square to it: the height between two floors
//! doesn't depend on clicking two points exactly above each other. Set
//! length gives the scene its real-world scale from the measurement, and
//! Keep makes it an object of the scene (`kept.rs`).
//!
//! The surface under the pointer is picked at every move (`pick-surface`,
//! answered in `picked`) and at a press. While it has points of its own,
//! the tool takes the app's undo (the last point placed since Set length)
//! and Escape (`set-takes`).

use std::cell::RefCell;

use gausswerk_plugin::editing::{add_measurement, move_scene, open_step, set_units};
use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::maths::{Plane, format_length};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::tool_control::{SurfacePick, pick_surface, redraw};
use gausswerk_plugin::types::ObjectRef;

use crate::draw::{Canvas, LINE, PLANE, faded};
use crate::geometry::{SurfacePoint, format_deltas, format_signed, plane_of, scaled, vec3};
use crate::measurement::{Kept, Kind};

pub const ID: &str = "measure";

/// Its picks' tags: which one an answer is for.
const HOVER: u32 = 0;
const CLICK: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Between clicked points.
    #[default]
    Distance,
    /// From a plane fitted to the surface, square to it.
    FromPlane,
}

impl Mode {
    const ALL: [Self; 2] = [Self::Distance, Self::FromPlane];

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

struct MeasureTool {
    /// Its handle, kept to change its hint and what it takes.
    handle: Option<Tool>,
    mode: Mode,
    /// Distance: the measured points.
    points: Vec<Vec3>,
    /// From plane: the clicks, in order.
    clicks: Vec<(Role, SurfacePoint)>,
    /// Points (or clicks) placed since Set length last edited the document:
    /// undo takes these back first, then undoes the document as usual, so
    /// Ctrl+Z goes back in the order things happened.
    steps: usize,
    /// The surface under the pointer.
    hover: Option<Vec3>,
    /// Shift was held at the last pointer event, and at the last press.
    shift: bool,
    shift_at_press: bool,
    /// Distance: draw each segment's legs along the axes.
    axis_legs: bool,
    /// From plane: how far around a click the surface is fitted, in points
    /// on screen.
    fit_area: f32,
    /// The real length typed in for Set length, in meters.
    meters: f32,
    /// Set length only records the scale; nothing moves.
    units_only: bool,
    /// What Set length did.
    note: Option<String>,
}

thread_local! {
    static TOOL: RefCell<MeasureTool> = const {
        RefCell::new(MeasureTool {
            handle: None,
            mode: Mode::Distance,
            points: Vec::new(),
            clicks: Vec::new(),
            steps: 0,
            hover: None,
            shift: false,
            shift_at_press: false,
            axis_legs: false,
            fit_area: 25.0,
            meters: 1.0,
            units_only: false,
            note: None,
        })
    };
}

fn with<R>(f: impl FnOnce(&mut MeasureTool) -> R) -> R {
    TOOL.with_borrow_mut(f)
}

pub fn register(app: &Registrar) -> Result<(), String> {
    let tool = app.add_tool(ID, "Measure")?;
    tool.set_description("Measures between points on the surface, or square to a plane.")?;
    tool.set_help(
        "Click points on the surface to measure between them, or measure square to a plane, such \
         as the height between two floors. Set length scales the scene from one length you know, \
         and Keep saves a measurement with the project.",
    )?;
    let keywords = [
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
    ];
    tool.set_keywords(&keywords.map(String::from))?;
    tool.set_role(names::role::MEASURE)?;
    tool.set_icon(names::icon::RULER)?;
    tool.set_shortcut("u")?;
    with(|t| {
        t.handle = Some(tool);
        t.tell()
    })
}

impl MeasureTool {
    fn with_role(&self, role: Role) -> impl Iterator<Item = &SurfacePoint> {
        let clicks = self.clicks.iter();
        clicks.filter(move |(r, _)| *r == role).map(|(_, p)| p)
    }

    /// From plane: the plane, its normal turned up for a floor or ceiling
    /// (so heights above it are positive), else towards where the camera
    /// was at the first click.
    fn plane(&self, up: Vec3) -> Result<Plane, String> {
        let defining: Vec<&SurfacePoint> = self.with_role(Role::Plane).collect();
        let plane = plane_of(&defining)?;
        Ok(if plane.normal.dot(up).abs() > 0.7 {
            plane.facing(up)
        } else {
            plane.facing(defining[0].eye - plane.point)
        })
    }

    /// The measured length: the chain's total, or the last target's
    /// distance from the plane, in scene units. With it, the point Set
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

    /// A click on the surface at `at`, which `pick` found.
    fn click(&mut self, at: Vec3, pick: &SurfacePick) {
        let shift = self.shift_at_press;
        match self.mode {
            Mode::Distance => {
                if !shift && self.points.len() >= 2 {
                    self.points.clear();
                }
                self.points.push(at);
                self.steps = (self.steps + 1).min(self.points.len());
            }
            Mode::FromPlane => {
                let point = SurfacePoint::of(pick, at, self.fit_area);
                self.click_plane(point, shift);
                self.steps = (self.steps + 1).min(self.clicks.len());
            }
        }
        self.note = None;
    }

    /// From plane: a click adds a target once there's a plane; before
    /// that, or with Shift, it adds to the plane. A click while the plane
    /// can't be made starts it again.
    fn click_plane(&mut self, point: SurfacePoint, shift: bool) {
        let defining: Vec<&SurfacePoint> = self.with_role(Role::Plane).collect();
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

    fn has_points(&self) -> bool {
        match self.mode {
            Mode::Distance => !self.points.is_empty(),
            Mode::FromPlane => !self.clicks.is_empty(),
        }
    }

    fn instructions(&self) -> &'static str {
        match self.mode {
            Mode::Distance => {
                "Click: place a point to measure between · Shift+click: add a point to the chain"
            }
            Mode::FromPlane if self.clicks.is_empty() => {
                "Click: pick a flat surface as the plane · Shift+click: fit the plane through \
                 three or more points"
            }
            Mode::FromPlane => {
                "Click: measure from the plane · Shift+click: add a point to the plane"
            }
        }
    }

    /// Tells the app the hint for what it does now, and which of the app's
    /// commands it takes: undo while it has a point placed since Set
    /// length, Escape while it has points. Without, the keys are the
    /// app's again.
    fn tell(&self) -> Result<(), String> {
        let Some(tool) = &self.handle else {
            return Ok(());
        };
        tool.set_instructions(self.instructions());
        tool.set_takes(
            names::command::UNDO,
            (self.steps > 0).then_some("last point"),
        )?;
        let cancel = match self.mode {
            Mode::Distance => "cancel",
            Mode::FromPlane => "start over",
        };
        tool.set_takes(names::command::CANCEL, self.has_points().then_some(cancel))
    }

    /// Drops the measurement, to start a new one.
    fn clear(&mut self) {
        self.points.clear();
        self.clicks.clear();
        self.steps = 0;
        self.note = None;
    }

    /// The measurement as an object to keep, named after its kind and
    /// numbered after the kept ones of that kind.
    fn to_keep(&self, up: Vec3, kept: &[Kept]) -> Option<Kept> {
        let (what, kind) = match self.mode {
            Mode::Distance => ("Distance", Kind::Distance(self.points.clone())),
            Mode::FromPlane => {
                let plane = self.plane(up).ok()?;
                let targets = self.with_role(Role::Target).map(|p| p.point).collect();
                let kind = Kind::FromPlane {
                    point: plane.point,
                    normal: plane.normal.normalize(),
                    targets,
                };
                ("From plane", kind)
            }
        };
        let same = std::mem::discriminant(&kind);
        let count = kept
            .iter()
            .filter(|m| std::mem::discriminant(&m.kind) == same)
            .count();
        let m = Kept {
            name: format!("{what} {}", count + 1),
            visible: true,
            kind,
        };
        m.is_valid().then_some(m)
    }

    /// Keeps the measurement as an object, which becomes the active one,
    /// and starts a new one.
    fn keep(&mut self, doc: &Document) -> Result<(), String> {
        let kept: Vec<Kept> = doc
            .measurements()
            .iter()
            .filter_map(Kept::from_wit)
            .collect();
        let Some(measurement) = self.to_keep(vec3(doc.up()), &kept) else {
            return Ok(());
        };
        let index = doc.measurements().len() as u32;
        // Picking a measurement clears the selection: here in the same
        // undo step (deselecting nothing changes nothing).
        let label = "Keep Measurement";
        let step = open_step(label)?;
        add_measurement(&measurement.to_wit()?, label)?;
        selecting::select(&SplatSet::Indices(vec![]), SelectionMode::Set, label)?;
        drop(step);
        let object = ObjectRef {
            kind: names::object::MEASUREMENT.into(),
            at: vec![index],
        };
        app_control::set_active_object(&object)?;
        self.clear();
        Ok(())
    }

    /// Gives the scene its scale from the measurement (Set length): scales
    /// it about the measurement's middle, and sets its units, one undo
    /// step.
    fn set_length(&mut self, doc: &Document) -> Result<(), String> {
        let Some((length, center)) = self.measurement(vec3(doc.up())) else {
            return Ok(());
        };
        let usable = |x: f32| x.is_finite() && x > 1e-9;
        if !usable(length) || !usable(self.meters) {
            self.note = Some("Can't scale by that much".into());
            return Ok(());
        }
        if self.units_only {
            set_units(Some(length / self.meters), "Set Length")?;
            self.steps = 0;
            self.note = Some("Scale recorded; nothing moved".into());
            return Ok(());
        }
        let factor = self.meters / length;
        if !scalable(doc, factor) {
            self.note = Some("Can't scale by that much".into());
            return Ok(());
        }
        let label = "Set Length";
        let step = open_step(label)?;
        let translation = (center * (1.0 - factor)).into();
        move_scene((1.0, 0.0, 0.0, 0.0), factor, translation, label)?;
        set_units(Some(1.0), label)?;
        drop(step);
        // The measurement moves with the scene.
        for p in &mut self.points {
            *p = scaled(*p, center, factor);
        }
        for (_, p) in &mut self.clicks {
            *p = p.scaled(center, factor);
        }
        self.hover = None;
        self.steps = 0;
        self.note = Some(format!("Scaled the scene by {factor:.4}"));
        Ok(())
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
                        out.push(why);
                    }
                }
                Ok(plane) => {
                    let tilt = plane.tilt_degrees(up);
                    let defining: Vec<_> = self.with_role(Role::Plane).collect();
                    let from = match &defining[0].fit {
                        _ if defining.len() >= 3 => format!("through {} points", defining.len()),
                        Ok(f) if f.mesh && f.samples == 1 => "of the clicked mesh face".into(),
                        Ok(f) if f.mesh => format!("fitted to {} mesh faces", f.samples),
                        Ok(f) => format!("fitted to {} splats", f.samples),
                        Err(_) => String::new(),
                    };
                    out.push(format!("Plane {from}, {tilt:.2}° from level"));
                    if let Some(target) = self.with_role(Role::Target).last() {
                        let text = target_text(&plane, target, units);
                        out.push(format!("Last distance: {text}"));
                    }
                }
            },
        }
        out
    }

    fn draw_distance(&self, canvas: &Canvas<'_>) {
        for w in self.points.windows(2) {
            if self.axis_legs {
                canvas.legs(w[0], w[1]);
            }
            canvas.line(w[0], w[1], 2.0, LINE);
            let length = format_length(w[0].distance(w[1]), canvas.units);
            canvas.label((w[0] + w[1]) * 0.5, (0.0, 0.0), &length);
        }
        for p in &self.points {
            canvas.dot(*p, 4.0, LINE);
        }
        // The segment a click would add.
        let open = self.points.len() == 1 || (self.shift && !self.points.is_empty());
        if let (true, Some(last), Some(hover)) = (open, self.points.last(), self.hover) {
            canvas.line(*last, hover, 1.5, faded(LINE, 0.6));
            let length = format_length(last.distance(hover), canvas.units);
            canvas.label((*last + hover) * 0.5, (0.0, 0.0), &length);
        }
        if let [.., last] = self.points[..]
            && self.points.len() > 2
        {
            let total: f32 = self.points.windows(2).map(|w| w[0].distance(w[1])).sum();
            let total = format!("Total {}", format_length(total, canvas.units));
            canvas.label(last, (0.0, -18.0), &total);
        }
        if let Some(hover) = self.hover {
            canvas.dot(hover, 3.0, LINE);
        }
    }

    fn draw_plane(&self, canvas: &Canvas<'_>, up: Vec3) {
        let defining: Vec<&SurfacePoint> = self.with_role(Role::Plane).collect();
        for p in &defining {
            canvas.dot(p.point, 4.0, PLANE);
        }
        match self.plane(up) {
            Ok(plane) => {
                // A disc as wide as the fit area, or reaching every point.
                let center = plane.project(defining[0].point);
                let fitted = defining[0].fit.as_ref().ok().map(|f| f.radius);
                let reach = defining
                    .iter()
                    .map(|p| plane.project(p.point).distance(center))
                    .chain(fitted)
                    .fold(0.0, f32::max);
                canvas.disc(center, plane.normal, reach, PLANE);
                let mut placed = Vec::new();
                for target in self.with_role(Role::Target) {
                    let foot = plane.project(target.point);
                    canvas.line(target.point, foot, 2.0, LINE);
                    canvas.dot(target.point, 4.0, LINE);
                    canvas.dot(foot, 2.5, LINE);
                    canvas.label_square(
                        target.point,
                        foot,
                        &target_text(&plane, target, canvas.units),
                    );
                    placed.push(target.point);
                }
                // Where a click would measure (unfitted, so it may differ a
                // little), unless the pointer is on a measured point.
                if !self.shift
                    && let Some(hover) = self.hover
                    && placed
                        .iter()
                        .all(|p| !near_on_screen(canvas.camera, *p, hover))
                {
                    let foot = plane.project(hover);
                    canvas.line(hover, foot, 1.5, faded(LINE, 0.6));
                    let text = format_signed(plane.distance(hover), canvas.units);
                    canvas.label_square(hover, foot, &text);
                }
            }
            Err(why) => {
                if let Some(last) = defining.last() {
                    canvas.label(last.point, (0.0, -18.0), &why);
                }
            }
        }
        // The pointer, with the area a click would fit around it.
        let color = if self.clicks.is_empty() || self.shift {
            PLANE
        } else {
            LINE
        };
        if let Some(hover) = self.hover {
            canvas.dot(hover, 3.0, color);
            if let Some(at) = to_pixel(canvas.camera, crate::geometry::point(hover)) {
                let radius = self.fit_area * canvas.camera.pixels_per_point();
                canvas
                    .painter
                    .circle(at, radius)
                    .set_color(faded(color, 0.5));
            }
        }
    }
}

/// Whether `a` and `b` are within 10 points of each other on screen.
fn near_on_screen(camera: &Camera, a: Vec3, b: Vec3) -> bool {
    let screen = |p: Vec3| to_pixel(camera, crate::geometry::point(p));
    match (screen(a), screen(b)) {
        (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1) <= 10.0 * camera.pixels_per_point(),
        _ => false,
    }
}

/// Whether scaling the scene by `factor` leaves every layer's transform
/// invertible, as the app requires (it refuses the move otherwise).
fn scalable(doc: &Document, factor: f32) -> bool {
    (0..doc.layer_count())
        .filter_map(|i| doc.layer(i))
        .all(|layer| {
            let m = layer.transform();
            let column = |c: usize| Vec3::new(m[4 * c], m[4 * c + 1], m[4 * c + 2]).length();
            let smallest = column(0).min(column(1)).min(column(2));
            let scaled = smallest * factor;
            scaled.is_finite() && scaled >= 1e-6 && m.iter().all(|v| (v * factor).is_finite())
        })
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

pub fn input(input: &InputEvent) -> Result<(), String> {
    let shift = input.shift();
    let changed = with(|t| std::mem::replace(&mut t.shift, shift) != shift);
    match (input.kind(), input.position()) {
        (InputKind::Hover | InputKind::Drag, Some(at)) => pick_surface(at, HOVER)?,
        (InputKind::Press, Some(at)) => {
            with(|t| t.shift_at_press = shift);
            pick_surface(at, CLICK)?;
        }
        (InputKind::Leave, _) => {
            with(|t| t.hover = None);
            return redraw();
        }
        _ => {}
    }
    if changed { redraw() } else { Ok(()) }
}

pub fn picked(pick: &SurfacePick) -> Result<(), String> {
    with(|t| {
        match (pick.tag(), pick.point()) {
            (HOVER, point) => t.hover = point.map(vec3),
            (CLICK, Some(point)) => {
                t.click(vec3(point), pick);
                t.tell()?;
            }
            (CLICK, None) => {}
            (tag, _) => return Err(format!("no pick tagged {tag}")),
        }
        redraw()
    })
}

pub fn command(name: &str) -> Result<(), String> {
    with(|t| {
        match name {
            // Takes back the last point placed since Set length.
            names::command::UNDO => {
                if t.steps == 0 {
                    return Err("no point to take back".into());
                }
                match t.mode {
                    Mode::Distance => t.points.pop().map(|_| ()),
                    Mode::FromPlane => t.clicks.pop().map(|_| ()),
                }
                .ok_or("no point to take back")?;
                t.steps -= 1;
                t.note = None;
            }
            names::command::CANCEL => {
                t.clear();
                t.hover = None;
            }
            _ => return Err(format!("Measure takes no {name}")),
        }
        t.tell()?;
        redraw()
    })
}

/// Another tool was picked: the measurement stays for when it's picked
/// again.
pub fn deactivate() {
    with(|t| t.hover = None);
}

pub fn marks(camera: &Camera, painter: &Painter, doc: &Document) {
    let canvas = Canvas {
        painter,
        camera,
        units: doc.units_per_meter(),
    };
    with(|t| match t.mode {
        Mode::Distance => t.draw_distance(&canvas),
        Mode::FromPlane => t.draw_plane(&canvas, vec3(doc.up())),
    });
}

pub fn options(ui: &Ui, doc: &Document) -> Result<(), String> {
    with(|t| {
        let labels = Mode::ALL.map(|m| m.label().to_owned());
        let picked = Mode::ALL.iter().position(|m| *m == t.mode).unwrap_or(0) as u32;
        let mode = ui.choice("mode", "", &labels, picked);
        mode.set_hint(
            "What to measure: between clicked points, with their ΔX, ΔY and ΔZ; or square to \
             a plane fitted to the surface, e.g. the height between two floors, wherever you \
             click on them",
        );
        if t.mode == Mode::FromPlane {
            let new = ui.button("new-plane", "New plane");
            new.set_enabled(!t.clicks.is_empty());
            new.set_hint("Clear the plane and the measurements (Esc)");
        }
        ui.separator();
        ui.text("Real length");
        let meters = ui.number("meters", "", f64::from(t.meters));
        meters.set_range(Some(1e-4), Some(1e5))?;
        meters.set_speed(0.01)?;
        meters.set_suffix(" m")?;
        meters.set_hint("How long the measurement really is.");
        let up = vec3(doc.up());
        let measured = t.measurement(up).is_some();
        let set = ui.button("set-length", "Set length");
        set.set_enabled(measured);
        set.set_hint(match (measured, t.mode) {
            (false, _) => "Measure something first.",
            (true, Mode::Distance) => "Scale the scene so the measurement is as long as typed",
            (true, Mode::FromPlane) => {
                "Scale the scene so the last distance from the plane is as long as typed"
            }
        });
        let keep = ui.button("keep", "Keep");
        keep.set_enabled(measured);
        keep.set_hint(if measured {
            "Keep the measurement: it's listed under Measurements, drawn whatever tool is \
             active and saved with the project"
        } else {
            "Measure something first."
        });
        if let Some(note) = &t.note {
            ui.text(note);
        }
        ui.separator();
        match t.mode {
            Mode::Distance => {
                let legs = ui.checkbox("axis-legs", "Axis legs", t.axis_legs);
                legs.set_hint("Draw each segment's X, Y and Z parts.");
            }
            Mode::FromPlane => {
                ui.text("Fit area");
                let area = ui.number("fit-area", "", f64::from(t.fit_area));
                area.set_range(Some(4.0), Some(200.0))?;
                area.set_speed(0.5)?;
                area.set_decimals(0)?;
                area.set_suffix(" pt")?;
                area.set_hint(
                    "How far around a click the surface is fitted to find its plane (the ring \
                     around the pointer). Bigger averages out more noise; smaller fits small \
                     patches.",
                );
            }
        }
        let only = ui.checkbox("units-only", "Units only", t.units_only);
        only.set_hint(
            "Set length records the scene's units per meter without scaling it, to keep its \
             coordinates (e.g. to stay aligned with another model)",
        );
        // Last, so long readings don't push the buttons out of the bar.
        for line in t.readout(doc.units_per_meter(), up) {
            ui.separator();
            ui.text(&line);
        }
        Ok(())
    })
}

pub fn set_option(event: &Event, doc: &Document) -> Result<(), String> {
    with(|t| {
        let number = || event.number().map(|n| n as f32).ok_or("not a number");
        match event.id().as_str() {
            "mode" => {
                let picked = event.picked().ok_or("not a choice")? as usize;
                t.mode = *Mode::ALL.get(picked).ok_or("no such mode")?;
                t.hover = None;
                t.note = None;
            }
            "new-plane" => {
                t.clicks.clear();
                t.steps = 0;
            }
            "meters" => t.meters = number()?.clamp(1e-4, 1e5),
            "set-length" => t.set_length(doc)?,
            "keep" => t.keep(doc)?,
            "axis-legs" => t.axis_legs = event.on().ok_or("not a toggle")?,
            "fit-area" => t.fit_area = number()?.clamp(4.0, 200.0),
            "units-only" => t.units_only = event.on().ok_or("not a toggle")?,
            id => return Err(format!("no option {id}")),
        }
        t.tell()
    })
}
