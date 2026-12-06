//! Viewport tools: the app sends each what the pointer does (`input`), and
//! it answers with a stroke for the GPU to find splats with, and marks to
//! draw. The Erase Brush has its strokes' hits handed back (`hits`) and
//! deletes them, showing them red while it's dragged (`preview-hits`);
//! Band Select has the app select what its box covers. The Erase Brush's
//! options are kept between sessions (`tool-settings`), and [ and ] change
//! its size (`tool-keys`). The Tape Measure asks the GPU for the surface
//! under the pointer (`pick-surface`, answered in `picked`) and measures
//! between two clicks; Enter keeps the measurement in the scene
//! (`add-measurement`). Box Select 3D is in `box_select.rs`; its calls are
//! passed on from here.

use std::sync::Mutex;

use crate::exports::gausswerk::plugin::panels::{Event, Slider, Value, Widget, WidgetKind};
use crate::exports::gausswerk::plugin::roles::Role;
use crate::exports::gausswerk::plugin::tools::KeyEvent;
use crate::exports::gausswerk::plugin::tools::SurfacePick;
use crate::exports::gausswerk::plugin::tools::{
    Camera, Circle, Mark, Path, Pointer, PointerKind, Response, ScreenShape, Stroke, StrokeUse,
    ToolGroup, ToolInfo,
};
use crate::gausswerk::plugin::editing::{StateChange, add_measurement, change_states};
use crate::gausswerk::plugin::host::{Measurement, log};
use crate::gausswerk::plugin::tool_control::{
    Gizmo, GizmoModes, GizmoOrientation, GizmoTransform, HitPaint, hide_gizmo, pick_surface,
    preview_hits, show_gizmo,
};
use crate::gausswerk::plugin::types::{Action, Line, Marker, Rgba, SelectionMode};
use crate::{Document, box_select, thousands, widget};

const YELLOW: (f32, f32, f32, f32) = (1.0, 0.8, 0.1, 1.0);

/// The Erase Brush: its options, and where the pointer was at the last
/// step of the stroke under way.
struct Brush {
    /// The radius, in points.
    size: f64,
    hide: bool,
    last: Option<(f32, f32)>,
}

static BRUSH: Mutex<Brush> = Mutex::new(Brush {
    size: 20.0,
    hide: false,
    last: None,
});

/// Where Band Select's drag started (y), and the mode it started with.
static BAND: Mutex<Option<(f32, SelectionMode)>> = Mutex::new(None);

type Point = (f32, f32, f32);

/// The Tape Measure: the points clicked, and the surface under the
/// pointer.
struct Tape {
    /// None, the first end, or both.
    ends: Vec<Point>,
    hover: Option<Point>,
    /// How the scene was seen at the last pointer event, to put the
    /// distance's label in the view.
    camera: Option<Camera>,
}

static TAPE: Mutex<Tape> = Mutex::new(Tape {
    ends: Vec::new(),
    hover: None,
    camera: None,
});

/// The Tape Measure's tags for its picks: which one an answer is for.
const HOVER: u32 = 0;
const CLICK: u32 = 1;

pub(crate) fn tools() -> Vec<ToolInfo> {
    let mut tools = vec![
        ToolInfo {
            id: "erase".into(),
            name: "Erase Brush".into(),
            group: ToolGroup::Paint,
            icon: Some("eraser".into()),
            hint: Some("Drag: delete the splats (or hide them) · [ / ]: brush size".into()),
            shortcut: Some("x".into()),
            selects: false,
            keys: Vec::new(),
        },
        ToolInfo {
            id: "band".into(),
            name: "Band Select".into(),
            group: ToolGroup::Select,
            icon: Some("rows".into()),
            hint: Some("Drag up or down: select a band across the view".into()),
            shortcut: None,
            selects: true,
            keys: Vec::new(),
        },
        ToolInfo {
            id: "tape".into(),
            // Not "Measure": the app's own tool has that name.
            name: "Tape Measure".into(),
            group: ToolGroup::Other,
            icon: Some("ruler".into()),
            hint: Some("Click two points: measure between them · Enter: keep it".into()),
            shortcut: None,
            selects: false,
            keys: Vec::new(),
        },
        box_select::info(),
    ];
    if cfg!(feature = "misbehave") {
        tools.push(ToolInfo {
            id: "marks".into(),
            name: "Mark Test".into(),
            group: ToolGroup::Other,
            icon: None,
            hint: None,
            // Box Select's.
            shortcut: Some("Q".into()),
            selects: false,
            keys: Vec::new(),
        });
    }
    for tool in &mut tools {
        tool.keys = keys(&tool.id);
    }
    tools
}

pub(crate) fn input(tool: String, pointer: Pointer, _doc: &Document) -> Result<Response, String> {
    match tool.as_str() {
        "erase" => Ok(erase(&pointer)),
        "band" => Ok(band(&pointer)),
        "tape" => tape(pointer),
        box_select::ID => box_select::input(pointer),
        "marks" => marks(&pointer),
        _ => Err(format!("no tool {tool}")),
    }
}

pub(crate) fn hits(tool: String, hits: Vec<u32>, _doc: &Document) -> Result<Vec<Action>, String> {
    // GPU work, done after the hits' edits.
    if tool == "marks" && cfg!(feature = "misbehave") {
        // Not in `hits`: there's no pointer to pick under.
        let refused = pick_surface((0.0, 0.0), 0).err().unwrap_or_default();
        return Ok(vec![
            Action::SetSplatColors(None),
            crate::menu::select_above(0.5, "Select Brighter than Grey"),
            Action::Status(format!("{} hits ({refused})", hits.len())),
        ]);
    }
    if tool != "erase" || hits.is_empty() {
        return Ok(Vec::new());
    }
    let hide = BRUSH.lock().unwrap().hide;
    let (change, done) = match hide {
        true => (StateChange::Hide, "hidden"),
        false => (StateChange::Delete, "erased"),
    };
    change_states(&hits, change, "Erase")?;
    let n = thousands(hits.len() as u32);
    Ok(vec![Action::Status(format!("{n} splats {done}"))])
}

pub(crate) fn deactivate(tool: String) {
    match tool.as_str() {
        "erase" => BRUSH.lock().unwrap().last = None,
        "band" => *BAND.lock().unwrap() = None,
        "tape" => {
            let mut tape = TAPE.lock().unwrap();
            tape.ends.clear();
            tape.hover = None;
        }
        box_select::ID => box_select::deactivate(),
        _ => {}
    }
}

pub(crate) fn options(tool: String) -> Vec<Widget> {
    if tool == box_select::ID {
        return box_select::options();
    }
    if tool != "erase" {
        return Vec::new();
    }
    let brush = BRUSH.lock().unwrap();
    vec![
        widget(
            "size",
            "Size",
            WidgetKind::Slider(Slider {
                value: brush.size,
                min: 2.0,
                max: 200.0,
                logarithmic: true,
            }),
        ),
        widget("hide", "Hide instead", WidgetKind::Checkbox(brush.hide)),
    ]
}

pub(crate) fn set_option(tool: String, event: Event) {
    if tool == box_select::ID {
        return box_select::set_option(event);
    }
    let mut brush = BRUSH.lock().unwrap();
    match (tool.as_str(), event.id.as_str(), event.value) {
        ("erase", "size", Value::Number(size)) => brush.size = size.clamp(2.0, 200.0),
        ("erase", "hide", Value::Toggled(on)) => brush.hide = on,
        _ => {}
    }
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

/// The keys of its own tool `tool` hears.
fn keys(tool: &str) -> Vec<String> {
    let keys: &[&str] = match tool {
        "erase" => &["[", "]"],
        "tape" => &["enter"],
        box_select::ID => &[
            "enter",
            "c",
            "delete",
            "arrow-left",
            "arrow-right",
            "arrow-up",
            "arrow-down",
        ],
        // For the host's tests: one of the app's keys, one of its
        // shortcut letters, and keys a tool can't have.
        "marks" if cfg!(feature = "misbehave") => &["delete", "H", "escape", "d", "f5"],
        _ => &[],
    };
    keys.iter().map(|&k| k.into()).collect()
}

pub(crate) fn key(tool: String, event: KeyEvent, doc: &Document) -> Result<Response, String> {
    match tool.as_str() {
        "erase" => Ok(erase_key(&event)),
        "tape" => tape_key(&event),
        box_select::ID => box_select::key(event, doc),
        "marks" => marks_key(&event),
        _ => Err(format!("no tool {tool}")),
    }
}

pub(crate) fn picked(tool: String, pick: SurfacePick, _doc: &Document) -> Result<Response, String> {
    if tool == box_select::ID {
        return box_select::picked(pick);
    }
    if tool != "tape" {
        return Err(format!("no picks for {tool}"));
    }
    let mut tape = TAPE.lock().unwrap();
    let mut actions = Vec::new();
    match (pick.tag, pick.point) {
        (HOVER, point) => tape.hover = point,
        (CLICK, Some(point)) => {
            // A third click starts again.
            if tape.ends.len() == 2 {
                tape.ends.clear();
            }
            tape.ends.push(point);
            if let [a, b] = tape.ends[..] {
                let d = distance(a, b);
                actions.push(Action::Status(format!("Distance: {d:.3}")));
            }
        }
        (CLICK, None) => actions.push(Action::Status("Nothing solid there".into())),
        (tag, _) => return Err(format!("no pick tagged {tag}")),
    }
    Ok(Response {
        actions,
        stroke: None,
        marks: tape_marks(&tape),
    })
}

/// The tools whose role on the app's rail isn't their group's: the eraser
/// is for cleaning up, though it paints, and the tape for measuring.
pub(crate) fn roles() -> Vec<(String, Role)> {
    vec![
        ("erase".into(), Role::CleanUp),
        ("tape".into(), Role::Measure),
    ]
}

/// Tool `tool`'s marks, asked for outside its calls: Box Select 3D's,
/// whose count is heard in `answered`; the others keep theirs.
pub(crate) fn tool_marks(tool: String, camera: Camera) -> Result<Option<Vec<Mark>>, String> {
    Ok(match tool.as_str() {
        box_select::ID => box_select::marks(camera),
        _ => None,
    })
}

pub(crate) fn gizmo_moved(
    tool: String,
    transform: GizmoTransform,
    done: bool,
    _doc: &Document,
) -> Result<Response, String> {
    match tool.as_str() {
        box_select::ID => Ok(box_select::gizmo_moved(transform, done)),
        "marks" => marks_gizmo(done),
        _ => Err(format!("no gizmo for {tool}")),
    }
}

/// A line in the scene, `width` points wide.
pub(crate) fn scene_line(a: Point, b: Point, width: f32, color: Rgba) -> Mark {
    Mark::SceneLine(Line { a, b, width, color })
}

/// A dot in the scene, `radius` points across.
pub(crate) fn scene_marker(center: Point, radius: f32, color: Rgba) -> Mark {
    Mark::SceneMarker(Marker {
        center,
        radius,
        color,
    })
}

/// A circle in pixels, outlined.
fn circle(center: (f32, f32), radius: f32) -> Mark {
    Mark::Circle(Circle {
        center,
        radius,
        line_width: 1.5,
        color: YELLOW,
        fill: None,
    })
}

/// A capsule step of a stroke whose hits come back to `hits`.
fn brush_step(a: (f32, f32), b: (f32, f32), radius: f32, begin: bool, finish: bool) -> Stroke {
    Stroke {
        shape: ScreenShape::Capsule((a, b, radius)),
        mode: SelectionMode::Set,
        begin,
        finish,
        purpose: StrokeUse::Tool,
    }
}

/// The Erase Brush: a circle follows the pointer, and a drag sends a
/// capsule from the last position to this one at every move.
fn erase(pointer: &Pointer) -> Response {
    let mut brush = BRUSH.lock().unwrap();
    let at = pointer.position;
    let radius = brush.size as f32 * pointer.camera.pixels_per_point;
    if pointer.kind == PointerKind::Press {
        // What the stroke hits shows red until it's let go, and erased.
        let red = HitPaint {
            color: Some((1.0, 0.15, 0.1)),
            tint: false,
            strength: 0.8,
            flatten: 1.0,
            opacity: None,
            only_selected: false,
        };
        if let Err(e) = preview_hits(red) {
            log(&format!("no preview: {e}"));
        }
    }
    let stroke = match pointer.kind {
        PointerKind::Press => Some(brush_step(at, at, radius, true, false)),
        PointerKind::Drag => brush
            .last
            .map(|last| brush_step(last, at, radius, false, false)),
        PointerKind::Release => brush
            .last
            .map(|last| brush_step(last, at, radius, false, true)),
        PointerKind::Hover | PointerKind::Leave => None,
    };
    brush.last = match pointer.kind {
        PointerKind::Press | PointerKind::Drag => Some(at),
        _ => None,
    };
    let marks = match pointer.kind {
        PointerKind::Leave => Vec::new(),
        _ => vec![circle(at, radius)],
    };
    Response {
        actions: Vec::new(),
        stroke,
        marks,
    }
}

/// The Erase Brush's keys: [ and ] shrink and grow it, as they do the
/// app's brushes, and its circle shows the new size at once.
fn erase_key(event: &KeyEvent) -> Response {
    let mut brush = BRUSH.lock().unwrap();
    match (event.pressed, event.key.as_str()) {
        (true, "[") => brush.size = (brush.size / 1.25).max(2.0),
        (true, "]") => brush.size = (brush.size * 1.25).min(200.0),
        _ => {}
    }
    let radius = brush.size as f32 * event.camera.pixels_per_point;
    Response {
        actions: Vec::new(),
        stroke: None,
        marks: event
            .position
            .map(|at| circle(at, radius))
            .into_iter()
            .collect(),
    }
}

/// Band Select: a box across the whole view, from where the drag started
/// to the pointer, selected again at every move as the app's Box Select
/// does.
fn band(pointer: &Pointer) -> Response {
    let mut band = BAND.lock().unwrap();
    let (x, y) = pointer.position;
    let width = pointer.camera.size.0;
    let line = |y: f32| {
        Mark::Path(Path {
            points: vec![(0.0, y), (width, y)],
            closed: false,
            line_width: 1.0,
            color: YELLOW,
            fill: None,
        })
    };
    if pointer.kind == PointerKind::Press {
        *band = Some((y, pointer.mode));
    }
    let Some((top, mode)) = *band else {
        let marks = match pointer.kind {
            PointerKind::Leave => Vec::new(),
            _ => vec![line(y)],
        };
        return Response {
            actions: Vec::new(),
            stroke: None,
            marks,
        };
    };
    let finish = pointer.kind == PointerKind::Release;
    if finish || pointer.kind == PointerKind::Leave {
        *band = None;
    }
    let corners = [(0.0, top), (width, top), (width, y), (0.0, y)];
    let mut marks = vec![Mark::Path(Path {
        points: corners.to_vec(),
        closed: true,
        line_width: 1.0,
        color: YELLOW,
        fill: Some((1.0, 0.8, 0.1, 0.08)),
    })];
    let badge = match mode {
        SelectionMode::Set => None,
        SelectionMode::Add => Some("Add"),
        SelectionMode::Subtract => Some("Subtract"),
        SelectionMode::Intersect => Some("Intersect"),
    };
    if let Some(badge) = badge {
        marks.push(Mark::Text(((x + 12.0, y + 12.0), badge.into(), YELLOW)));
    }
    Response {
        actions: Vec::new(),
        // Nothing for a press: a band of no height.
        stroke: (pointer.kind != PointerKind::Press).then_some(Stroke {
            shape: ScreenShape::Rect(((0.0, top), (width, y))),
            mode,
            begin: true,
            finish,
            purpose: StrokeUse::Select,
        }),
        marks,
    }
}

/// The Tape Measure: the surface under the pointer is picked at every
/// move (the app answers for where it is now, a frame or more later), and
/// at a press; `picked` gets the answers.
fn tape(pointer: Pointer) -> Result<Response, String> {
    let mut tape = TAPE.lock().unwrap();
    match pointer.kind {
        PointerKind::Hover | PointerKind::Drag => pick_surface(pointer.position, HOVER)?,
        PointerKind::Press => pick_surface(pointer.position, CLICK)?,
        PointerKind::Release => {}
        PointerKind::Leave => tape.hover = None,
    }
    tape.camera = Some(pointer.camera);
    Ok(Response {
        actions: Vec::new(),
        stroke: None,
        marks: tape_marks(&tape),
    })
}

/// Enter keeps the tape in the scene, as the app's Measure tool keeps
/// what it measured: listed under Measurements and saved with the project.
fn tape_key(event: &KeyEvent) -> Result<Response, String> {
    let tape = TAPE.lock().unwrap();
    let mut actions = Vec::new();
    if event.pressed && !event.repeat {
        let [a, b] = tape.ends[..] else {
            return Err("click two points to measure first".into());
        };
        let tape = Measurement {
            name: format!("Tape {:.3}", distance(a, b)),
            visible: true,
            kind: "distance".into(),
            points: vec![a, b],
        };
        add_measurement(&tape, "Keep Measurement")?;
        actions.push(Action::Status("Kept under Measurements".into()));
    }
    Ok(Response {
        actions,
        stroke: None,
        marks: tape_marks(&tape),
    })
}

/// The ends as dots, the tape between them with its length, and the
/// surface under the pointer (a tape to it from a lone first end).
fn tape_marks(tape: &Tape) -> Vec<Mark> {
    let mut marks: Vec<Mark> = tape
        .ends
        .iter()
        .map(|&p| scene_marker(p, 5.0, YELLOW))
        .collect();
    let faint = (1.0, 0.8, 0.1, 0.6);
    let line = match (&tape.ends[..], tape.hover) {
        (&[a, b], _) => Some((a, b, 2.0, YELLOW)),
        (&[a], Some(b)) => Some((a, b, 1.0, faint)),
        _ => None,
    };
    if let Some((a, b, width, color)) = line {
        marks.push(scene_line(a, b, width, color));
        let middle = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0, (a.2 + b.2) / 2.0);
        if let Some((x, y)) = tape.camera.as_ref().and_then(|c| to_pixel(c, middle)) {
            let label = format!("{:.3}", distance(a, b));
            marks.push(Mark::Text(((x + 8.0, y + 8.0), label, color)));
        }
    }
    if let Some(p) = tape.hover {
        marks.push(scene_marker(p, 3.0, (1.0, 1.0, 1.0, 0.8)));
    }
    marks
}

pub(crate) fn distance(a: Point, b: Point) -> f32 {
    let d = (a.0 - b.0, a.1 - b.1, a.2 - b.2);
    (d.0 * d.0 + d.1 * d.1 + d.2 * d.2).sqrt()
}

/// Where `camera` sees point `p`, in viewport pixels; `None` behind it.
pub(crate) fn to_pixel(camera: &Camera, (x, y, z): Point) -> Option<(f32, f32)> {
    // Column by column: element (row, col) is at `col * 4 + row`.
    let times = |m: &[f32], v: [f32; 4]| -> [f32; 4] {
        std::array::from_fn(|row| (0..4).map(|col| m[col * 4 + row] * v[col]).sum())
    };
    let clip = times(&camera.proj, times(&camera.view, [x, y, z, 1.0]));
    if clip[3] <= 0.0 {
        return None;
    }
    let (w, h) = camera.size;
    let ndc = (clip[0] / clip[3], clip[1] / clip[3]);
    Some(((ndc.0 + 1.0) / 2.0 * w, (1.0 - ndc.1) / 2.0 * h))
}

/// For the host's tests: says which key went down or up, and deletes
/// splat 2 on Delete.
fn marks_key(event: &KeyEvent) -> Result<Response, String> {
    if event.key == "delete" && event.pressed {
        change_states(&[2], StateChange::Delete, "Delete")?;
    }
    let way = if event.pressed { "down" } else { "up" };
    Ok(Response {
        actions: vec![Action::Status(format!("{} {way}", event.key))],
        stroke: None,
        marks: Vec::new(),
    })
}

/// The Mark Test's gizmo: at the origin, unturned, unscaled.
const UNMOVED: GizmoTransform = GizmoTransform {
    translation: (0.0, 0.0, 0.0),
    rotation: (1.0, 0.0, 0.0, 0.0),
    scale: (1.0, 1.0, 1.0),
};

/// For the host's tests: a press draws one mark of each kind and shows a
/// gizmo at the origin; a drag asks to delete splat 1 but answers with a
/// mark that isn't a number, so nothing it asked for may be done; a
/// release fails. A hover asks for gizmos that can't be shown.
fn marks(pointer: &Pointer) -> Result<Response, String> {
    if pointer.kind == PointerKind::Press {
        show_gizmo(Gizmo {
            transform: UNMOVED,
            modes: GizmoModes::TRANSLATE,
            orientation: GizmoOrientation::Global,
        })?;
    }
    let marks = match pointer.kind {
        PointerKind::Press => vec![
            Mark::Path(Path {
                points: vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)],
                closed: true,
                line_width: 1.0,
                color: YELLOW,
                fill: Some(YELLOW),
            }),
            circle(pointer.position, 5.0),
            Mark::Text(((20.0, 20.0), "text".into(), YELLOW)),
            scene_line((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), 2.0, YELLOW),
            scene_marker((0.0, 1.0, 0.0), 4.0, YELLOW),
        ],
        PointerKind::Drag => {
            change_states(&[1], StateChange::Delete, "Delete")?;
            vec![circle((f32::NAN, 0.0), 5.0)]
        }
        PointerKind::Release => return Err("released".into()),
        PointerKind::Hover | PointerKind::Leave => Vec::new(),
    };
    // A paint that isn't a number is refused, and the call carries on.
    let bad = HitPaint {
        color: None,
        tint: false,
        strength: f32::NAN,
        flatten: 0.0,
        opacity: None,
        only_selected: false,
    };
    let mut refused = vec![preview_hits(bad).err().unwrap_or_default()];
    // So are gizmos that can't be shown, each with its reason.
    if pointer.kind == PointerKind::Hover {
        let bad = [
            (
                GizmoTransform {
                    translation: (f32::NAN, 0.0, 0.0),
                    ..UNMOVED
                },
                GizmoModes::TRANSLATE,
            ),
            (
                GizmoTransform {
                    rotation: (0.0, 0.0, 0.0, 0.0),
                    ..UNMOVED
                },
                GizmoModes::ROTATE,
            ),
            (
                GizmoTransform {
                    scale: (1.0, 0.0, 1.0),
                    ..UNMOVED
                },
                GizmoModes::SCALE,
            ),
            (UNMOVED, GizmoModes::empty()),
        ];
        for (transform, modes) in bad {
            let gizmo = Gizmo {
                transform,
                modes,
                orientation: GizmoOrientation::Global,
            };
            refused.push(show_gizmo(gizmo).err().unwrap_or_default());
        }
    }
    Ok(Response {
        actions: vec![Action::Status(format!(
            "{:?}; {}",
            pointer.kind,
            refused.join("; ")
        ))],
        stroke: None,
        marks,
    })
}

/// For the host's tests: the Mark Test's gizmo can't be shown again or
/// hidden while it's dragged, which it says; once let go it hides it.
fn marks_gizmo(done: bool) -> Result<Response, String> {
    let status = if done {
        hide_gizmo()?;
        "let go".to_owned()
    } else {
        let gizmo = Gizmo {
            transform: UNMOVED,
            modes: GizmoModes::ROTATE,
            orientation: GizmoOrientation::Local,
        };
        let shown = show_gizmo(gizmo).err().unwrap_or_default();
        let hidden = hide_gizmo().err().unwrap_or_default();
        format!("dragged; {shown}; {hidden}")
    };
    Ok(Response {
        actions: vec![Action::Status(status)],
        stroke: None,
        marks: Vec::new(),
    })
}
