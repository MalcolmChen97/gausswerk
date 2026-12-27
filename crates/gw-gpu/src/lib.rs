//! What GPU work builds on, whatever it's for: reading buffers back without
//! stalling ([`readback`]), sorting ([`radix_sort`]), splitting dispatches and
//! binding buffers ([`compute`]).
//!
//! The renderer (`gw-render`) is built on it, and so is each feature with GPU
//! work of its own, a crate in `crates/gpu/`. The device is the app's: it
//! hands it to them, and none makes one.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

pub mod compute;
pub mod radix_sort;
pub mod readback;
#[cfg(feature = "testing")]
pub mod testing;

/// Re-exported so dependents use exactly the wgpu version this crate was built against.
pub use wgpu;
