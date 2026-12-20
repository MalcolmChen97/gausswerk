//! Measure, built into the app as a sandboxed plugin: the Measure tool
//! (`tool.rs`), which measures on the surface and gives the scene its
//! real-world scale from one measurement (Set length); the Measurement
//! section of a kept measurement, which also draws the kept ones and drags
//! their points (`kept.rs`); and the Scene's Units section, which sets the
//! scale by hand (`units.rs`).
//!
//! `build.sh` builds it into `crates/gausswerk/plugins/`, where the app
//! embeds it from.

mod draw;
mod geometry;
mod kept;
mod measurement;
mod tool;
mod units;

use gausswerk_plugin::prelude::*;
use gausswerk_plugin::tool_control::SurfacePick;

gausswerk_plugin::manifest!("gausswerk.json");

struct Measure;

impl Plugin for Measure {
    fn name() -> String {
        "Measure".into()
    }

    fn register(app: &Registrar) -> Result<(), String> {
        tool::register(app)?;
        units::register(app)?;
        kept::register(app)
    }

    fn view(panel: String, ui: &Ui, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::view(ui, doc),
            kept::ID => kept::view(ui, doc),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn update(panel: String, event: &Event, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::update(event, doc),
            kept::ID => kept::update(event, doc),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn overlay(
        panel: String,
        camera: &Camera,
        painter: &Painter,
        doc: &Document,
    ) -> Result<(), String> {
        if panel == kept::ID {
            kept::overlay(camera, painter, doc);
        }
        Ok(())
    }

    fn row(panel: String, row: &SectionRow, doc: &Document) -> Result<(), String> {
        if panel == units::ID {
            units::row(row, doc);
        }
        Ok(())
    }

    fn reset(panel: String, _doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::reset(),
            _ => Err(format!("section {panel} can't be reset")),
        }
    }

    fn handle_moved(panel: String, drag: &HandleDrag, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            kept::ID => kept::handle_moved(drag, doc),
            _ => Ok(()),
        }
    }

    fn input(tool: String, input: &InputEvent, _doc: &Document) -> Result<(), String> {
        match tool.as_str() {
            tool::ID => tool::input(input),
            _ => Err(format!("no tool {tool}")),
        }
    }

    fn picked(tool: String, pick: &SurfacePick, _doc: &Document) -> Result<(), String> {
        match tool.as_str() {
            tool::ID => tool::picked(pick),
            _ => Err(format!("no picks for {tool}")),
        }
    }

    fn command(tool: String, name: String, _doc: &Document) -> Result<(), String> {
        match tool.as_str() {
            tool::ID => tool::command(&name),
            _ => Err(format!("{tool} takes no {name}")),
        }
    }

    fn marks(
        tool: String,
        camera: &Camera,
        painter: &Painter,
        doc: &Document,
    ) -> Result<(), String> {
        if tool == tool::ID {
            tool::marks(camera, painter, doc);
        }
        Ok(())
    }

    fn deactivate(tool: String, _doc: &Document) -> Result<(), String> {
        if tool == tool::ID {
            tool::deactivate();
        }
        Ok(())
    }

    fn options(tool: String, ui: &Ui, doc: &Document) -> Result<(), String> {
        match tool.as_str() {
            tool::ID => tool::options(ui, doc),
            _ => Ok(()),
        }
    }

    fn set_option(tool: String, event: &Event, doc: &Document) -> Result<(), String> {
        match tool.as_str() {
            tool::ID => tool::set_option(event, doc),
            _ => Err(format!("no options for {tool}")),
        }
    }
}

gausswerk_plugin::export!(Measure);
