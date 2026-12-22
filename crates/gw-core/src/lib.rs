//! Core data model for Gausswerk. Deliberately free of any GPU or UI dependency.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

pub mod align;
pub mod attributes;
pub mod bake;
pub mod bounds;
pub mod camera_path;
pub mod capture;
pub mod cells;
mod cloud;
pub mod color;
mod command;
pub mod crop;
mod dirty;
mod document;
mod edit;
pub mod encoding;
pub mod environment;
pub mod faces;
pub mod kdtree;
pub mod lattice;
pub mod layer;
pub mod lighting;
pub mod measure;
mod merge;
pub mod mesh;
mod morton;
pub mod paint;
pub mod parallel;
pub mod plugin_data;
pub mod primitive;
pub mod progress;
pub mod sampling;
pub mod saved_view;
pub mod scene_geometry;
pub mod scene_setup;
mod selection;
mod set_splats;
mod sh;
pub mod sh_bands;
pub mod soft;
mod state;
mod tint;
pub mod transform;
mod undo_check;
mod up_axis;
pub mod views;

/// The maths this crate shares with sandboxed plugins (medians, planes,
/// covariances, ...).
pub use gw_maths as maths;

pub use self::cloud::{Gaussian, SplatCloud, SplatsMut, apply_filter_3d, convert_sh_rest};
pub(crate) use self::command::Command;
pub use self::command::{History, StepId};
pub use self::dirty::{Dirty, DirtyChunks};
pub use self::document::{
    AddedLayer, Document, DocumentParts, InvalidDocument, SelectionStats, Snapshot, SplatsEdit,
    StateCounts, Touch,
};
pub use self::edit::{
    Base, Edit, EditError, Faces, LayerChange, Named, NewLayer, Splats, StateChange,
};
pub(crate) use self::layer::{
    AddLayer, Batch, MergeLayer, RemoveLayer, SetLayer, SetLayerOrder, boxed,
};
pub use self::layer::{ColorAdjust, ContactShadowSettings, Layer, LayerContent};
pub(crate) use self::selection::SelectionChange;
pub use self::selection::{
    DepthLimit, PixelBounds, SelectionMode, SelectionShape, ShaderColors, ShaderFilter,
    ShaderValues, rasterize_polygon,
};
pub use self::set_splats::SplatValues;
pub use self::state::{SplatState, StateFlags};
pub use self::transform::Trs;
pub use self::undo_check::assert_edit_undoes;
#[cfg(test)]
pub(crate) use self::undo_check::assert_undoes;
pub use self::up_axis::UpAxis;
