//! The part of the plugin contract that needs no window: the file formats
//! and which of them reads or writes a file, and commands with their
//! parameters, which recipes run. The app has it through `gw-plugin-api`, which
//! re-exports it; `gwcli` builds on it alone.
//!
//! A plugin that only adds such things is a [`HeadlessPlugin`], on this crate
//! rather than on `gw-plugin-api`, so that `gwcli` can load it too. The app
//! registers it like any other.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod command;
mod format;
mod formats;
mod layers;
mod message;
mod output;
mod param;
mod place;
mod recipe;
mod registry;
mod source;
mod view;
pub mod views;

/// Re-exported, as are `gw_core`, `serde` and `serde_json`, so plugins build
/// against exactly the versions the app uses.
pub use glam;
pub use gw_core;
pub use serde;
pub use serde_json;

pub use self::command::{
    Check, Command, CommandAbout, CommandInput, CommandPlace, Commands, Run, command_problems,
    command_values, saved_values,
};
pub use self::format::{
    MeshFormat, ProjectFormat, Resolver, Scene, SceneCamera, SplatFile, SplatFormat, WriteSeek,
};
pub use self::formats::{FileFormat, FileFormats, format_for};
pub use self::layers::{mesh_file_document, mesh_file_edit, mesh_layer, splats_to_write};
pub use self::message::Message;
pub use self::output::{
    HandBack, JobError, JobOutput, JobWork, RefinePart, RefineRequest, RefineThen, Refined,
    SplatRefine,
};
pub use self::param::{
    Param, ParamChoice, ParamKind, ParamRange, ParamValues, When, from_values, has_effect,
    to_values, values_from_text,
};
pub use self::place::{BarButton, Menu, Role};
pub use self::recipe::{ReadyStep, Recipe, RecipeStep, StepDone};
pub use self::registry::HeadlessRegistry;
pub use self::source::{ReadSeek, SourceFile, SourceReader};
pub use self::view::ViewSettings;

/// A plugin that needs no window: one of file formats and commands. The app
/// takes it wherever it takes a `gw_plugin_api::Plugin`, which every
/// headless plugin is.
pub trait HeadlessPlugin {
    /// What it's known by, as `author.plugin`: see `gw_plugin_api::Plugin::id`.
    fn id(&self) -> &str;

    /// Human-readable name shown in the UI. It may change between versions.
    fn name(&self) -> &str;

    /// Adds what the plugin has to `registry`.
    fn register(&self, registry: &mut HeadlessRegistry);
}
