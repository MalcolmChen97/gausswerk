//! What headless plugins register.

use std::sync::Arc;

use crate::{Command, Commands, FileFormats, HeadlessPlugin};

/// What the [`HeadlessPlugin`]s registered: `gwcli` keeps one, and the app
/// puts what's in it with what its other plugins have.
#[non_exhaustive]
#[derive(Default)]
pub struct HeadlessRegistry {
    /// The file formats, and which of them reads or writes a file.
    pub formats: FileFormats,
    /// The commands, by their full ids.
    pub commands: Commands,
    /// The plugin registering now, by its id.
    plugin: String,
}

impl HeadlessRegistry {
    /// Has `plugin` register what it has.
    pub fn add(&mut self, plugin: &impl HeadlessPlugin) {
        self.plugin = plugin.id().into();
        plugin.register(self);
    }

    /// Adds a command, known by its id after the plugin's. For
    /// [`HeadlessPlugin::register`], which [`Self::add`] calls.
    pub fn register_command(&mut self, command: impl Command + 'static) {
        self.commands.add(&self.plugin, Arc::new(command));
    }
}
