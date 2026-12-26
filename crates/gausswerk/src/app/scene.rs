//! The open scene: files that finished loading made into it, a new one
//! begun or closed, and its lighting and environment as the app reads them.

use std::sync::Arc;

use gw_core::environment::HdrImage;
use gw_core::lighting::LightingSettings;
use gw_core::{Document, Edit, SplatCloud, UpAxis};
use gw_session::framing;

use super::toasts::Notice;
use super::{GausswerkApp, environment, files, gpu_sync, project};
use crate::lighting;
use crate::loader::{Content, FileResult, LoadMode, Loaded};
use crate::viewport::ViewportResources;

impl GausswerkApp {
    pub(super) fn receive_files(&mut self) {
        while let Some(result) = self.loader.poll() {
            match result {
                FileResult::Loaded(Ok(loaded)) => {
                    // Replacing unsaved work waits for the user's answer.
                    if self.replaces_scene(&loaded) && self.session.has_unsaved_changes() {
                        self.ask_about_unsaved(project::AfterPrompt::Open(loaded));
                    } else {
                        self.apply_loaded(*loaded);
                    }
                }
                FileResult::Saved(Ok(path)) => self.notify(Notice::Done, format!("Saved {path}")),
                FileResult::ProjectSaved(base, result) => self.project_saved(base, result),
                // An empty message means the dialog was cancelled.
                FileResult::Loaded(Err(msg)) | FileResult::Saved(Err(msg))
                    if msg.text.is_empty() => {}
                FileResult::Saved(Err(msg)) => self.save_failed(msg),
                FileResult::Loaded(Err(msg)) => {
                    log::error!("{msg}");
                    self.notify(Notice::Error, msg);
                }
            }
        }
    }

    /// Whether opening `loaded` replaces the scene (rather than adding a
    /// layer or an environment map).
    fn replaces_scene(&self, loaded: &Loaded) -> bool {
        match loaded.content {
            Content::Environment(_) | Content::Recipe(_) => false,
            Content::Project { .. } => true,
            Content::Splats { .. } | Content::Mesh(_) => {
                loaded.mode != LoadMode::Import || self.session.document().is_none()
            }
        }
    }

    /// Opens or imports a loaded file.
    pub(super) fn apply_loaded(&mut self, mut loaded: Loaded) {
        if let Content::Recipe(text) = &loaded.content {
            self.start_recipe(&loaded.name, text);
            return;
        }
        let warning = loaded.take_left_out();
        let import = loaded.mode == LoadMode::Import && self.session.document().is_some();
        if !import
            && !matches!(loaded.content, Content::Environment(_))
            && let Some(path) = &loaded.path
        {
            self.remember_file(path.clone());
        }
        match loaded.content {
            // The mip filter is the view's, not the file's: an opened file
            // sets it, so it doesn't carry over from the last one. Most files
            // don't say how they were trained, and those are mostly standard
            // 3DGS, which the filter makes look thin.
            Content::Splats { cloud, antialiased } => {
                if import {
                    // The other layers keep it as they had it, unless the
                    // file needs it.
                    self.session.shared.view_settings.mip_filter |= antialiased;
                    self.import_layer(loaded.name, cloud);
                } else {
                    self.session.shared.view_settings.mip_filter = antialiased;
                    self.set_cloud(loaded.name, cloud);
                }
            }
            Content::Mesh(file) => {
                if !import {
                    self.session.shared.view_settings.mip_filter = false;
                }
                self.load_mesh_file(loaded.name, file, import);
            }
            Content::Environment(image) => self.load_environment(image, loaded.path),
            // Started above.
            Content::Recipe(_) => {}
            // Projects always replace the scene.
            Content::Project { scene, native } => {
                let path = loaded.path.filter(|_| native);
                self.open_project(loaded.name, path, *scene);
            }
        }
        if let Some(warning) = warning {
            log::warn!("{warning}");
            self.notify(Notice::Warning, warning);
        }
    }

    /// Replaces the scene with `cloud`.
    pub(super) fn set_cloud(&mut self, name: String, cloud: SplatCloud) {
        let layer_name = files::file_stem(&name).to_owned();
        self.new_scene(name, Document::new(cloud, layer_name));
    }

    /// Replaces the scene with `doc`, a file that isn't a project, with the
    /// environment ([`environment::new_file_lighting`]) and the up axis of
    /// the scene it replaces.
    pub(super) fn new_scene(&mut self, name: String, mut doc: Document) {
        doc.set_up_axis(self.up_axis());
        doc.set_lighting(environment::new_file_lighting(self.scene_lighting()));
        doc.set_environment(self.scene_environment().cloned());
        self.set_document(name, doc);
    }

    /// Replaces the scene with `doc`, framing it in view.
    pub(super) fn set_document(&mut self, name: String, doc: Document) {
        if let Some((center, radius)) = framing::scene_sphere(&doc, None) {
            self.camera.frame_sphere(center, radius);
        }
        // Before the new scene is uploaded, so the GPU doesn't hold both.
        self.forget_scene();
        self.session.open(name.clone(), doc);
        self.project.file_name = name;
        // There's no GPU copy now, so `sync_gpu` uploads all of it.
        self.sync_gpu();
    }

    /// Closes the scene, back to the welcome screen, without asking (File →
    /// Close asks about unsaved changes first: [`Self::close_scene`]).
    pub(super) fn clear_scene(&mut self) {
        self.forget_scene();
        self.session.close();
        self.project.file_name.clear();
        self.toasts.status = "No file open.".into();
    }

    /// Lets go of what the app keeps about the scene, before another
    /// replaces it or it's closed: its jobs, GPU copy and what was worked
    /// out from it. How it's lit is kept, for the next one.
    fn forget_scene(&mut self) {
        if let Some(doc) = self.session.document() {
            self.new_scene.keep_from(doc);
        }
        // A job's edit wouldn't fit another scene.
        self.jobs.cancel();
        gpu_sync::drop_gpu_copy(self.render_state.as_ref());
        self.selecting.clear();
        self.synced = gpu_sync::Synced::default();
        self.meshes.clear();
        self.project.path = None;
    }

    /// The scene's lighting, as the document has it (or, without one, as a
    /// new scene would start).
    pub(super) fn scene_lighting(&self) -> &LightingSettings {
        self.session
            .document()
            .map_or(&self.new_scene.lighting, |doc| doc.lighting())
    }

    /// Which axis is up, as the document has it (or, without one, as a new
    /// scene would start).
    pub(super) fn up_axis(&self) -> UpAxis {
        self.session
            .document()
            .map_or(self.new_scene.up_axis, |doc| doc.up_axis())
    }

    /// The lighting to draw with: the scene's, or as a section previews it
    /// while one of its sliders is dragged.
    pub(super) fn lighting(&self) -> &LightingSettings {
        self.session
            .shared
            .lighting_preview
            .as_ref()
            .unwrap_or_else(|| self.scene_lighting())
    }

    /// The scene's environment map, as the document has it (or, without
    /// one, as a new scene would start); `None`: the default sky.
    pub(super) fn scene_environment(&self) -> Option<&Arc<HdrImage>> {
        self.session
            .document()
            .map_or(self.new_scene.environment.as_ref(), |doc| doc.environment())
    }

    /// Lights the scene with `image`, read from `path` (natively): an undo
    /// step in the open scene, else how the next one starts. The map the
    /// last session was lit with, read again at start-up, only starts new
    /// scenes: a scene opened meanwhile has its own lighting.
    fn load_environment(&mut self, image: HdrImage, path: Option<std::path::PathBuf>) {
        let image = Arc::new(image);
        let reloaded = path.is_some() && self.environment.reloading == path;
        if reloaded {
            self.environment.reloading = None;
        }
        if let Some(path) = path {
            self.environment.file = Some((image.id, path));
        }
        if reloaded || self.session.document().is_none() {
            self.toasts.status = format!("Environment: {}", image.name);
            self.new_scene.environment = Some(image);
        } else if let Some(why) = self.busy().why_no_edit() {
            self.notify(
                Notice::Warning,
                format!("Didn't load {}. {why}", image.name),
            );
        } else {
            self.toasts.status = format!("Environment: {}", image.name);
            let environment = Some(image);
            self.edit("Load Environment", Edit::SetEnvironment { environment });
        }
    }

    /// Hands the renderer the scene's environment map when it changed (an
    /// edit, an undo, another scene).
    pub(super) fn sync_environment(&mut self) {
        let id = self.scene_environment().map(|e| e.id);
        if self.environment.uploaded == Some(id) {
            return;
        }
        if let Some(rs) = &self.render_state
            && let Some(res) = rs
                .renderer
                .write()
                .callback_resources
                .get_mut::<ViewportResources>()
        {
            let image = self.scene_environment().map(|e| &**e);
            res.scene.set_environment(&rs.device, &rs.queue, image);
            self.environment.uploaded = Some(id);
        }
    }

    /// The lighting the viewport renders with: the scene's, on the theme's
    /// background.
    pub(super) fn viewport_lighting(&self) -> gw_render::Lighting {
        let mut lighting = lighting::to_render(self.lighting(), self.camera.up);
        let (bottom, top) = self.appearance.theme.viewport_background();
        let srgb = |c: [u8; 3]| c.map(|v| f32::from(v) / 255.0);
        lighting.background_color = srgb(bottom);
        lighting.background_top = srgb(top);
        lighting
    }
}
