//! The Scene object's own properties, built into the app as a sandboxed
//! plugin: its units (`units.rs`) and which way is up (`up_axis.rs`). Other
//! plugins add sections to the Scene too (Lighting's); these are the ones that
//! describe the scene itself rather than a feature working on it.
//!
//! `cargo xtask sync` builds it into `crates/gausswerk/plugins/`, where the
//! app embeds it from (the pre-commit hook runs it when its files change).

mod units;
mod up_axis;

use gausswerk_plugin::prelude::*;

gausswerk_plugin::manifest!("gausswerk.json");

struct Scene;

impl Plugin for Scene {
    fn register(app: &Registrar) -> Result<(), String> {
        units::register(app)?;
        up_axis::register(app)
    }

    fn view(panel: String, ui: &Ui, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::view(ui, doc),
            up_axis::ID => up_axis::view(ui, doc),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn update(panel: String, event: &Event, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::update(event, doc),
            up_axis::ID => up_axis::update(event, doc),
            _ => Err(format!("no panel {panel}")),
        }
    }

    fn row(panel: String, row: &SectionRow, doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::row(row, doc),
            up_axis::ID => up_axis::row(row, doc),
            _ => {}
        }
        Ok(())
    }

    fn reset(panel: String, _doc: &Document) -> Result<(), String> {
        match panel.as_str() {
            units::ID => units::reset(),
            _ => Err(format!("section {panel} can't be reset")),
        }
    }
}

gausswerk_plugin::export!(Scene);
