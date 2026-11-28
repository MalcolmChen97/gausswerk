//! The environment the scene is lit with, beyond the map itself (that's
//! `shared.environment`, which plugins see; the Lighting plugin captures one
//! from the splats through `EditorContext::run_view_job`).

use super::GausswerkApp;

/// What the app works out from the environment map, kept between frames.
#[derive(Default)]
pub(super) struct EnvironmentState {
    /// The environment map's irradiance, for relighting splats.
    pub(super) irradiance: crate::lighting::IrradianceCache,
    pub(super) shadow_region: crate::lighting::ShadowRegion,
    /// The file the environment map was read from (natively): saved between
    /// sessions, and read again at start-up. `None` for the default sky and
    /// for maps without a file of their own (captured from the splats, or a
    /// project's, which the project keeps).
    pub(super) file: Option<std::path::PathBuf>,
}

impl GausswerkApp {
    /// Reads the environment map the last session was lit with again, if
    /// its file is still there; forgets the file otherwise.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn reload_environment(&mut self, ctx: &eframe::egui::Context) {
        match self.environment.file.clone() {
            Some(path) if path.is_file() => {
                self.loader
                    .load_path(ctx, path, crate::loader::LoadMode::Environment);
            }
            _ => self.environment.file = None,
        }
    }
}
