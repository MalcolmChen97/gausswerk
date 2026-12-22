//! The maths plugins of both kinds share, and the app with them: planes
//! (through points, or square to a covariance's thinnest axis), splitting a
//! covariance into its axes, medians, distances to segments, rotations as
//! Euler angles, and lengths and counts as text. On glam alone, so that gw-core and the plugin kit, and
//! the sandboxed plugins' SDK (`gausswerk-plugin`, built for wasm32-wasip2),
//! use this code rather than copies of it.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod covariance;
mod median;
mod plane;
mod rotation;
mod segment;
mod text;

/// The vector types, at the version this crate's functions take.
pub use glam;

pub use self::covariance::{decompose_covariance, symmetric_eigenvalues};
pub use self::median::median;
pub use self::plane::{Plane, flat_normal, plane_through};
pub use self::rotation::{euler_degrees, from_euler_degrees};
pub use self::segment::segment_distance;
pub use self::text::{format_count, format_length};
