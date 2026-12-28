//! Viewport tools: the app sends each what the pointer and its keys do
//! (`input`), and it asks for strokes for the GPU to find splats with, and
//! draws its marks when the app asks (`marks`, asked again after a call
//! that calls `redraw`). The Erase Brush has its strokes' hits handed back
//! (`hits`) and deletes them, showing them red while it's dragged (a
//! stroke's `preview`), as deep as the shared depth limit lets it
//! (`set-shared-options`), or on the surface alone with Shift
//! (`on-surface`); Band Select has the app select what its box
//! covers, or the splat clicked, then the one behind it (`set-behind`). It
//! shares B with Box Select 3D. The Erase Brush's options are kept between sessions, and [ and ]
//! change its size (`add-key`). The Tape Measure asks the GPU for the
//! surface under the pointer (`pick-surface`, answered in `picked`) and
//! measures along the points clicked, with each part's length beside it,
//! and what the surface under its first point is like (`surface-pick.fit`);
//! it takes the app's undo, redo, Escape and Enter while it has points
//! (`set-takes`, answered in `command`): Ctrl+Z takes the last point back,
//! Escape drops them, and Enter or its Apply button keeps the path in the
//! scene (`add-measurement`), as does picking another tool
//! (`deactivate`). Box Select 3D is in `box_select.rs`, Crop to Box in
//! `crop_box.rs`, Set Floor in `floor.rs`, Pick Face in `face_tool.rs` and Read Color in
//! `color_tool.rs`; their calls are passed on from here.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;
use gausswerk_plugin::types::FaceSet;

use crate::gausswerk::plugin::editing::{
    StateChange, add_measurement, change_face_states, change_states, make_measurement,
};
use crate::gausswerk::plugin::tool_control::{
    GizmoDrag, GizmoTransform, ScreenShape, StrokeHits, SurfaceFit, SurfacePick, hide_gizmo,
    pick_surface, redraw, show_gizmo, stroke,
};
use crate::{box_select, color_tool, crop_box, face_tool, faces, floor, thousands};

/// The Tape Measure's.
const YELLOW: Rgba = (1.0, 0.8, 0.1, 1.0);

/// How far around the Tape Measure's first point the surface is fitted,
/// in points on screen.
const FIT_RADIUS: f32 = 20.0;

/// The Erase Brush: its options, where the pointer is, and where it was at
/// the last step of the stroke under way.
struct Brush {
    /// The radius, in points.
    size: f64,
    hide: bool,
    /// Where its circle is drawn: none while the pointer is elsewhere.
    at: Option<Pixel>,
    last: Option<Pixel>,
    /// The viewport's pixels per point, which size the circle in pixels.
    pixels_per_point: f32,
    /// How hard a pen presses; 1 for a mouse.
    pressure: f32,
}

static BRUSH: Mutex<Brush> = Mutex::new(Brush {
    size: 20.0,
    hide: false,
    at: None,
    last: None,
    pixels_per_point: 1.0,
    pressure: 1.0,
});

/// Band Select: where its drag started with the mode it started with,
/// whether it's gone far enough to be one rather than a click, where the
/// pointer is, the viewport's width, and the last click.
struct Band {
    start: Option<(Pixel, SelectionMode)>,
    dragged: bool,
    at: Option<Pixel>,
    width: f32,
    clicks: Clicks,
}

/// How far a press moves before it's a drag, in points.
const CLICK_SLOP: f32 = 4.0;

/// The last click: where it was, how the camera saw the scene, and how
/// many splats back it went.
struct Clicks {
    last: Option<(Pixel, Vec<f32>, u32)>,
}

impl Clicks {
    /// How many splats back a click at `at` goes: one more than the last,
    /// if that was at about the same spot of the same view.
    fn behind(&mut self, at: Pixel, camera: &Camera) -> u32 {
        let slop = CLICK_SLOP * camera.pixels_per_point();
        let seen = [camera.view(), camera.projection()].concat();
        let behind = match &self.last {
            Some((last, view, behind)) if apart(*last, at) <= slop && *view == seen => behind + 1,
            _ => 0,
        };
        self.last = Some((at, seen, behind));
        behind
    }
}

/// How far `a` is from `b`, in pixels.
fn apart(a: Pixel, b: Pixel) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

static BAND: Mutex<Band> = Mutex::new(Band {
    start: None,
    dragged: false,
    at: None,
    width: 0.0,
    clicks: Clicks { last: None },
});

/// The Tape Measure: the points clicked, those Ctrl+Z took back (for
/// Ctrl+Y), and the surface under the pointer.
struct Tape {
    points: Vec<Point>,
    taken_back: Vec<Point>,
    hover: Option<Point>,
}

static TAPE: Mutex<Tape> = Mutex::new(Tape {
    points: Vec::new(),
    taken_back: Vec::new(),
    hover: None,
});

/// The Tape Measure's handle, kept to say which of the app's commands it
/// takes as its points come and go.
static TAPE_TOOL: Mutex<Option<Tool>> = Mutex::new(None);

/// The Tape Measure's tags for its picks: which one an answer is for.
const HOVER: u32 = 0;
const CLICK: u32 = 1;

/// Adds the tools, and the Mark Test with the `misbehave` feature.
pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    let erase = app.add_tool("erase", "Erase Brush")?;
    // On the rail with cleaning up, though it paints.
    erase.set_role(names::role::CLEAN_UP)?;
    erase.set_icon(names::icon::ERASER)?;
    erase.set_description("Deletes the splats and faces painted over with a round brush.")?;
    erase.set_help(
        "Paint over splats, or faces of meshes, to delete them, or to hide them until you decide.",
    )?;
    erase.set_keywords(&["rubber".into(), "remove".into()])?;
    erase.set_instructions(
        "Drag: delete the splats (or hide them) · Shift: only those on the surface",
    );
    erase.set_shared_options(&[names::shared_option::DEPTH_LIMIT.into()])?;
    erase.set_shortcut("x")?;
    erase.add_key(names::key::OPEN_BRACKET, "smaller")?;
    erase.add_key(names::key::CLOSE_BRACKET, "larger")?;

    let band = app.add_tool("band", "Band Select")?;
    band.set_role(names::role::SELECT)?;
    band.set_icon(names::icon::ROWS)?;
    band.set_instructions(
        "Drag up or down: select a band across the view · Click: select the splat seen there · \
         Click again: the one behind it",
    );
    band.set_shared_options(&[
        names::shared_option::SELECTION_MODE.into(),
        names::shared_option::WHOLE_GAUSSIAN.into(),
        names::shared_option::DEPTH_LIMIT.into(),
    ])?;
    band.set_shortcut("b")?;

    // Not "Measure": the app's own tool has that name.
    let tape = app.add_tool("tape", "Tape Measure")?;
    tape.set_role(names::role::MEASURE)?;
    tape.set_icon(names::icon::RULER)?;
    // After the app's own ways to measure.
    tape.set_order(1000)?;
    tape.set_instructions("Click: add a point to the path");
    *TAPE_TOOL.lock().unwrap() = Some(tape);

    box_select::register(app)?;
    crop_box::register(app)?;
    floor::register(app)?;
    face_tool::register(app)?;
    color_tool::register(app)?;
    if cfg!(feature = "misbehave") {
        register_mark_test(app)?;
    }
    Ok(())
}

pub(crate) fn input(tool: String, input: &InputEvent, doc: &Document) -> Result<(), String> {
    match tool.as_str() {
        "erase" => erase(input),
        "band" => band(input),
        "tape" => tape(input),
        box_select::ID => box_select::input(input, doc),
        crop_box::ID => crop_box::input(input),
        floor::ID => floor::input(input),
        face_tool::ID => face_tool::input(input),
        color_tool::ID => color_tool::input(input),
        "marks" => mark_test(input),
        _ => Err(format!("no tool {tool}")),
    }
}

pub(crate) fn hits(tool: String, hits: &StrokeHits, _doc: &Document) -> Result<(), String> {
    let faces = hits.faces();
    let hits = gausswerk_plugin::read_stroke_hits(hits);
    if tool == "marks" && cfg!(feature = "misbehave") {
        // Not in `hits`: there's no pointer to pick under.
        let refused = pick_surface((0.0, 0.0), 0).err().unwrap_or_default();
        app_control::clear_splat_colors()?;
        crate::menu::select_above(0.5, "Select Brighter than Grey")?;
        return app_control::status(&format!("{} hits ({refused})", hits.len()));
    }
    if tool != "erase" || (hits.is_empty() && faces.is_empty()) {
        return Ok(());
    }
    let hide = BRUSH.lock().unwrap().hide;
    let (change, done) = match hide {
        true => (StateChange::Hide, "hidden"),
        false => (StateChange::Delete, "erased"),
    };
    let mut erased = Vec::new();
    if !hits.is_empty() {
        erased.push(format!("{} splats", thousands(hits.len() as u32)));
        change_states(&SplatSet::Indices(hits), change, "Erase")?;
    }
    if !faces.is_empty() {
        erased.push(format!("{} faces", thousands(faces::count(&faces))));
        change_face_states(&FaceSet::Faces(faces), change, "Erase")?;
    }
    app_control::status(&format!("{} {done}", erased.join(" and ")))
}

pub(crate) fn command(tool: String, name: String, doc: &Document) -> Result<(), String> {
    if tool == crop_box::ID && name == names::command::CANCEL {
        return crop_box::cancel(doc);
    }
    if tool == floor::ID && name == names::command::CANCEL {
        floor::cancel();
        return redraw();
    }
    if tool != "tape" {
        return Err(format!("{tool} takes no {name}"));
    }
    let mut tape = TAPE.lock().unwrap();
    match name.as_str() {
        names::command::UNDO => {
            let point = tape.points.pop().ok_or("no point to take back")?;
            tape.taken_back.push(point);
        }
        names::command::REDO => {
            let point = tape.taken_back.pop().ok_or("no point to put back")?;
            tape.points.push(point);
        }
        names::command::CANCEL => {
            tape.points.clear();
            tape.taken_back.clear();
        }
        names::command::APPLY => {
            keep(&tape.points)?;
            tape.points.clear();
            tape.taken_back.clear();
        }
        _ => return Err(format!("the Tape Measure takes no {name}")),
    }
    takes(&tape)?;
    redraw()
}

/// Another tool was picked: the Tape Measure keeps its path, as Enter
/// would.
pub(crate) fn deactivate(tool: String, _doc: &Document) -> Result<(), String> {
    match tool.as_str() {
        "erase" => {
            let mut brush = BRUSH.lock().unwrap();
            brush.last = None;
            brush.at = None;
        }
        "band" => {
            let mut band = BAND.lock().unwrap();
            band.start = None;
            band.at = None;
        }
        "tape" => {
            let mut tape = TAPE.lock().unwrap();
            if tape.points.len() >= 2 {
                keep(&tape.points)?;
            }
            tape.points.clear();
            tape.taken_back.clear();
            tape.hover = None;
            takes(&tape)?;
        }
        box_select::ID => box_select::deactivate(),
        crop_box::ID => crop_box::deactivate(),
        face_tool::ID => face_tool::deactivate()?,
        _ => {}
    }
    Ok(())
}

pub(crate) fn options(tool: String, ui: &Ui) -> Result<(), String> {
    if tool == box_select::ID {
        return box_select::options(ui);
    }
    if tool == crop_box::ID {
        return crop_box::options(ui);
    }
    if tool != "erase" {
        return Ok(());
    }
    let brush = BRUSH.lock().unwrap();
    let size = ui.slider("size", "Size", brush.size, 2.0, 200.0);
    size.set_logarithmic(true)?;
    size.set_decimals(0)?;
    size.set_suffix(" pt")?;
    ui.checkbox("hide", "Hide instead", brush.hide);
    Ok(())
}

pub(crate) fn set_option(tool: String, event: &Event, doc: &Document) -> Result<(), String> {
    if tool == crop_box::ID {
        return crop_box::set_option(event, doc);
    }
    if tool == box_select::ID {
        return box_select::set_option(event);
    }
    let mut brush = BRUSH.lock().unwrap();
    match (tool.as_str(), event.id().as_str()) {
        ("erase", "size") => {
            let size = event.number().ok_or("not a number")?;
            brush.size = size.clamp(2.0, 200.0);
        }
        ("erase", "hide") => brush.hide = event.on().ok_or("not a toggle")?,
        (_, id) => return Err(format!("no option {id}")),
    }
    Ok(())
}

// As the Opacity Filter's: a line of numbers, a version first.
pub(crate) fn save_tool_settings(tool: String) -> Option<String> {
    match tool.as_str() {
        "erase" => {
            let brush = BRUSH.lock().unwrap();
            Some(format!("1 {} {}", brush.size, brush.hide as u8))
        }
        // For the host's tests: more than it keeps.
        "marks" if cfg!(feature = "misbehave") => Some("x".repeat(65 << 10)),
        _ => None,
    }
}

pub(crate) fn load_tool_settings(tool: String, saved: String) {
    if tool == "marks" && cfg!(feature = "misbehave") {
        panic!("settings that crash the plugin");
    }
    let numbers: Vec<f64> = saved
        .split_whitespace()
        .map_while(|n| n.parse().ok())
        .collect();
    let [1.0, size, hide] = numbers[..] else {
        return log("tool settings not understood");
    };
    if tool == "erase" {
        let mut brush = BRUSH.lock().unwrap();
        brush.size = size.clamp(2.0, 200.0);
        brush.hide = hide != 0.0;
    }
}

pub(crate) fn picked(tool: String, pick: &SurfacePick, doc: &Document) -> Result<(), String> {
    if tool == box_select::ID {
        return box_select::picked(pick);
    }
    if tool == crop_box::ID {
        return crop_box::picked(pick, doc);
    }
    if tool == floor::ID {
        return floor::picked(pick);
    }
    if tool == face_tool::ID {
        return face_tool::picked(pick);
    }
    if tool != "tape" {
        return Err(format!("no picks for {tool}"));
    }
    let mut tape = TAPE.lock().unwrap();
    match (pick.tag(), pick.point()) {
        (HOVER, point) => tape.hover = point,
        (CLICK, Some(point)) => {
            tape.points.push(point);
            tape.taken_back.clear();
            takes(&tape)?;
            if tape.points.len() >= 2 {
                app_control::status(&format!("Length: {:.3}", length(&tape.points)))?;
            } else if let Ok(fit) = pick.fit(FIT_RADIUS) {
                app_control::status(&surface(&fit, pick.eye(), doc.up()))?;
            }
        }
        (CLICK, None) => {
            let (x, y) = pick.at();
            app_control::status(&format!("Nothing solid at {x:.0}, {y:.0}"))?;
        }
        (tag, _) => return Err(format!("no pick tagged {tag}")),
    }
    redraw()
}

pub(crate) fn gizmo_moved(tool: String, drag: &GizmoDrag, doc: &Document) -> Result<(), String> {
    match tool.as_str() {
        box_select::ID => box_select::gizmo_moved(drag),
        crop_box::ID => crop_box::gizmo_moved(drag, doc),
        "marks" => mark_test_gizmo(drag.done()),
        _ => Err(format!("no gizmo for {tool}")),
    }
}

/// What the surface `fit` found is like: its tilt from level (`up`), the
/// side the camera saw it from (at `eye`), and what it was fitted to.
fn surface(fit: &SurfaceFit, eye: Point, up: Point) -> String {
    let dot = |a: Point, b: Point| a.0 * b.0 + a.1 * b.1 + a.2 * b.2;
    let (normal, point) = (fit.normal(), fit.point());
    let tilt = dot(normal, up).abs().min(1.0).acos().to_degrees();
    let to_eye = (eye.0 - point.0, eye.1 - point.1, eye.2 - point.2);
    let side = if dot(to_eye, up) >= 0.0 {
        "above"
    } else {
        "below"
    };
    let what = if fit.on_mesh() {
        "mesh faces"
    } else {
        "splats"
    };
    format!(
        "On a surface {tilt:.1}° from level, seen from {side}: {} {what} within {:.2}",
        fit.samples(),
        fit.radius()
    )
}

/// Draws tool `tool`'s marks from what its calls left.
pub(crate) fn marks(tool: String, camera: &Camera, painter: &Painter) -> Result<(), String> {
    match tool.as_str() {
        "erase" => {
            let brush = BRUSH.lock().unwrap();
            if let Some(at) = brush.at {
                circle(painter, at, brush.radius())?;
            }
            Ok(())
        }
        "band" => band_marks(&BAND.lock().unwrap(), painter),
        "tape" => tape_marks(&TAPE.lock().unwrap(), painter),
        box_select::ID => box_select::marks(camera, painter),
        crop_box::ID => crop_box::marks(painter),
        floor::ID => {
            floor::marks(painter);
            Ok(())
        }
        "marks" => mark_test_marks(painter),
        _ => Ok(()),
    }
}

/// A line in the scene, `width` points wide.
pub(crate) fn scene_line(
    painter: &Painter,
    a: Point,
    b: Point,
    width: f32,
    color: Rgba,
) -> Result<(), String> {
    let line = painter.scene_line(a, b);
    line.set_width(width)?;
    line.set_color(color);
    Ok(())
}

/// A circle in pixels, outlined in the selection's color.
fn circle(painter: &Painter, center: Pixel, radius: f32) -> Result<(), String> {
    let circle = painter.circle(center, radius);
    circle.set_color(painter.selection_color());
    circle.set_width(1.5)
}

impl Brush {
    /// The radius in pixels: down to half of it as a pen presses lightly.
    fn radius(&self) -> f32 {
        self.size as f32 * self.pixels_per_point * (0.5 + 0.5 * self.pressure)
    }
}

/// The Erase Brush: a circle follows the pointer, and a drag sends a
/// capsule from the last position to this one at every move; [ and ]
/// shrink and grow it, as they do the app's brushes.
fn erase(input: &InputEvent) -> Result<(), String> {
    let mut brush = BRUSH.lock().unwrap();
    brush.pixels_per_point = input.camera().pixels_per_point();
    brush.pressure = input.pressure().unwrap_or(1.0);
    let kind = input.kind();
    if kind == InputKind::KeyDown {
        match input.key().as_deref() {
            Some("[") => brush.size = (brush.size / 1.25).max(2.0),
            Some("]") => brush.size = (brush.size * 1.25).min(200.0),
            _ => {}
        }
    }
    let at = input.position();
    brush.at = if kind == InputKind::Leave {
        None
    } else {
        at.or(brush.at)
    };
    let (Some(at), radius) = (at, brush.radius()) else {
        return redraw();
    };
    match (kind, brush.last) {
        (InputKind::Press, _) => {
            let step = stroke(&ScreenShape::Capsule((at, at, radius)), SelectionMode::Set)?;
            step.begin();
            step.for_tool();
            step.with_faces();
            if input.shift() {
                step.on_surface();
            }
            // What the stroke hits shows red until it's let go, and erased.
            let red = step.preview()?;
            red.set_color(Some((1.0, 0.15, 0.1)))?;
        }
        (InputKind::Drag, Some(last)) => {
            stroke(
                &ScreenShape::Capsule((last, at, radius)),
                SelectionMode::Set,
            )?;
        }
        (InputKind::Release, Some(last)) => {
            let step = stroke(
                &ScreenShape::Capsule((last, at, radius)),
                SelectionMode::Set,
            )?;
            step.finish();
        }
        _ => {}
    }
    brush.last = matches!(kind, InputKind::Press | InputKind::Drag).then_some(at);
    redraw()
}

/// Band Select: a box across the whole view, from where the drag started
/// to the pointer, selected again at every move as the app's Box Select
/// does; or for a click, the splat seen there, and the one behind it for
/// another.
fn band(input: &InputEvent) -> Result<(), String> {
    let mut band = BAND.lock().unwrap();
    band.width = input.camera().size().0;
    let kind = input.kind();
    band.at = match kind {
        InputKind::Leave => None,
        _ => input.position().or(band.at),
    };
    let Some(at) = band.at else {
        return redraw();
    };
    if kind == InputKind::Press {
        band.start = Some((at, input.mode()));
        band.dragged = false;
    }
    if let (Some((from, mode)), InputKind::Drag | InputKind::Release) = (band.start, kind) {
        let camera = input.camera();
        band.dragged |= apart(from, at) > CLICK_SLOP * camera.pixels_per_point();
        let step = if band.dragged {
            stroke(
                &ScreenShape::Rect(((0.0, from.1), (band.width, at.1))),
                mode,
            )?
        } else if kind == InputKind::Release {
            let click = stroke(&ScreenShape::Click(at), mode)?;
            click.set_behind(band.clicks.behind(at, &camera))?;
            click
        } else {
            return redraw();
        };
        step.begin();
        if kind == InputKind::Release {
            step.finish();
        }
    }
    if matches!(kind, InputKind::Release | InputKind::Leave) {
        band.start = None;
    }
    redraw()
}

/// A line across the view at the pointer, or the band being dragged with
/// its mode beside the pointer.
fn band_marks(band: &Band, painter: &Painter) -> Result<(), String> {
    let Some((x, y)) = band.at else {
        return Ok(());
    };
    let color = painter.selection_color();
    let Some(((_, top), mode)) = band.start else {
        painter
            .path(&[(0.0, y), (band.width, y)], false)
            .set_color(color);
        return Ok(());
    };
    let corners = [(0.0, top), (band.width, top), (band.width, y), (0.0, y)];
    let rect = painter.path(&corners, true);
    rect.set_color(color);
    let (r, g, b, _) = color;
    rect.set_fill((r, g, b, 0.08))?;
    let badge = match mode {
        SelectionMode::Set => None,
        SelectionMode::Add => Some("Add"),
        SelectionMode::Subtract => Some("Subtract"),
        SelectionMode::Intersect => Some("Intersect"),
    };
    if let Some(badge) = badge {
        painter.text((x + 12.0, y + 12.0), badge).set_color(color);
    }
    Ok(())
}

/// The Tape Measure: the surface under the pointer is picked at every
/// move (the app answers for where it is now, a frame or more later), and
/// at a press; `picked` gets the answers.
fn tape(input: &InputEvent) -> Result<(), String> {
    let position = input.position();
    match (input.kind(), position) {
        (InputKind::Hover | InputKind::Drag, Some(at)) => pick_surface(at, HOVER),
        (InputKind::Press, Some(at)) => pick_surface(at, CLICK),
        (InputKind::Leave, _) => {
            TAPE.lock().unwrap().hover = None;
            redraw()
        }
        _ => Ok(()),
    }
}

/// Says which of the app's commands the Tape Measure takes now, each with
/// what it does: undo while it has a point to take back, redo while one
/// was taken back, Escape while it has points, Enter and Apply from two.
/// Without points, the keys are the app's again.
fn takes(tape: &Tape) -> Result<(), String> {
    let tool = TAPE_TOOL.lock().unwrap();
    let Some(tool) = &*tool else {
        return Ok(());
    };
    let some = !tape.points.is_empty();
    tool.set_takes(names::command::UNDO, some.then_some("last point"))?;
    tool.set_takes(
        names::command::REDO,
        (!tape.taken_back.is_empty()).then_some("point back"),
    )?;
    tool.set_takes(names::command::CANCEL, some.then_some("clear the path"))?;
    tool.set_takes(
        names::command::APPLY,
        (tape.points.len() >= 2).then_some("Keep"),
    )
}

/// Keeps the path in the scene, as the app's Measure tool keeps what it
/// measured: listed under Measurements and saved with the project.
fn keep(points: &[Point]) -> Result<(), String> {
    if points.len() < 2 {
        return Err("click two points to measure first".into());
    }
    let name = format!("Tape {:.3}", length(points));
    let path = make_measurement(&name, names::measurement::DISTANCE, points)?;
    add_measurement(&path, "Keep Measurement")?;
    app_control::status("Kept under Measurements")
}

/// The points as dots, the path between them with each part's length by
/// its middle and the whole length above the last point, and the surface
/// under the pointer (a faint line to it from the last point). The labels
/// are scene text, which follows its point as the camera moves.
fn tape_marks(tape: &Tape, painter: &Painter) -> Result<(), String> {
    let faint = (1.0, 0.8, 0.1, 0.6);
    for &p in &tape.points {
        painter.scene_marker(p, 5.0).set_color(YELLOW);
    }
    for pair in tape.points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        scene_line(painter, a, b, 2.0, YELLOW)?;
        let length = format!("{:.3}", distance(a, b));
        painter
            .scene_text(middle(a, b), (0.0, 0.0), &length)
            .set_color(YELLOW);
    }
    if let [_, _, _, ..] = tape.points[..] {
        let last = tape.points[tape.points.len() - 1];
        let total = format!("total {:.3}", length(&tape.points));
        painter
            .scene_text(last, (0.0, -18.0), &total)
            .set_color(YELLOW);
    }
    if let (Some(&last), Some(hover)) = (tape.points.last(), tape.hover) {
        scene_line(painter, last, hover, 1.0, faint)?;
        let length = format!("{:.3}", distance(last, hover));
        painter
            .scene_text(middle(last, hover), (0.0, 0.0), &length)
            .set_color(faint);
    }
    if let Some(p) = tape.hover {
        painter.scene_marker(p, 3.0).set_color((1.0, 1.0, 1.0, 0.8));
    }
    Ok(())
}

fn middle(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0, (a.2 + b.2) / 2.0)
}

/// The path's length, part by part.
fn length(points: &[Point]) -> f32 {
    points
        .windows(2)
        .map(|pair| distance(pair[0], pair[1]))
        .sum()
}

pub(crate) fn distance(a: Point, b: Point) -> f32 {
    let d = (a.0 - b.0, a.1 - b.1, a.2 - b.2);
    (d.0 * d.0 + d.1 * d.1 + d.2 * d.2).sqrt()
}

// The Mark Test, for the host's tests (the `misbehave` feature).

/// What the Mark Test's last pointer event left for `marks` to draw.
static MARK_TEST: Mutex<Option<MarkTest>> = Mutex::new(None);

#[derive(Clone, Copy)]
enum MarkTest {
    /// After a press: a mark of each kind.
    Every(Pixel),
    /// After a drag: a mark that isn't a number, which the app turns away.
    NotANumber,
}

/// The Mark Test's gizmo: at the origin, unturned, unscaled.
const UNMOVED: GizmoTransform = GizmoTransform {
    translation: (0.0, 0.0, 0.0),
    rotation: (1.0, 0.0, 0.0, 0.0),
    scale: (1.0, 1.0, 1.0),
};

/// Adds the Mark Test with a shortcut the app has (Box Select's), which it
/// goes without, asking on the way for keys and a shared option a tool can't
/// have, which fail, as the log says: a plugin that `?`s them isn't loaded.
fn register_mark_test(app: &Registrar) -> Result<(), String> {
    let test = app.add_tool("marks", "Mark Test")?;
    test.set_shortcut("q")?;
    let mut refused = Vec::new();
    for key in ["delete", "h", "escape", "d", "f5"] {
        refused.push(test.add_key(key, "").err().unwrap_or_default());
    }
    // A name the app doesn't have leaves those shown as they were.
    test.set_shared_options(&[names::shared_option::SOFT_SELECTION.into()])?;
    let sideways = test.set_shared_options(&["sideways".into()]);
    refused.push(sideways.err().unwrap_or_default());
    log(&format!("Mark Test: {}", refused.join("; ")));
    Ok(())
}

/// For the host's tests: a press asks for a mark of each kind and shows a
/// gizmo at the origin, asking for handles it can't have too; a drag
/// deletes splat 1 and asks for a mark that isn't a number; a release
/// fails, so its edit isn't made. A hover asks for previews and gizmos
/// that can't be shown. Delete deletes splat 2;
/// each key says whether it went down or up.
fn mark_test(input: &InputEvent) -> Result<(), String> {
    let kind = input.kind();
    if let (InputKind::KeyDown | InputKind::KeyUp, Some(key)) = (kind, input.key()) {
        if key == "delete" && kind == InputKind::KeyDown {
            change_states(&SplatSet::Indices(vec![2]), StateChange::Delete, "Delete")?;
        }
        let way = if kind == InputKind::KeyDown {
            "down"
        } else {
            "up"
        };
        let again = if input.repeat() { " again" } else { "" };
        return app_control::status(&format!("{key} {way}{again}{}", held(input)));
    }
    let mut refused = Vec::new();
    match kind {
        InputKind::Press => {
            // Handles it can't have are refused, and leave those it has.
            let gizmo = show_gizmo(UNMOVED)?;
            gizmo.set_handles(&["translate".to_string()])?;
            refused.push(gizmo.set_handles(&[]).err().unwrap_or_default());
            let spin = gizmo.set_handles(&["spin".to_string()]);
            refused.push(spin.err().unwrap_or_default());
            let sideways = gizmo.set_orientation("sideways");
            refused.push(sideways.err().unwrap_or_default());
            *MARK_TEST.lock().unwrap() =
                Some(MarkTest::Every(input.position().unwrap_or_default()));
        }
        InputKind::Drag => {
            change_states(&SplatSet::Indices(vec![1]), StateChange::Delete, "Delete")?;
            *MARK_TEST.lock().unwrap() = Some(MarkTest::NotANumber);
        }
        InputKind::Release => {
            *MARK_TEST.lock().unwrap() = None;
            change_states(&SplatSet::Indices(vec![3]), StateChange::Delete, "Delete")?;
            return Err("released".into());
        }
        InputKind::Hover => {
            // Refused, and the call carries on: a box behind another, a
            // preview outside a stroke's first step, and one that isn't a
            // number.
            let corners = ((0.0, 0.0), (1.0, 1.0));
            let rect = stroke(&ScreenShape::Rect(corners), SelectionMode::Set)?;
            refused.push(rect.set_behind(1).err().unwrap_or_default());
            let step = stroke(&ScreenShape::Click((0.0, 0.0)), SelectionMode::Set)?;
            refused.push(step.preview().err().unwrap_or_default());
            step.begin();
            step.for_tool();
            let preview = step.preview()?;
            refused.push(preview.set_strength(f32::NAN).err().unwrap_or_default());
            preview.set_color(Some((0.0, 0.0, 1.0)))?;
            preview.set_mode(names::paint_mode::TINT)?;
            preview.set_strength(0.5)?;
            preview.set_flatten(0.25)?;
            preview.set_opacity(Some(0.75))?;
            preview.set_only_selected(true);
            // So are gizmos that can't be shown, each with its reason.
            let bad = [
                GizmoTransform {
                    translation: (f32::NAN, 0.0, 0.0),
                    ..UNMOVED
                },
                GizmoTransform {
                    rotation: (0.0, 0.0, 0.0, 0.0),
                    ..UNMOVED
                },
                GizmoTransform {
                    scale: (1.0, 0.0, 1.0),
                    ..UNMOVED
                },
            ];
            for transform in bad {
                refused.push(show_gizmo(transform).err().unwrap_or_default());
            }
        }
        _ => {}
    }
    redraw()?;
    app_control::status(&format!(
        "{}{}; {}",
        input.kind_name(),
        held(input),
        refused.join("; ")
    ))
}

/// The keys held for `input` besides Shift, or nothing for none.
fn held(input: &InputEvent) -> String {
    let keys = [
        ("alt", input.alt()),
        ("ctrl", input.ctrl()),
        ("command", input.command()),
    ];
    let held: Vec<&str> = (keys.iter().filter(|(_, on)| *on))
        .map(|(key, _)| *key)
        .collect();
    match &held[..] {
        [] => String::new(),
        held => format!(" with {}", held.join(" ")),
    }
}

/// The Mark Test's marks, as its last pointer event left them.
fn mark_test_marks(painter: &Painter) -> Result<(), String> {
    match *MARK_TEST.lock().unwrap() {
        Some(MarkTest::Every(at)) => {
            let path = painter.path(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], true);
            path.set_color(YELLOW);
            path.set_fill(YELLOW)?;
            circle(painter, at, 5.0)?;
            painter.text((20.0, 20.0), "text").set_color(YELLOW);
            scene_line(painter, (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), 2.0, YELLOW)?;
            painter.scene_marker((0.0, 1.0, 0.0), 4.0).set_color(YELLOW);
        }
        Some(MarkTest::NotANumber) => {
            painter.circle((f32::NAN, 0.0), 5.0);
        }
        None => painter.keep(),
    }
    Ok(())
}

/// For the host's tests: the Mark Test's gizmo can't be shown again or
/// hidden while it's dragged, which it says; once let go it hides it.
fn mark_test_gizmo(done: bool) -> Result<(), String> {
    let status = if done {
        hide_gizmo()?;
        "let go".to_owned()
    } else {
        let shown = show_gizmo(UNMOVED).err().unwrap_or_default();
        let hidden = hide_gizmo().err().unwrap_or_default();
        format!("dragged; {shown}; {hidden}")
    };
    app_control::status(&status)
}
