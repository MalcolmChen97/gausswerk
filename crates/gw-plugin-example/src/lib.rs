//! An example Gausswerk plugin, written only against `gw-plugin-api` (and its
//! helpers in `gw-plugin-kit`), to
//! copy when starting a new plugin: a small tool, three panels (one keeping
//! settings between sessions and running a background job, one keeping data
//! in the document, one running rules and colors on the GPU), a menu item and
//! three file formats (splats, a mesh and whole scenes).
//! See `docs/plugins.md`.
//!
//! `cargo run -p gausswerk --example with_plugin` runs the app with it.

mod halve_menu_item;
mod height_panel;
mod notes_panel;
mod off_format;
mod probe_tool;
mod thin_out_panel;
mod xyz_format;
mod xyz_scene_format;

use gw_plugin_api::{Plugin, Registry};

pub use self::halve_menu_item::HalveSelection;
pub use self::height_panel::HeightPanel;
pub use self::notes_panel::{NOTE_KEY, NotesPanel};
pub use self::off_format::OffFormat;
pub use self::probe_tool::ProbeTool;
pub use self::thin_out_panel::{ThinOutPanel, thin_out};
pub use self::xyz_format::XyzFormat;
pub use self::xyz_scene_format::XyzSceneFormat;

/// The plugin: what the app registers. A unit struct is enough when the
/// plugin has no state of its own; what it registers keeps its own.
pub struct Example;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    Example
}

impl Plugin for Example {
    fn id(&self) -> &str {
        "gausswerk.example-native"
    }

    fn name(&self) -> &str {
        "Example plugin"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_tool(ProbeTool::default());
        registry.register_panel(ThinOutPanel::default());
        registry.register_panel(NotesPanel::default());
        registry.register_panel(HeightPanel::default());
        registry.register_menu_item(HalveSelection::default());
        registry.register_format(XyzFormat);
        registry.register_mesh_format(OffFormat);
        registry.register_project_format(XyzSceneFormat);
    }
}
