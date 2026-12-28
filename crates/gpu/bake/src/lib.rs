//! Baking light into splats on the GPU: a mesh lit by the scene into splats
//! that show it ([`mesh`]), and the light of relit splats into their colors
//! ([`light`]).
//!
//! Both shade with the renderer's own shaders (`gw_render::scene::shading`,
//! `gw_render::splat::shading`) from many directions, and fit spherical
//! harmonics to what they see (`fit`). Both are jobs, stepped once a frame:
//! nothing waits for the GPU, which the web can't.

mod fit;
#[cfg(all(test, windows))]
mod fxc_tests;
pub mod light;
pub mod mesh;
