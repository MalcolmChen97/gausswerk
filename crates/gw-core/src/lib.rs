//! Core data model for Gausswerk. Deliberately free of any GPU or UI dependency.

pub mod bounds;
mod cloud;
mod command;
mod document;
pub mod layer;
pub mod selection;
pub mod sh;
mod state;
pub mod transform;

pub use cloud::SplatCloud;
pub use command::{Command, History};
pub use document::{Dirty, Document};
pub use layer::{AddLayer, Batch, ColorAdjust, Layer, MergeLayer, RemoveLayer, SetLayer};
pub use selection::{DeleteSelected, SelectionChange, SelectionMode, SelectionShape};
pub use state::SplatState;
pub use transform::{TransformSplats, Trs, transform_command};
