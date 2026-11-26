//! Saving and opening projects: Save Project writes a `.gwproj` (the
//! built-in `ProjectFormat`, over `gw_io::project`) with the document and the
//! app's camera, view and lighting; plugins' project formats open the same
//! way and are written by File → Export scene as. Also keeping track of
//! unsaved changes, and asking about them before they'd be lost.

use std::sync::Arc;

use eframe::egui;
use gw_plugin_api::{AppEvent, ProjectFormat, Scene, SceneCamera};
use gw_render::{OrbitCamera, Projection};

use super::toasts::Notice;
use super::{GausswerkApp, MAX_FOV_DEGREES, MIN_FOV_DEGREES, edit};
use crate::loader::{JobResult, Loaded, Saving, is_native};

/// What to do once the user has answered about unsaved changes.
pub(super) enum AfterPrompt {
    /// Open a file that replaces the scene.
    Open(Box<Loaded>),
    /// Close the scene (File → Close).
    CloseScene,
    /// Quit.
    Quit,
}

/// The scene's file and whether it's saved, and quitting with unsaved work.
#[derive(Default)]
pub(super) struct ProjectState {
    /// What the scene was opened as, for the status bar.
    pub(super) file_name: String,
    /// The project file the scene was opened from or last saved as
    /// (natively), where Save Project writes.
    pub(super) path: Option<std::path::PathBuf>,
    /// The document state (id, revision) that is saved in a project or is
    /// as it was opened, and the one a project save is writing.
    pub(super) saved: Option<(gw_core::mesh::Id, u64)>,
    pub(super) saving: Option<(gw_core::mesh::Id, u64)>,
    /// Asking whether to save unsaved work before replacing it or quitting.
    pub(super) unsaved_prompt: Option<UnsavedPrompt>,
    /// The user chose to quit without saving: let the window close.
    pub(super) close_confirmed: bool,
    /// The user asked to quit while files were being written: close once
    /// they're done (unless one fails).
    pub(super) close_after_saves: bool,
    /// The window title last set.
    pub(super) title: String,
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

/// The camera as a project keeps it.
fn scene_camera(camera: &OrbitCamera) -> SceneCamera {
    SceneCamera {
        target: camera.target,
        yaw: camera.yaw,
        pitch: camera.pitch,
        distance: camera.distance,
        fov_y: camera.fov_y,
        orthographic: camera.projection == Projection::Orthographic,
        up: camera.up,
        fly_speed: camera.fly_speed,
    }
}

/// Moves `camera` to where a project's was.
fn apply_camera(saved: &SceneCamera, camera: &mut OrbitCamera) {
    let finite = saved.target.is_finite()
        && saved.distance.is_finite()
        && saved.distance > 0.0
        && saved.yaw.is_finite()
        && saved.pitch.is_finite();
    if !finite {
        return;
    }
    camera.target = saved.target;
    camera.yaw = saved.yaw;
    camera.pitch = saved.pitch;
    camera.distance = saved.distance;
    camera.fov_y = saved
        .fov_y
        .to_degrees()
        .clamp(MIN_FOV_DEGREES, MAX_FOV_DEGREES)
        .to_radians();
    camera.projection = if saved.orthographic {
        Projection::Orthographic
    } else {
        Projection::Perspective
    };
    camera.up = saved.up;
    if saved.fly_speed.is_finite() && saved.fly_speed > 0.0 {
        camera.fly_speed = saved.fly_speed;
    }
}

impl GausswerkApp {
    /// Whether the document has changed since it was opened or saved as a
    /// project.
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| self.project.saved != Some((doc.id(), doc.revision())))
    }

    /// The whole scene, for a project format to write. Edits wait until
    /// it's written: it shares the document instead of copying it.
    fn scene_to_save(&mut self) -> Option<Scene> {
        if self.is_saving() {
            return None;
        }
        // Mirror edits marked since the last sync now: the document can't
        // change (not even its dirty marks) while it's shared.
        self.sync_gpu();
        Some(Scene {
            document: Arc::clone(self.document.as_ref()?),
            environment: self.shared.environment.clone(),
            camera: Some(scene_camera(&self.camera)),
            view: Some(self.shared.view_settings.clone()),
            lighting: Some(self.shared.lighting.clone()),
        })
    }

    /// The scene's name with `format`'s extension, to suggest when saving.
    fn suggested_name(&self, format: &dyn ProjectFormat) -> String {
        let extension = format.extensions().first().copied().unwrap_or("scene");
        let stem = edit::file_stem(&self.project.file_name)
            .trim()
            .replace(['/', '\\'], "_");
        let stem = if stem.is_empty() { "scene" } else { &stem };
        format!("{stem}.{extension}")
    }

    /// Saves the scene as a project: natively back to the project it was
    /// opened from or last saved as, unless `save_as` (or there's none).
    /// Returns whether it's being saved.
    pub(super) fn save_project(&mut self, ctx: &egui::Context, save_as: bool) -> bool {
        let format = self
            .registry
            .project_formats()
            .iter()
            .find(|f| is_native(&***f));
        let Some(format) = format.cloned() else {
            self.notify(Notice::Error, "No plugin saves Gausswerk projects.");
            return false;
        };
        let Some(scene) = self.scene_to_save() else {
            return false;
        };
        let state = (scene.document.id(), scene.document.revision());
        let name = self.suggested_name(&*format);
        let path = if save_as {
            None
        } else {
            self.project.path.clone()
        };
        let done = JobResult::ProjectSaved;
        let started = self
            .loader
            .save_scene(ctx, &name, path, format, scene, done);
        if started {
            self.project.saving = Some(state);
            self.status = "Saving the project…".into();
        }
        started
    }

    /// Writes the whole scene as `format` (File → Export scene as): unlike
    /// Save Project, it's still unsaved afterwards, and Save Project still
    /// writes where it did.
    pub(super) fn export_scene(&mut self, ctx: &egui::Context, format: Arc<dyn ProjectFormat>) {
        let Some(scene) = self.scene_to_save() else {
            return;
        };
        let name = self.suggested_name(&*format);
        if self
            .loader
            .save_scene(ctx, &name, None, format, scene, JobResult::Saved)
        {
            self.status = "Exporting the scene…".into();
        }
    }

    /// A project save has finished.
    pub(super) fn project_saved(&mut self, result: Result<String, String>) {
        let saving = self.project.saving.take();
        match result {
            Ok(path) => {
                self.project.saved = saving;
                self.events.push(AppEvent::Saved { path: path.clone() });
                // Natively that's the full path: Save Project writes there next.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.project.path = Some(path.clone().into());
                    self.remember_file(path.clone().into());
                }
                self.project.file_name = file_name(&path).to_owned();
                self.notify(Notice::Done, format!("Saved {path}"));
                if let Some(prompt) = self.project.unsaved_prompt.take_if(|p| p.saving) {
                    self.after_prompt(prompt.action);
                }
            }
            Err(msg) => {
                self.save_failed(msg);
                // Ask again.
                if let Some(prompt) = &mut self.project.unsaved_prompt {
                    prompt.saving = false;
                }
            }
        }
    }

    /// A save has failed with `msg`: shown, and the app stays open if it
    /// was waiting for it to quit.
    pub(super) fn save_failed(&mut self, msg: String) {
        log::error!("{msg}");
        self.notify(Notice::Error, msg);
        self.project.close_after_saves = false;
    }

    /// Asks whether to save before `action`.
    pub(super) fn ask_about_unsaved(&mut self, action: AfterPrompt) {
        self.project.unsaved_prompt = Some(UnsavedPrompt {
            action,
            saving: false,
        });
    }

    fn after_prompt(&mut self, action: AfterPrompt) {
        match action {
            AfterPrompt::Open(loaded) => self.apply_loaded(*loaded),
            AfterPrompt::CloseScene => self.clear_scene(),
            AfterPrompt::Quit => self.project.close_confirmed = true,
        }
    }

    /// Closes the scene (File → Close), asking first if that would lose
    /// unsaved changes.
    pub(super) fn close_scene(&mut self) {
        if self.document.is_none() {
            return;
        }
        if self.has_unsaved_changes() {
            self.ask_about_unsaved(AfterPrompt::CloseScene);
        } else {
            self.clear_scene();
        }
    }

    /// Natively, quitting with unsaved changes asks first, and quitting
    /// while a file is being written waits for it; once the user has
    /// answered, or the files are written, the window closes.
    pub(super) fn check_close(&mut self, ctx: &egui::Context) {
        if self.project.close_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.loader.saves().is_empty() {
                // Quitting now would cut the file short: finish first. That
                // takes over from a question about opening a file.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.project.unsaved_prompt = None;
                self.project.close_after_saves = true;
            } else if self.has_unsaved_changes() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.ask_about_unsaved(AfterPrompt::Quit);
            }
        }
        // The saves are done (a failed one stops the wait).
        if self.project.close_after_saves && self.loader.saves().is_empty() {
            self.project.close_after_saves = false;
            if self.has_unsaved_changes() {
                // An export doesn't save the changes.
                self.ask_about_unsaved(AfterPrompt::Quit);
            } else {
                self.project.close_confirmed = true;
                ctx.request_repaint();
            }
        }
    }

    /// The dialog shown while quitting waits for files to be written.
    pub(super) fn close_after_saves_ui(&mut self, ctx: &egui::Context) {
        if !self.project.close_after_saves {
            return;
        }
        let mut close_anyway = false;
        let mut stay = false;
        let modal = egui::Modal::new(egui::Id::new("close_after_saves")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("Saving");
            for saving in self.loader.saves() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(saving_label(saving));
                });
            }
            ui.label("Gausswerk will close when it's done.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                close_anyway = ui
                    .button("Close anyway")
                    .on_hover_text("Stop saving: the file stays as it was")
                    .clicked();
                stay = ui.button("Don't close").clicked();
            });
        });
        if close_anyway {
            // The targets stay as they were.
            self.loader.abandon_saves();
            self.project.close_after_saves = false;
            self.project.close_confirmed = true;
        } else if stay || modal.should_close() {
            // Escape or a click beside the dialog stays too; the saves go on.
            self.project.close_after_saves = false;
        }
    }

    /// The window title: the file, marked while there are unsaved changes.
    pub(super) fn update_title(&mut self, ctx: &egui::Context) {
        let mut title = match &self.document {
            Some(_) => format!(
                "{}{} — ",
                self.project.file_name,
                if self.has_unsaved_changes() {
                    " •"
                } else {
                    ""
                }
            ),
            None => String::new(),
        };
        // Sizes would change the title every frame: just the name.
        if let Some(saving) = self.loader.saves().first() {
            title += &format!("Saving {}… — ", saving.name);
        }
        title += &super::about::app_title();
        if title != self.project.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.project.title = title;
        }
    }

    /// The dialog asking whether to save unsaved changes.
    pub(super) fn unsaved_prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.project.unsaved_prompt else {
            return;
        };
        let what = match &prompt.action {
            AfterPrompt::Open(loaded) => format!("opening {}", loaded.name),
            AfterPrompt::CloseScene => "closing it".to_owned(),
            AfterPrompt::Quit => "quitting".to_owned(),
        };
        let saving = prompt.saving;
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::new("unsaved_changes")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("Unsaved changes");
            if saving {
                for saving in self.loader.saves() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(saving_label(saving));
                    });
                }
                return;
            }
            ui.label(format!(
                "{} has changes that aren't saved in a project. Save them before {what}?",
                self.project.file_name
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
                    && let Some(prompt) = &mut self.project.unsaved_prompt
                {
                    if matches!(prompt.action, AfterPrompt::Quit) {
                        // Like quitting during any other save.
                        self.project.unsaved_prompt = None;
                        self.project.close_after_saves = true;
                    } else {
                        prompt.saving = true;
                    }
                }
            }
            Some(Answer::Discard) => {
                if let Some(prompt) = self.project.unsaved_prompt.take() {
                    self.after_prompt(prompt.action);
                }
            }
            Some(Answer::Cancel) => self.project.unsaved_prompt = None,
            None => {}
        }
    }

    /// Replaces the scene with a project's, with its camera and settings.
    /// `path`: where Save Project writes it back (`None` for a format other
    /// than Gausswerk's own).
    pub(super) fn open_project(
        &mut self,
        name: String,
        path: Option<std::path::PathBuf>,
        scene: Scene,
    ) {
        let Scene {
            document,
            environment,
            camera,
            view,
            lighting,
        } = scene;
        // A format that kept a share of what it read would keep the
        // document from ever being edited.
        let Ok(document) = Arc::try_unwrap(document) else {
            self.notify(
                Notice::Info,
                format!("{name}: the format kept the scene it read; not opened"),
            );
            return;
        };
        if let Some(view) = view {
            self.shared.view_settings = view;
        }
        if let Some(lighting) = lighting {
            self.shared.lighting = lighting;
        }
        self.set_document(name, document);
        // After `set_document`, which frames the scene.
        if let Some(camera) = camera {
            apply_camera(&camera, &mut self.camera);
        }
        self.set_environment(environment);
        self.project.path = path;
    }
}

/// "Saving scene.spz… 120 MB", for a file being written.
pub(super) fn saving_label(saving: &Saving) -> String {
    let written = saving.written();
    if written == 0 {
        format!("Saving {}…", saving.name)
    } else {
        format!("Saving {}… {}", saving.name, format_bytes(written))
    }
}

/// A size in bytes, rounded for people.
fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1_000_000.0;
    let mb = bytes as f64 / MB;
    if mb >= 1000.0 {
        format!("{:.2} GB", mb / 1000.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// The last component of a path.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
