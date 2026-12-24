//! Box Select 3D: a box in the scene, placed by a click on the surface
//! (`pick-surface`) and moved, turned and sized with a gizmo the app draws
//! and drags (`show-gizmo`, its drags coming to `gizmo-moved`). Enter
//! selects the splats inside it, with a GPU filter that has the box as its
//! parameters; C counts them with the same filter (`ask-hits`), its
//! answer coming to `answered` and shown by the box (the app asks for the
//! tool's `marks` again after it); the arrow keys nudge what's selected
//! along the box's own axes, the box with it (`move-selection`, with Shift
//! what's near it too, less the farther it is); Delete takes the box away.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::move_selection;
use crate::gausswerk::plugin::requests::ask_hits;
use crate::gausswerk::plugin::tool_control::{
    GizmoDrag, GizmoTransform, SurfacePick, hide_gizmo, pick_surface, redraw, show_gizmo,
};
use crate::tools::scene_line;
use crate::{read_hits, thousands};

pub const ID: &str = "box";

/// The pick tag of a click.
const PLACE: u32 = 0;

/// The gizmo's handles the options offer: what they're called, their icons,
/// and their names in `gizmo.set-handles`.
const MODES: [(&str, &str, &str); 3] = [
    (
        "Move",
        "arrows-out-cardinal",
        names::gizmo_handle::TRANSLATE,
    ),
    ("Rotate", "arrows-clockwise", names::gizmo_handle::ROTATE),
    ("Scale", "resize", names::gizmo_handle::SCALE),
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
    /// Where the camera was at the last pointer event, to size a new box.
    eye: Option<Point>,
    /// The id of the count asked for last, until it's answered.
    counting: Option<u64>,
    /// What the last count found, shown by the box until it moves.
    count: Option<String>,
}

static BOX: Mutex<BoxTool> = Mutex::new(BoxTool {
    placed: None,
    mode: 0,
    eye: None,
    counting: None,
    count: None,
});

pub fn register(app: &Registrar) -> Result<(), String> {
    let tool = app.add_tool(ID, "Box Select 3D")?;
    tool.set_role(names::role::SELECT)?;
    tool.set_icon(names::icon::CUBE)?;
    tool.set_instructions(
        "Click the surface: place a box · Drag the gizmo: move, turn or size it · Ctrl: in steps",
    );
    // What's in the box goes by neither the view nor the splats' sizes, so
    // the other selection options stay out.
    tool.set_shared_options(&[
        names::shared_option::SELECTION_MODE.into(),
        names::shared_option::ORIENTATION.into(),
    ])?;
    // Band Select has it too: B goes from one to the other.
    tool.set_shortcut("b")?;
    tool.add_key(names::key::ENTER, "select what's inside")?;
    tool.add_key(names::key::C, "count it")?;
    tool.add_key(names::key::DELETE, "remove it")?;
    tool.add_key(
        names::key::ARROW_LEFT,
        "nudge the selection (Shift: and what's near it)",
    )?;
    for arrow in [
        names::key::ARROW_RIGHT,
        names::key::ARROW_UP,
        names::key::ARROW_DOWN,
    ] {
        tool.add_key(arrow, "")?;
    }
    Ok(())
}

/// A press asks for the surface under it, which the box goes to. Enter
/// selects what the box holds, in the shared selection mode (Shift adds);
/// Delete takes the box and its gizmo away.
pub fn input(input: &InputEvent, doc: &Document) -> Result<(), String> {
    let mut tool = BOX.lock().unwrap();
    tool.eye = Some(eye(&input.camera()));
    match (input.kind(), input.position(), input.key()) {
        (InputKind::Press, Some(at), _) => pick_surface(at, PLACE),
        (InputKind::KeyDown, _, Some(key)) => tool.key(&key, input, doc),
        _ => Ok(()),
    }
}

impl BoxTool {
    fn key(&mut self, key: &str, input: &InputEvent, doc: &Document) -> Result<(), String> {
        let Some(placed) = self.placed else {
            return match key {
                "enter" | "c" => app_control::status("Place a box first"),
                _ => Ok(()),
            };
        };
        match key {
            arrow if arrow.starts_with("arrow-") => {
                if doc.selected_count() == 0 {
                    // `move-selection` would move the whole active layer.
                    return app_control::status("Select something to nudge first");
                }
                self.nudge(&placed, arrow, input.shift())
            }
            "enter" => select_inside(&placed, input.mode()),
            "c" => {
                self.counting = Some(ask_hits(&inside(&placed)?)?);
                app_control::status("Counting...")
            }
            "delete" => {
                self.placed = None;
                self.count = None;
                hide_gizmo()?;
                redraw()
            }
            _ => Ok(()),
        }
    }
}

/// The box goes where the user clicked, keeping its turn and size.
pub fn picked(pick: &SurfacePick) -> Result<(), String> {
    let mut tool = BOX.lock().unwrap();
    let Some(point) = pick.point() else {
        return app_control::status("Nothing solid there");
    };
    let placed = match tool.placed {
        Some(placed) => GizmoTransform {
            translation: point,
            ..placed
        },
        None => {
            // A tenth of the distance from the camera across.
            let half = tool
                .eye
                .map_or(0.5, |eye| crate::tools::distance(eye, point) * 0.05);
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
    redraw()
}

pub fn deactivate() {
    let mut tool = BOX.lock().unwrap();
    tool.placed = None;
    tool.eye = None;
    tool.count = None;
}

pub fn options(ui: &Ui) -> Result<(), String> {
    let tool = BOX.lock().unwrap();
    let mode = ui.choice(
        "mode",
        "Gizmo",
        &MODES.map(|(name, ..)| name.to_owned()),
        tool.mode,
    );
    mode.set_option_icons(&MODES.map(|(_, icon, _)| icon.to_owned()))
}

/// Another mode shows the gizmo again, with its handles.
pub fn set_option(event: &Event) -> Result<(), String> {
    let mut tool = BOX.lock().unwrap();
    match (event.id().as_str(), event.picked()) {
        ("mode", Some(mode)) => {
            tool.mode = mode.min(MODES.len() as u32 - 1);
            tool.show()
        }
        (id, _) => Err(format!("no option {id}")),
    }
}

/// The box follows the gizmo; once let go, a passing message says what the
/// drag did and where the box is. (Nothing to undo: the box is the tool's, not the document's.)
pub fn gizmo_moved(drag: &GizmoDrag) -> Result<(), String> {
    let mut tool = BOX.lock().unwrap();
    let transform = drag.transform();
    tool.placed = Some(transform);
    tool.count = None;
    if drag.done() {
        let (x, y, z) = transform.translation;
        let (sx, sy, sz) = transform.scale;
        let size = (2.0 * sx.abs(), 2.0 * sy.abs(), 2.0 * sz.abs());
        let did = match drag.handles().as_deref() {
            Some(names::gizmo_handle::ROTATE) => "turned".into(),
            Some(names::gizmo_handle::SCALE) => "sized".into(),
            _ => {
                let (from_x, from_y, from_z) = drag.start().translation;
                let far = (x - from_x).hypot(y - from_y).hypot(z - from_z);
                format!("moved {far:.2}")
            }
        };
        app_control::status(&format!(
            "Box {did}: at ({x:.2}, {y:.2}, {z:.2}), {:.2} × {:.2} × {:.2}",
            size.0, size.1, size.2
        ))?;
    }
    redraw()
}

impl BoxTool {
    /// Moves what's selected a tenth of the box's width along its x axis
    /// (`arrow-left`, `arrow-right`) or y axis (`arrow-down`, `arrow-up`),
    /// with `soft` what's within its half width too, and the box with it.
    fn nudge(&mut self, placed: &GizmoTransform, arrow: &str, soft: bool) -> Result<(), String> {
        let (axis, sign) = match arrow {
            names::key::ARROW_LEFT => (0, -1.0),
            names::key::ARROW_RIGHT => (0, 1.0),
            names::key::ARROW_DOWN => (1, -1.0),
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
        self.show()?;
        redraw()
    }

    /// Shows the gizmo on the box, with the handles picked, along the axes
    /// the shared orientation says.
    fn show(&self) -> Result<(), String> {
        let Some(transform) = self.placed else {
            return Ok(());
        };
        let gizmo = show_gizmo(transform)?;
        gizmo.set_handles(&[MODES[self.mode as usize].2.to_string()])?;
        // With Ctrl held: as far as an arrow key nudges it, 15° and a tenth.
        let nudge = transform.scale.0.abs() * 0.2;
        gizmo.set_snap(names::gizmo_handle::TRANSLATE, nudge, false)?;
        gizmo.set_snap(names::gizmo_handle::ROTATE, 15f32.to_radians(), false)?;
        gizmo.set_snap(names::gizmo_handle::SCALE, 0.1, false)
    }
}

/// The box's edges, a ring at its middle, and the last count beside it.
pub fn marks(camera: &Camera, painter: &Painter) -> Result<(), String> {
    let tool = BOX.lock().unwrap();
    let Some(placed) = &tool.placed else {
        return Ok(());
    };
    let color = painter.selection_color();
    draw_box(painter, placed, color)?;
    let Some((x, y)) = to_pixel(camera, placed.translation) else {
        return Ok(());
    };
    let ring = painter.circle((x, y), 4.0);
    ring.set_color(color);
    let (r, g, b, _) = color;
    ring.set_fill((r, g, b, 0.3))?;
    if let Some(count) = &tool.count {
        painter.text((x + 8.0, y + 8.0), count).set_color(color);
    }
    Ok(())
}

/// The edges of the cube from -1 to 1 placed by `placed`.
pub fn draw_box(painter: &Painter, placed: &GizmoTransform, color: Rgba) -> Result<(), String> {
    let corner = |p| apply(placed, p);
    for (a, b) in crate::box_edges([-1.0; 3], [1.0; 3]) {
        scene_line(painter, corner(a), corner(b), 1.5, color)?;
    }
    Ok(())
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
/// Answered whether the tool is still active or not; the app asks for its
/// marks again after, so the count shows by the box.
pub fn answered(id: u64) -> Option<Result<(), String>> {
    let mut tool = BOX.lock().unwrap();
    if tool.counting != Some(id) {
        return None;
    }
    tool.counting = None;
    Some(read_hits(id).and_then(|hits| {
        let n = thousands(hits.len() as u32);
        tool.count = Some(format!("{n} splats"));
        app_control::status(&format!("{n} splats in the box"))
    }))
}

/// Selects the splats inside the box, on the GPU.
fn select_inside(placed: &GizmoTransform, mode: SelectionMode) -> Result<(), String> {
    selecting::select_by_filter(&inside(placed)?, mode, "Box Select 3D")
}

/// The filter that keeps the splats inside the box.
fn inside(placed: &GizmoTransform) -> Result<Shader, String> {
    // The box's axes in the scene; its inverse turns back along them and
    // divides by its scale: row k is axis k / scale k, and the move.
    let (tx, ty, tz) = placed.translation;
    let (sx, sy, sz) = placed.scale;
    let rows = [
        ([1.0, 0.0, 0.0], sx),
        ([0.0, 1.0, 0.0], sy),
        ([0.0, 0.0, 1.0], sz),
    ];
    let params: Vec<_> = rows
        .into_iter()
        .map(|(e, s)| {
            let (ax, ay, az) = rotate(placed.rotation, e);
            let (ax, ay, az) = (ax / s, ay / s, az / s);
            (ax, ay, az, -(ax * tx + ay * ty + az * tz))
        })
        .collect();
    let shader = Shader::new(INSIDE);
    shader.set_params(&params)?;
    Ok(shader)
}

/// Where the camera is: the view matrix (world to view, column by
/// column) undone at its origin.
fn eye(camera: &Camera) -> Point {
    let m = camera.view();
    // The view's rotation is orthonormal, so its inverse is its transpose:
    // eye = -Rᵀ t, with column `c` of R at `m[c * 4..c * 4 + 3]`.
    let t = [m[12], m[13], m[14]];
    let along = |c: usize| -(m[c * 4] * t[0] + m[c * 4 + 1] * t[1] + m[c * 4 + 2] * t[2]);
    (along(0), along(1), along(2))
}
