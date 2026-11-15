//! Core data model for Gausswerk. Deliberately free of any GPU or UI dependency.

// Lists of splat ranges often hold a single range on purpose (e.g. `[0..n]`:
// everything), which this lint mistakes for a typo of `(0..n).collect()`.
#![allow(clippy::single_range_in_vec_init)]

pub mod align;
pub mod attributes;
pub mod bake;
pub mod bounds;
pub mod capture;
mod cloud;
pub mod collision;
mod command;
pub mod crop;
pub mod decimate;
mod dirty;
mod document;
pub mod environment;
pub mod faces;
pub mod fill;
pub mod kdtree;
pub mod lattice;
pub mod layer;
pub mod mesh;
pub mod meshing;
pub mod paint;
pub mod parallel;
pub mod plane;
pub mod plugin_data;
pub mod primitive;
pub mod progress;
pub mod relight;
pub mod scene_geometry;
pub mod scene_setup;
pub mod selection;
pub mod sh;
pub mod sh_bands;
pub mod soft;
mod state;
pub mod tint;
pub mod transform;
mod undo_check;
mod up_axis;
pub mod visibility;

pub use cloud::{SplatCloud, SplatsMut, apply_filter_3d, convert_sh_rest};
pub use command::{Command, History};
pub use dirty::{Dirty, DirtyChunks};
pub use document::{
    AddedLayer, Document, DocumentParts, InvalidDocument, SelectionStats, Snapshot, SplatsEdit,
    StateCounts, Touch,
};
pub use layer::{
    AddLayer, Batch, ColorAdjust, ContactShadowSettings, Layer, LayerContent, MergeLayer,
    RemoveLayer, SetLayer, SetLayerOrder, boxed, select_layer,
};
pub use selection::{
    ClearFlag, DepthLimit, FlagSelected, SelectionChange, SelectionMode, SelectionShape,
    ShaderColors, ShaderFilter, ShaderValues,
};
pub use state::{SplatState, StateFlags};
pub use transform::{TransformSplats, Trs, transform_command};
pub use undo_check::assert_undoes;
pub use up_axis::UpAxis;
