//! Set Floor: a tool made a command (`tool.set-command`), whose work ends in
//! one action. A click places a point on the floor, and the command panel's
//! button (or Enter) moves the scene so that the floor is at height 0:
//! `action` says what it would do and why it can't yet, as a command
//! panel's does, and `run_action` does it. Cancel and Escape send it
//! "cancel", which drops the point. Left another way, it keeps the point for
//! when it's picked again.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::move_scene;
use crate::gausswerk::plugin::tool_control::{SurfacePick, pick_surface, redraw};

pub const ID: &str = "floor";

/// How near 0 the floor is there already.
const LEVEL: f32 = 1e-4;

/// The point clicked on the floor.
static PLACED: Mutex<Option<Point>> = Mutex::new(None);

pub fn register(app: &Registrar) -> Result<(), String> {
    let floor = app.add_tool(ID, "Set Floor")?;
    floor.set_role(names::role::TRANSFORM)?;
    floor.set_icon(names::icon::ARROW_LINE_DOWN)?;
    floor.set_description("Moves the scene so that the floor clicked is at height 0.")?;
    floor.set_instructions("Click: place the floor");
    floor.set_command()?;
    // Enter is the action's: neither the key nor the command is the tool's.
    if floor.add_key(names::key::ENTER, "apply").is_ok()
        || (floor.set_takes(names::command::APPLY, Some("Apply"))).is_ok()
    {
        return Err("a command's tool took Enter".into());
    }
    Ok(())
}

pub fn input(input: &InputEvent) -> Result<(), String> {
    match (input.kind(), input.position()) {
        (InputKind::Press, Some(at)) => pick_surface(at, 0),
        _ => Ok(()),
    }
}

pub fn picked(pick: &SurfacePick) -> Result<(), String> {
    let Some(point) = pick.point() else {
        return app_control::status("Nothing solid there");
    };
    *PLACED.lock().unwrap() = Some(point);
    redraw()
}

/// "cancel": the only command sent to a tool that takes none.
pub fn cancel() {
    *PLACED.lock().unwrap() = None;
}

pub fn marks(painter: &Painter) {
    if let Some(at) = *PLACED.lock().unwrap() {
        painter.scene_marker(at, 5.0);
    }
}

/// How high the point placed is, once there is one.
fn height(doc: &Document) -> Option<f32> {
    let (point, up) = ((*PLACED.lock().unwrap())?, doc.up());
    Some(point.0 * up.0 + point.1 * up.1 + point.2 * up.2)
}

pub fn action(action: &CommandAction, doc: &Document) {
    action.set_label("Set Floor");
    action.set_hint("Moves the whole scene up or down, as one undo step.");
    match height(doc) {
        None => action.set_why_not("Click the floor first."),
        Some(h) if h.abs() < LEVEL => action.set_why_not("The floor is at height 0."),
        Some(h) => {
            let way = if h > 0.0 { "down" } else { "up" };
            action.set_outcome(&format!("Moves the scene {:.2} {way}", h.abs()));
        }
    }
}

/// Drops the point once it's applied: the tool is left then.
pub fn run(doc: &Document) -> Result<(), String> {
    let height = height(doc).ok_or("Click the floor first.")?;
    let up = doc.up();
    let down = (-up.0 * height, -up.1 * height, -up.2 * height);
    move_scene((1.0, 0.0, 0.0, 0.0), 1.0, down, "Set Floor")?;
    *PLACED.lock().unwrap() = None;
    app_control::notify(names::notice::DONE, "The floor is at height 0")
}
