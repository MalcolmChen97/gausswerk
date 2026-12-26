//! Helpers for writing plugins, built on [`gw_plugin_api`]'s public surface
//! only: shared widgets, surface pickers, gizmo and overlay helpers, where
//! a refine's views look from, and the state panels keep about jobs and
//! the document.
//!
//! The split keeps the plugin API small. `gw-plugin-api` holds what a
//! plugin can't do without the app (the traits, the registry, the contexts
//! and the requests they carry); anything that can be written on top of
//! those goes here. When two plugins (or a plugin and the app) want the same
//! code, it comes here, not into the API. Since this crate can only reach the
//! API's public items, a helper that would need more is a sign the API is
//! missing a seam, which is worth adding on its own.
//!
//! Plugins use it as they please; nothing in the API depends on it.

mod active_layer;
pub mod dropping;
pub mod files;
pub mod form;
pub mod gizmo;
pub mod overlay;
mod per_edit;
mod picker;
pub mod plane;
mod slot;
pub mod widgets;

pub use gw_plugin_api::views;

pub use self::active_layer::{active_mesh_layer, active_splat_layer};
pub use self::per_edit::PerEdit;
pub use self::picker::{PlanePicker, SurfacePicker, SurfacePoint, plane_of};
pub use self::slot::Slot;
