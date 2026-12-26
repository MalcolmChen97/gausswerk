//! Select by Attributes: a command that selects the splats whose color,
//! opacity, size, shape and position pass some rules ([`command`]), and the
//! panel that sets the rules up on histograms and selects live
//! (`panel.rs`). `gwcli` takes the command alone, without the feature
//! `panel` and so without egui.

mod command;
#[cfg(feature = "panel")]
mod panel;

use gw_plugin_headless::{HeadlessPlugin, HeadlessRegistry};

use self::command::{SelectByAttributes, TITLE};

const ID: &str = "gausswerk.attributes";

/// The Select by Attributes plugin.
#[cfg(feature = "panel")]
pub struct AttributesPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
#[cfg(feature = "panel")]
pub fn plugin() -> impl gw_plugin_api::Plugin {
    AttributesPlugin
}

#[cfg(feature = "panel")]
impl gw_plugin_api::Plugin for AttributesPlugin {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        TITLE
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_command(SelectByAttributes);
        registry.register_panel(panel::AttributePanel::default());
    }
}

/// The plugin without its panel.
pub struct HeadlessAttributes;

/// The plugin as `gwcli` registers it: its command alone.
pub fn headless() -> impl HeadlessPlugin {
    HeadlessAttributes
}

impl HeadlessPlugin for HeadlessAttributes {
    fn id(&self) -> &str {
        ID
    }

    fn name(&self) -> &str {
        TITLE
    }

    fn register(&self, registry: &mut HeadlessRegistry) {
        registry.register_command(SelectByAttributes);
    }
}
