//! GPU tests of the scene renderer: meshes, the background and lighting,
//! drawn with splats as the viewport draws them.
//!
//! The tests are in a module per area (`tests/*.rs`), which see each other's
//! imports and the helpers of [`super::testing`] (rendering a scene, test
//! meshes and splats, pixels) through `use super::*`. A helper one area uses
//! stays there.

use std::sync::Arc;

use gw_core::mesh::{AlphaMode, Material, Mesh, Primitive};
use gw_core::{SplatCloud, SplatState};
use gw_gpu::testing::device;

use super::testing::*;
use super::*;
use crate::{FrameParams, SplatRenderer};

mod contact_shadows;
mod meshes;
mod relighting;
mod sun_shadows;
