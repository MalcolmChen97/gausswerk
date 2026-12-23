//! Pick Face: a tool that finds the face of a mesh under the pointer
//! (`surface-pick.face`), shows it tinted (`show-face-tint`), and selects it at
//! a click.

use std::sync::Mutex;

use gausswerk_plugin::app_control::{clear_face_tint, show_face_tint};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::selecting::select_faces;
use gausswerk_plugin::tool_control::{SurfacePick, pick_surface};
use gausswerk_plugin::types::{FaceBits, FaceRef, FaceSet};

pub const ID: &str = "face";

/// The tags of its picks: which one an answer is for.
const HOVER: u32 = 0;
const CLICK: u32 = 1;

/// The mode the last press selects with, from the keys held.
static MODE: Mutex<SelectionMode> = Mutex::new(SelectionMode::Set);

pub fn register(app: &Registrar) -> Result<(), String> {
    let tool = app.add_tool(ID, "Pick Face")?;
    tool.set_role(names::role::SELECT)?;
    tool.set_icon(names::icon::CUBE_TRANSPARENT)?;
    tool.set_description("Selects one face of a mesh.")?;
    tool.set_instructions("Click: select the face");
    Ok(())
}

pub fn input(input: &InputEvent) -> Result<(), String> {
    match (input.kind(), input.position()) {
        (InputKind::Hover, Some(at)) => pick_surface(at, HOVER),
        (InputKind::Press, Some(at)) => {
            *MODE.lock().unwrap() = input.mode();
            pick_surface(at, CLICK)
        }
        (InputKind::Leave, _) => clear_face_tint(),
        _ => Ok(()),
    }
}

/// The set of `face` alone.
fn only(face: FaceRef) -> FaceSet {
    let mut bits = vec![0; face.triangle as usize / 32 + 1];
    bits[face.triangle as usize / 32] = 1 << (face.triangle % 32);
    FaceSet::Faces(vec![FaceBits {
        layer: face.layer,
        node: face.node,
        primitive: face.primitive,
        bits,
    }])
}

pub fn picked(pick: &SurfacePick) -> Result<(), String> {
    let face = pick.face();
    match (pick.tag(), face) {
        (HOVER, Some(face)) => show_face_tint(&only(face), (1.0, 0.5, 0.0)),
        (HOVER, None) => clear_face_tint(),
        (CLICK, Some(face)) => {
            // Its layer, as only the active one's faces are selected.
            app_control::set_active_layer(face.layer)?;
            clear_face_tint()?;
            select_faces(&only(face), *MODE.lock().unwrap(), "Select Face")
        }
        (CLICK, None) => app_control::status("No mesh there"),
        (tag, _) => Err(format!("no pick tagged {tag}")),
    }
}

pub fn deactivate() -> Result<(), String> {
    clear_face_tint()
}
