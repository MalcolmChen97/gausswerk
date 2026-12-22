//! The Scene object's own properties, as the Layers plugin has a layer's:
//! its units (`units.rs`) and which way is up (`up_axis.rs`). Other plugins add sections to the Scene too
//! (Lighting's); these are the ones that describe the scene itself rather
//! than a feature working on it.

mod units;
mod up_axis;

/// The Scene plugin.
pub struct ScenePlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    ScenePlugin
}

impl gw_plugin_api::Plugin for ScenePlugin {
    fn id(&self) -> &str {
        "gausswerk.scene"
    }

    fn name(&self) -> &str {
        "Scene"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(units::UnitsSection::default());
        registry.register_panel(up_axis::UpAxisSection);
    }
}
