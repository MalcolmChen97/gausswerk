//! Box Select 3D: a box in the scene, placed by a click on the surface
//! (`pick-surface`) and moved, turned and sized with a gizmo the app draws
//! and drags (`show-gizmo`, its drags coming to `gizmo-moved`). Enter
//! selects the splats inside it, with a GPU filter that has the box as its
//! parameters; C counts them with the same filter (`ask-hits`), its
//! answer coming to `answered` and shown by the box (`tool-marks`); the
//! arrow keys nudge what's selected along the box's own axes, the box with
//! it (`move-selection`, with Shift what's near it too, less the farther it
//! is); Delete takes the box away.

use std::sync::Mutex;

use crate::exports::gausswerk::plugin::panels::{Choice, Event, Value, Widget, WidgetKind};
use crate::exports::gausswerk::plugin::tools::KeyEvent;
use crate::exports::gausswerk::plugin::tools::SurfacePick;
use crate::exports::gausswerk::plugin::tools::{
    Camera, Mark, Pointer, PointerKind, Response, ToolGroup, ToolInfo,
};
use crate::gausswerk::plugin::editing::move_selection;
use crate::gausswerk::plugin::host::Document;
use crate::gausswerk::plugin::requests::ask_hits;
use crate::gausswerk::plugin::tool_control::{
    Gizmo, GizmoModes, GizmoOrientation, GizmoTransform, hide_gizmo, pick_surface, show_gizmo,
};
use crate::gausswerk::plugin::types::{Action, SelectionMode, Shader};
use crate::tools::{scene_line, to_pixel};
use crate::{read_hits, thousands, widget};

pub const ID: &str = "box";

const YELLOW: (f32, f32, f32, f32) = (1.0, 0.8, 0.1, 1.0);

/// The pick tag of a click.
const PLACE: u32 = 0;

/// The gizmo modes the options offer, by their names.
const MODES: [(&str, GizmoModes); 3] = [
    ("Move", GizmoModes::TRANSLATE),
    ("Rotate", GizmoModes::ROTATE),
    ("Scale", GizmoModes::SCALE),
];

/// Keeps the splats whose centers are inside the box: `param(0..3)` are
/// the rows of the matrix from the scene to the box's own space, where it
/// is the cube from -1 to 1.
const INSIDE: &str = "
fn keep(i: u32) -> bool {
    let p = vec4<f32>(splat_position(i), 1.0);
    let q = vec3<f32>(dot(param(0u), p), dot(param(1u), p), dot(param(2u), p));
    return all(abs(q) <= vec3<f32>(1.0));
}
";

struct BoxTool {
    /// Where the box is: the cube from -1 to 1, scaled (half its size),
    /// turned and moved by this. None before the first click.
    placed: Option<GizmoTransform>,
    /// Into `MODES`.
    mode: u32,
    /// The mode changed since the gizmo was shown: `set-option` can't show
    /// it, so the next call does.
    stale: bool,
    /// How the scene was seen at the last pointer event, to size a new
    /// box.
    camera: Option<Camera>,
    /// The id of the count asked for last, until it's answered.
    counting: Option<u64>,
    /// What the last count found, shown by the box until it moves: drawn
    /// once it's answered, by `marks`, as no call of the tool's comes then.
    count: Option<String>,
}

static BOX: Mutex<BoxTool> = Mutex::new(BoxTool {
    placed: None,
    mode: 0,
    stale: false,
    camera: None,
    counting: None,
    count: None,
});

pub fn info() -> ToolInfo {
    ToolInfo {
        id: ID.into(),
        name: "Box Select 3D".into(),
        group: ToolGroup::Select,
        icon: Some("cube".into()),
        hint: Some(
            "Click the surface to place a box, drag its gizmo to move, turn or size it · \
             Enter: select what's inside · C: count it · Arrows: nudge the selection \
             (Shift: and what's near it) · Delete: remove it"
                .into(),
        ),
        shortcut: None,
        selects: true,
        // The tools module fills them in.
        keys: Vec::new(),
    }
}

/// A press asks for the surface under it, which the box goes to.
pub fn input(pointer: Pointer) -> Result<Response, String> {
    let mut tool = BOX.lock().unwrap();
    if pointer.kind == PointerKind::Press {
        pick_surface(pointer.position, PLACE)?;
    }
    tool.camera = Some(pointer.camera);
    tool.show_again()?;
    Ok(tool.response(Vec::new()))
}

/// Enter selects what the box holds, in the shared selection mode (Shift
/// adds; Ctrl+Enter stays the app's); Delete takes the box and its gizmo
/// away.
pub fn key(event: KeyEvent, doc: &Document) -> Result<Response, String> {
    let mut tool = BOX.lock().unwrap();
    let mut actions = Vec::new();
    match (event.pressed, event.key.as_str(), tool.placed) {
        (true, arrow, Some(placed)) if arrow.starts_with("arrow-") => {
            if doc.selected_count() == 0 {
                // `move-selection` would move the whole active layer.
                actions.push(Action::Status("Select something to nudge first".into()));
            } else {
                tool.nudge(&placed, arrow, event.modifiers.shift)?;
            }
        }
        (true, "enter", Some(placed)) => actions.push(select_inside(&placed, event.mode)),
        (true, "c", Some(placed)) => {
            tool.counting = Some(ask_hits(&inside(&placed))?);
            actions.push(Action::Status("Counting...".into()));
        }
        (true, "enter" | "c", None) => actions.push(Action::Status("Place a box first".into())),
        (true, "delete", Some(_)) => {
            tool.placed = None;
            tool.count = None;
            hide_gizmo()?;
        }
        _ => tool.show_again()?,
    }
    Ok(tool.response(actions))
}

/// The box goes where the user clicked, keeping its turn and size.
pub fn picked(pick: SurfacePick) -> Result<Response, String> {
    let mut tool = BOX.lock().unwrap();
    let Some(point) = pick.point else {
        let nothing = Action::Status("Nothing solid there".into());
        return Ok(tool.response(vec![nothing]));
    };
    let placed = match tool.placed {
        Some(placed) => GizmoTransform {
            translation: point,
            ..placed
        },
        None => {
            // A tenth of the distance from the camera across.
            let half = tool.camera.as_ref().map_or(0.5, |c| {
                let eye = eye(c);
                crate::tools::distance(eye, point) * 0.05
            });
            GizmoTransform {
                translation: point,
                rotation: (1.0, 0.0, 0.0, 0.0),
                scale: (half, half, half),
            }
        }
    };
    tool.placed = Some(placed);
    tool.count = None;
    tool.show()?;
    Ok(tool.response(Vec::new()))
}

pub fn deactivate() {
    let mut tool = BOX.lock().unwrap();
    tool.placed = None;
    tool.camera = None;
    tool.count = None;
}

pub fn options() -> Vec<Widget> {
    let tool = BOX.lock().unwrap();
    let options = MODES.iter().map(|(name, _)| name.to_string()).collect();
    vec![widget(
        "mode",
        "Gizmo",
        WidgetKind::Choice(Choice {
            options,
            selected: tool.mode,
        }),
    )]
}

pub fn set_option(event: Event) {
    let mut tool = BOX.lock().unwrap();
    if let ("mode", Value::Picked(mode)) = (event.id.as_str(), event.value) {
        tool.mode = mode.min(MODES.len() as u32 - 1);
        tool.stale = true;
    }
}

/// The box follows the gizmo; once let go, the status bar says where it
/// is. (Nothing to undo: the box is the tool's, not the document's.)
pub fn gizmo_moved(transform: GizmoTransform, done: bool) -> Response {
    let mut tool = BOX.lock().unwrap();
    tool.placed = Some(transform);
    tool.count = None;
    let mut actions = Vec::new();
    if done {
        let (x, y, z) = transform.translation;
        let (sx, sy, sz) = transform.scale;
        let size = (2.0 * sx.abs(), 2.0 * sy.abs(), 2.0 * sz.abs());
        actions.push(Action::Status(format!(
            "Box at ({x:.2}, {y:.2}, {z:.2}), {:.2} × {:.2} × {:.2}",
            size.0, size.1, size.2
        )));
    }
    tool.response(actions)
}

impl BoxTool {
    /// Moves what's selected a tenth of the box's width along its x axis
    /// (`arrow-left`, `arrow-right`) or y axis (`arrow-down`, `arrow-up`),
    /// with `soft` what's within its half width too, and the box with it.
    fn nudge(&mut self, placed: &GizmoTransform, arrow: &str, soft: bool) -> Result<(), String> {
        let (axis, sign) = match arrow {
            "arrow-left" => (0, -1.0),
            "arrow-right" => (0, 1.0),
            "arrow-down" => (1, -1.0),
            _ => (1, 1.0),
        };
        let (sx, sy, _) = placed.scale;
        let half = [sx, sy][axis].abs();
        let mut along = [0.0; 3];
        along[axis] = sign * half * 0.2;
        let (dx, dy, dz) = rotate(placed.rotation, along);
        // A move: the identity, with the translation in the last column.
        let mut delta = [0.0f32; 16];
        for i in [0, 5, 10, 15] {
            delta[i] = 1.0;
        }
        delta[12..15].copy_from_slice(&[dx, dy, dz]);
        let label = if soft { "Nudge Softly" } else { "Nudge" };
        move_selection(&delta, soft.then_some(half), label)?;
        let (x, y, z) = placed.translation;
        self.placed = Some(GizmoTransform {
            translation: (x + dx, y + dy, z + dz),
            ..*placed
        });
        self.count = None;
        self.show()
    }

    /// Shows the gizmo on the box, in the mode picked.
    fn show(&mut self) -> Result<(), String> {
        let Some(transform) = self.placed else {
            return Ok(());
        };
        self.stale = false;
        show_gizmo(Gizmo {
            transform,
            modes: MODES[self.mode as usize].1,
            orientation: GizmoOrientation::Local,
        })
    }

    /// Shows the gizmo again if the mode changed since.
    fn show_again(&mut self) -> Result<(), String> {
        if self.stale { self.show() } else { Ok(()) }
    }

    /// `actions`, and the box's marks.
    fn response(&self, actions: Vec<Action>) -> Response {
        Response {
            actions,
            stroke: None,
            marks: self.marks(),
        }
    }

    /// The box's edges, and the last count by its middle.
    fn marks(&self) -> Vec<Mark> {
        let Some(placed) = &self.placed else {
            return Vec::new();
        };
        let corner = |p| apply(placed, p);
        let edges = crate::box_edges([-1.0; 3], [1.0; 3])
            .map(|(a, b)| scene_line(corner(a), corner(b), 1.5, YELLOW));
        let mut marks: Vec<Mark> = edges.collect();
        let middle = (self.camera.as_ref()).and_then(|c| to_pixel(c, placed.translation));
        if let (Some(count), Some((x, y))) = (&self.count, middle) {
            marks.push(Mark::Text(((x + 8.0, y + 8.0), count.clone(), YELLOW)));
        }
        marks
    }
}

/// The box's marks, as `camera` sees it: asked for after `answered`, so
/// a count shows as soon as it's heard.
pub fn marks(camera: Camera) -> Option<Vec<Mark>> {
    let mut tool = BOX.lock().unwrap();
    tool.camera = Some(camera);
    Some(tool.marks())
}

/// Where `transform` takes point `p`: scaled, turned, then moved.
fn apply(transform: &GizmoTransform, (px, py, pz): (f32, f32, f32)) -> (f32, f32, f32) {
    let (sx, sy, sz) = transform.scale;
    let (x, y, z) = rotate(transform.rotation, [px * sx, py * sy, pz * sz]);
    let (tx, ty, tz) = transform.translation;
    (x + tx, y + ty, z + tz)
}

/// `v` turned by unit quaternion `q` (w, x, y, z).
fn rotate((w, x, y, z): (f32, f32, f32, f32), v: [f32; 3]) -> (f32, f32, f32) {
    // v + 2w (q × v) + 2 q × (q × v), with q the quaternion's x, y, z.
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let q = [x, y, z];
    let t = cross(q, v).map(|c| 2.0 * c);
    let u = cross(q, t);
    (
        v[0] + w * t[0] + u[0],
        v[1] + w * t[1] + u[1],
        v[2] + w * t[2] + u[2],
    )
}

/// The count of splats in the box, if `id` is the one asked for last.
/// Answered whether the tool is still active or not.
pub fn answered(id: u64) -> Option<Result<Vec<Action>, String>> {
    let mut tool = BOX.lock().unwrap();
    if tool.counting != Some(id) {
        return None;
    }
    tool.counting = None;
    Some(read_hits(id).map(|hits| {
        let n = thousands(hits.len() as u32);
        tool.count = Some(format!("{n} splats"));
        vec![Action::Status(format!("{n} splats in the box"))]
    }))
}

/// Selects the splats inside the box, on the GPU.
fn select_inside(placed: &GizmoTransform, mode: SelectionMode) -> Action {
    Action::SelectByFilter((inside(placed), mode, "Box Select 3D".into()))
}

/// The filter that keeps the splats inside the box.
fn inside(placed: &GizmoTransform) -> Shader {
    // The box's axes in the scene; its inverse turns back along them and
    // divides by its scale: row k is axis k / scale k, and the move.
    let (tx, ty, tz) = placed.translation;
    let (sx, sy, sz) = placed.scale;
    let rows = [
        ([1.0, 0.0, 0.0], sx),
        ([0.0, 1.0, 0.0], sy),
        ([0.0, 0.0, 1.0], sz),
    ];
    let params = rows
        .into_iter()
        .map(|(e, s)| {
            let (ax, ay, az) = rotate(placed.rotation, e);
            let (ax, ay, az) = (ax / s, ay / s, az / s);
            (ax, ay, az, -(ax * tx + ay * ty + az * tz))
        })
        .collect();
    Shader {
        source: INSIDE.into(),
        params,
    }
}

/// Where the camera is: the view matrix (world to view, column by
/// column) undone at its origin.
fn eye(camera: &Camera) -> (f32, f32, f32) {
    let m = &camera.view;
    // The view's rotation is orthonormal, so its inverse is its transpose:
    // eye = -Rᵀ t, with column `c` of R at `m[c * 4..c * 4 + 3]`.
    let t = [m[12], m[13], m[14]];
    let along = |c: usize| -(m[c * 4] * t[0] + m[c * 4 + 1] * t[1] + m[c * 4 + 2] * t[2]);
    (along(0), along(1), along(2))
}
