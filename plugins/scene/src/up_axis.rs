//! The Scene's Up Axis section: which world axis points up. Scans come with
//! any of them, and nothing in most files says which, so the user does: the
//! camera then stands upright by it, and Level, heights and files written
//! Y-up go by it. The scene itself doesn't move (Level turns that).

use gausswerk_plugin::editing::set_up_axis;
use gausswerk_plugin::prelude::*;

pub const ID: &str = "up-axis";

/// The axes: their names, their directions, and which scenes have them up.
const AXES: [(&str, Point, &str); 4] = [
    ("+Y", (0.0, 1.0, 0.0), "Usual for glTF and most mesh files."),
    (
        "−Y (COLMAP)",
        (0.0, -1.0, 0.0),
        "Usual for splats trained from COLMAP cameras.",
    ),
    (
        "+Z",
        (0.0, 0.0, 1.0),
        "Usual for photogrammetry, CAD and Blender.",
    ),
    (
        "−Z",
        (0.0, 0.0, -1.0),
        "For a scene that's upside down with +Z up.",
    ),
];

pub fn register(app: &Registrar) -> Result<(), String> {
    let panel = app.add_panel(ID, "Up Axis")?;
    panel
        .set_description("Which way is up in the scene, if it opens on its side or upside down.")?;
    let keywords = [
        "upside down",
        "sideways",
        "y-up",
        "z-up",
        "vertical",
        "orientation",
    ];
    panel.set_keywords(&keywords.map(String::from))?;
    panel.set_icon(names::icon::ARROW_LINE_UP)?;
    panel.set_order(1)?;
    let applies_to = [names::applies_to::SCENE.to_owned()];
    panel.set_section(names::section_group::PLACEMENT, &applies_to)
}

/// Which of [`AXES`] is up.
fn up(doc: &Document) -> Option<usize> {
    let up = doc.up();
    AXES.iter().position(|(_, direction, _)| *direction == up)
}

/// Never marked as edited: any axis is as good a start as another, and a
/// new scene starts with the last one's.
pub fn row(row: &SectionRow, doc: &Document) {
    if let Some(k) = up(doc) {
        row.set_summary(AXES[k].0);
    }
}

pub fn view(ui: &Ui, doc: &Document) -> Result<(), String> {
    let picked = up(doc).ok_or("the scene's up isn't an axis")?;
    let axes = ui.choice(
        "axis",
        "",
        &AXES.map(|(name, ..)| name.to_owned()),
        picked as u32,
    );
    axes.set_option_hints(&AXES.map(|(.., usual_for)| usual_for.to_owned()))
}

pub fn update(event: &Event, doc: &Document) -> Result<(), String> {
    let picked = event.picked().ok_or("not a choice")? as usize;
    if up(doc) == Some(picked) {
        return Ok(());
    }
    let (_, direction, _) = AXES.get(picked).ok_or("not an axis")?;
    set_up_axis(*direction, "Set Up Axis")
}
