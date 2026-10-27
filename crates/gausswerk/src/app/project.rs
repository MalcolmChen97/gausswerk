//! Saving and opening projects (`.gwproj`, see `gw_io::project`): the
//! document plus the app's own settings for the scene (camera, view and
//! lighting), which `gw-io` stores as opaque JSON. Also keeping track of
//! unsaved changes, and asking about them before they'd be lost.

use std::sync::Arc;

use eframe::egui;
use glam::Vec3;
use gw_io::project::{Project, ProjectSave};
use gw_render::{OrbitCamera, Projection, UpAxis};

use super::{GausswerkApp, MAX_FOV_DEGREES, MIN_FOV_DEGREES, edit};
use crate::loader::Loaded;
use crate::viewport::ViewSettings;
use gw_plugin_api::LightingSettings;

/// What to do once the user has answered about unsaved changes.
pub(super) enum AfterPrompt {
    /// Open a file that replaces the scene.
    Open(Box<Loaded>),
    /// Quit.
    Close,
}

pub(super) struct UnsavedPrompt {
    action: AfterPrompt,
    /// The user chose to save; the action runs once that has worked.
    saving: bool,
}

/// The user's answer.
enum Answer {
    Save,
    Discard,
    Cancel,
}

/// The app's part of a project. Fields added later need defaults, so older
/// projects still open.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct ProjectSettings {
    camera: Option<CameraSettings>,
    view: Option<ViewSettings>,
    lighting: Option<LightingSettings>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CameraSettings {
    target: [f32; 3],
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_degrees: f32,
    orthographic: bool,
    /// Index into [`UpAxis::ALL`].
    up_axis: usize,
    fly_speed: f32,
}

impl CameraSettings {
    fn new(camera: &OrbitCamera) -> Self {
        Self {
            target: camera.target.into(),
            yaw: camera.yaw,
            pitch: camera.pitch,
            distance: camera.distance,
            fov_degrees: camera.fov_y.to_degrees(),
            orthographic: camera.projection == Projection::Orthographic,
            up_axis: UpAxis::ALL
                .iter()
                .position(|a| *a == camera.up)
                .unwrap_or(1),
            fly_speed: camera.fly_speed,
        }
    }

    fn apply(&self, camera: &mut OrbitCamera) {
        let target = Vec3::from(self.target);
        if !target.is_finite()
            || !self.distance.is_finite()
            || self.distance <= 0.0
            || !self.yaw.is_finite()
            || !self.pitch.is_finite()
        {
            return;
        }
        camera.target = target;
        camera.yaw = self.yaw;
        camera.pitch = self.pitch;
        camera.distance = self.distance;
        camera.fov_y = self
            .fov_degrees
            .clamp(MIN_FOV_DEGREES, MAX_FOV_DEGREES)
            .to_radians();
        camera.projection = if self.orthographic {
            Projection::Orthographic
        } else {
            Projection::Perspective
        };
        camera.up = UpAxis::ALL.get(self.up_axis).copied().unwrap_or_default();
        camera.fly_speed = self.fly_speed;
    }
}

impl GausswerkApp {
    /// Whether the document has changed since it was opened or saved as a
    /// project.
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| self.saved != Some((doc.id, doc.revision)))
    }

    /// Saves the scene as a project: natively back to the project it was
    /// opened from or last saved as, unless `save_as` (or there's none).
    /// Returns whether it's being saved. Edits wait until it's written: the
    /// save shares the document instead of copying it.
    pub(super) fn save_project(&mut self, ctx: &egui::Context, save_as: bool) -> bool {
        if self.document.is_none() || self.is_saving() {
            return false;
        }
        // Mirror edits marked since the last sync now: the document can't
        // change (not even its dirty marks) while it's shared.
        self.sync_gpu();
        let settings = ProjectSettings {
            camera: Some(CameraSettings::new(&self.camera)),
            view: Some(self.view_settings.clone()),
            lighting: Some(self.lighting.clone()),
        };
        let settings = match serde_json::to_value(&settings) {
            Ok(settings) => settings,
            Err(e) => {
                self.status = format!("Can't save the project settings: {e}");
                return false;
            }
        };
        let Some(doc) = &self.document else {
            return false;
        };
        let state = (doc.id, doc.revision);
        let save = ProjectSave {
            document: Arc::clone(doc),
            environment: self.environment.clone(),
            settings,
        };
        let name = format!(
            "{}.{}",
            edit::file_stem(&self.file_name)
                .trim()
                .replace(['/', '\\'], "_"),
            gw_io::project::EXTENSION
        );
        let name = if name.starts_with('.') {
            format!("scene{name}")
        } else {
            name
        };
        let path = if save_as {
            None
        } else {
            self.project_path.clone()
        };
        let started = self.loader.save_project(ctx, &name, path, save);
        if started {
            self.saving = Some(state);
            self.status = "Saving the project…".into();
        }
        started
    }

    /// A project save has finished.
    pub(super) fn project_saved(&mut self, result: Result<String, String>) {
        let saving = self.saving.take();
        match result {
            Ok(path) => {
                self.saved = saving;
                // Natively that's the full path: Save Project writes there next.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.project_path = Some(path.clone().into());
                }
                self.file_name = file_name(&path).to_owned();
                self.status = format!("Saved {path}");
                if let Some(prompt) = self.unsaved_prompt.take_if(|p| p.saving) {
                    self.after_prompt(prompt.action);
                }
            }
            Err(msg) => {
                log::error!("{msg}");
                self.status = msg;
                // Ask again.
                if let Some(prompt) = &mut self.unsaved_prompt {
                    prompt.saving = false;
                }
            }
        }
    }

    /// Asks whether to save before `action`.
    pub(super) fn ask_about_unsaved(&mut self, action: AfterPrompt) {
        self.unsaved_prompt = Some(UnsavedPrompt {
            action,
            saving: false,
        });
    }

    fn after_prompt(&mut self, action: AfterPrompt) {
        match action {
            AfterPrompt::Open(loaded) => self.apply_loaded(loaded),
            AfterPrompt::Close => self.close_confirmed = true,
        }
    }

    /// Natively, quitting with unsaved changes (or while a project is being
    /// written) asks first; once the user has answered, the window closes.
    pub(super) fn check_close(&mut self, ctx: &egui::Context) {
        if self.close_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.is_saving() {
            // Quitting now would cut the file short: finish first.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.unsaved_prompt = Some(UnsavedPrompt {
                action: AfterPrompt::Close,
                saving: true,
            });
        } else if self.has_unsaved_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_about_unsaved(AfterPrompt::Close);
        }
    }

    /// The window title: the file, marked while there are unsaved changes.
    pub(super) fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.document {
            Some(_) => format!(
                "{}{} — Gausswerk",
                self.file_name,
                if self.has_unsaved_changes() {
                    " •"
                } else {
                    ""
                }
            ),
            None => "Gausswerk".to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// The dialog asking whether to save unsaved changes.
    pub(super) fn unsaved_prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.unsaved_prompt else {
            return;
        };
        let what = match &prompt.action {
            AfterPrompt::Open(loaded) => format!("opening {}", loaded.name),
            AfterPrompt::Close => "quitting".to_owned(),
        };
        let saving = prompt.saving;
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::new("unsaved_changes")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("Unsaved changes");
            if saving {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Saving the project…");
                });
                return;
            }
            ui.label(format!(
                "{} has changes that aren't saved in a project. Save them before {what}?",
                self.file_name
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    answer = Some(Answer::Save);
                }
                if ui.button("Don't save").clicked() {
                    answer = Some(Answer::Discard);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        // Escape or a click beside the dialog.
        if modal.should_close() && !saving && answer.is_none() {
            answer = Some(Answer::Cancel);
        }
        match answer {
            Some(Answer::Save) => {
                if self.save_project(ctx, false)
                    && let Some(prompt) = &mut self.unsaved_prompt
                {
                    prompt.saving = true;
                }
            }
            Some(Answer::Discard) => {
                if let Some(prompt) = self.unsaved_prompt.take() {
                    self.after_prompt(prompt.action);
                }
            }
            Some(Answer::Cancel) => self.unsaved_prompt = None,
            None => {}
        }
    }

    /// Replaces the scene with a project's, with its camera and settings.
    pub(super) fn open_project(
        &mut self,
        name: String,
        path: Option<std::path::PathBuf>,
        project: Project,
    ) {
        let Project {
            document,
            environment,
            settings,
        } = project;
        let settings: ProjectSettings = serde_json::from_value(settings).unwrap_or_else(|e| {
            log::warn!("{name}: project settings ignored: {e}");
            ProjectSettings::default()
        });
        if let Some(view) = settings.view {
            self.view_settings = view;
        }
        if let Some(lighting) = settings.lighting {
            self.lighting = lighting;
        }
        self.set_document(name, document);
        // After `set_document`, which frames the scene.
        if let Some(camera) = settings.camera {
            camera.apply(&mut self.camera);
        }
        self.set_environment(environment);
        self.project_path = path;
    }
}

/// The last component of a path.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
