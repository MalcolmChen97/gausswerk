//! What the app keeps about the environment the scene is lit with, beyond
//! the map itself (the document's, `Snapshot::environment`; the Lighting
//! plugin captures one from the splats through `EditorContext::run_view_job`),
//! and how a new scene starts lit.

use std::path::PathBuf;
use std::sync::Arc;

use gw_core::Document;
use gw_core::environment::HdrImage;
use gw_core::lighting::LightingSettings;
use gw_core::mesh::Id;

use super::GausswerkApp;

/// What the app works out from the environment map, kept between frames.
#[derive(Default)]
pub(super) struct EnvironmentState {
    /// The environment map's irradiance, for relighting splats.
    pub(super) irradiance: crate::lighting::IrradianceCache,
    pub(super) shadow_region: crate::lighting::ShadowRegion,
    /// The file a map was read from (natively), by the map's id: saved
    /// between sessions while the scene is lit with that map, and read again
    /// at start-up. Maps without a file of their own (the default sky, a
    /// capture from the splats, a project's, which the project keeps) have
    /// none.
    pub(super) file: Option<(Id, PathBuf)>,
    /// The last session's map's file, until it's read again at start-up.
    pub(super) reloading: Option<PathBuf>,
    /// The map the renderer has (`Some(None)`: the default sky; `None`:
    /// none handed over yet).
    pub(super) uploaded: Option<Option<Id>>,
}

/// How a file opened as a new scene starts lit: as the last scene was, kept
/// between sessions (a project has its own), or as read without a scene.
#[derive(Default)]
pub(super) struct NewScene {
    pub(super) lighting: LightingSettings,
    /// `None`: the default sky.
    pub(super) environment: Option<Arc<HdrImage>>,
}

impl NewScene {
    /// Starts new scenes lit as `doc` is.
    pub(super) fn keep_from(&mut self, doc: &Document) {
        self.lighting = doc.lighting().clone();
        self.environment = doc.environment().cloned();
    }
}

impl GausswerkApp {
    /// Reads the environment map the last session was lit with again, if
    /// its file is still there; forgets the file otherwise.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn reload_environment(&mut self, ctx: &eframe::egui::Context) {
        match self.environment.reloading.clone() {
            Some(path) if path.is_file() => {
                self.loader
                    .load_path(ctx, path, crate::loader::LoadMode::Environment);
            }
            _ => self.environment.reloading = None,
        }
    }

    /// The file to read the environment map from next session: the scene's
    /// map's, if it was read from one.
    pub(super) fn environment_file(&self) -> Option<PathBuf> {
        let id = self.scene_environment().map(|e| e.id);
        match &self.environment.file {
            Some((read, path)) if Some(*read) == id => Some(path.clone()),
            // Not read again yet: still the one to read.
            _ => self.environment.reloading.clone(),
        }
    }
}
