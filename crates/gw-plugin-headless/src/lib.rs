//! The part of the plugin contract that needs no window: the file formats,
//! which of them reads or writes a file, and what goes between a file and a
//! document's layers. The app has it through `gw-plugin-api`, which
//! re-exports it; `gwcli` builds on it alone.
//!
//! A plugin that only adds such things is a [`HeadlessPlugin`], on this crate
//! rather than on `gw-plugin-api`, so that `gwcli` can load it too. The app
//! registers it like any other.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod format;
mod formats;
mod layers;
mod view;

/// Re-exported, as are `gw_core`, `serde` and `serde_json`, so plugins build
/// against exactly the versions the app uses.
pub use glam;
pub use gw_core;
pub use serde;
pub use serde_json;

pub use self::format::{
    MeshFormat, ProjectFormat, Resolver, Scene, SceneCamera, SplatFile, SplatFormat, WriteSeek,
};
pub use self::formats::{FileFormat, FileFormats, format_for};
pub use self::layers::{mesh_file_document, mesh_file_edit, mesh_layer, splats_to_write};
pub use self::view::ViewSettings;

/// A plugin that needs no window: one that adds file formats alone. The
/// app takes it wherever it takes a `gw_plugin_api::Plugin`, which every
/// headless plugin is.
pub trait HeadlessPlugin {
    /// What it's known by, as `author.plugin`: see `gw_plugin_api::Plugin::id`.
    fn id(&self) -> &str;

    /// Human-readable name shown in the UI. It may change between versions.
    fn name(&self) -> &str;

    /// Adds the plugin's formats to `formats`.
    fn register(&self, formats: &mut FileFormats);
}
