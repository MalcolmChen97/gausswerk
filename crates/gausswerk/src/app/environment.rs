//! The environment the scene is lit with, beyond the map itself (that's
//! `shared.environment`, which plugins see; the Lighting plugin captures one
//! from the splats through `EditorContext::run_view_job`).

/// What the app works out from the environment map, kept between frames.
#[derive(Default)]
pub(super) struct EnvironmentState {
    /// The environment map's irradiance, for relighting splats.
    pub(super) irradiance: crate::lighting::IrradianceCache,
    pub(super) shadow_region: crate::lighting::ShadowRegion,
}
