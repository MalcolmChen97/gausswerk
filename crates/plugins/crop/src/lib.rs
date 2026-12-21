//! Crop volumes (`gw_core::crop`): boxes and spheres on a splat layer that
//! keep what's inside them or cut it away, without deleting anything until
//! the cut is applied. Each is an object under its layer in the outliner.
//! Crop, on the rail and in Edit, adds one (`add.rs`); the active volume's
//! Volume section holds its shape, what it keeps, its size, position and
//! rotation, and its handles in the viewport (`volume.rs`): dots on its
//! faces resize it and a gizmo moves and turns it.

mod add;
mod volume;

/// The Crop plugin.
pub struct CropPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    CropPlugin
}

impl gw_plugin_api::Plugin for CropPlugin {
    fn id(&self) -> &str {
        "gausswerk.crop"
    }

    fn name(&self) -> &str {
        "Crop"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_menu_item(add::AddCrop);
        registry.register_panel(volume::VolumeSection::default());
    }
}
