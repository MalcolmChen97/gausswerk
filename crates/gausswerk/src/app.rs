//! [`GausswerkApp`]: the document and its history, the plugins, the
//! renderers, and the frame that lays the panels out around the viewport.
//! Each module below holds one part of it.

mod about;
mod axes_editor;
mod column;
#[cfg(test)]
mod conventions;
mod dialogs;
mod edit;
mod environment;
mod folding;
mod frame;
mod jobs;
mod licenses;
mod menu_bar;
mod menus;
mod orientation;
mod palette;
mod persisted;
mod picking;
pub(crate) mod plugins;
mod preferences;
mod project;
mod properties;
mod rail;
mod readbacks;
#[cfg(feature = "wasm-plugins")]
mod sandboxed;
mod selecting;
mod selection_ui;
mod shared;
mod target;
mod toasts;
mod tool_commands;
mod tool_keys;
mod toolbar;
mod viewport_tab;
mod welcome;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use eframe::{egui, egui_wgpu};
use glam::Mat4;
use gw_core::environment::HdrImage;
use gw_core::faces::FaceCounts;
use gw_core::lighting::LightingSettings;
use gw_core::mesh::Id;
use gw_core::soft::SoftField;
use gw_core::{DepthLimit, Document, Edit, History, SplatCloud, StateCounts};
use gw_plugin_api::{Answer, AppEvent, Asker, Busy, CameraMove, RequestId, ToolAction};
use gw_render::{
    FaceSubset, GpuSplats, GridRenderer, OrbitCamera, SceneRenderer, SplatRenderer, ViewportTarget,
};

use crate::lighting;
use crate::loader::{Content, JobResult, LoadMode, Loaded, Loader};
use crate::theme::Theme;
use crate::viewport::{Navigation, ViewportResources};
use crate::walk::Walk;
use toasts::Notice;

pub struct GausswerkApp {
    registry: gw_plugin_api::Registry,
    /// The plugins' settings as loaded, kept for plugins this build lacks.
    plugin_settings: BTreeMap<String, String>,
    /// What the user said about sandboxed plugins' rights (kept in builds
    /// without them too).
    plugin_approvals: plugins::Approvals,
    /// The sandboxed plugins found at start-up, loaded or waiting.
    #[cfg(feature = "wasm-plugins")]
    sandboxed: sandboxed::SandboxedPlugins,
    /// `None` if wgpu is unavailable or can't run the splat pipeline (e.g. WebGL).
    render_state: Option<egui_wgpu::RenderState>,
    loader: Loader,
    /// The background job (filling holes, baking a mesh), if one runs.
    jobs: jobs::Jobs,
    /// Shared with a project save while one is written (see
    /// [`GausswerkApp::is_saving`]); edits take it with `Arc::get_mut`.
    document: Option<Arc<Document>>,
    history: History,
    camera: OrbitCamera,
    /// Right-drag walking (Tab): its options and its collision grid.
    walk: Walk,
    /// Mouse look smoothing, cursor locking and speed preferences.
    navigation: Navigation,
    /// What tools and panels see of the app ([`shared::Shared::context`]).
    shared: shared::Shared,
    /// The environment loaded, one being captured from the splats, and what
    /// relighting with it needs.
    environment: environment::EnvironmentState,
    /// The lighting a file opened as a new scene starts with: the last
    /// scene's, kept between sessions (a project has its own).
    new_scene_lighting: LightingSettings,
    /// The environment map a file opened as a new scene starts with: the
    /// last scene's, or one read without a scene (`None`: the default sky).
    new_scene_environment: Option<Arc<HdrImage>>,
    /// What the active tool previews this frame (`shared.tool_preview`
    /// next frame).
    next_tool_preview: Option<Mat4>,
    theme: Theme,
    /// The column beside the viewport.
    column: column::Column,
    /// Files opened and projects saved, most recent first, for the welcome
    /// screen and File → Open Recent (natively).
    recent_files: Vec<std::path::PathBuf>,
    /// The welcome screen's logo, drawn for a size in pixels.
    welcome_logo: Option<(u32, egui::TextureHandle)>,
    /// Index into `registry.tools_mut()`; `None` = plain navigation.
    active_tool: Option<usize>,
    /// For each tool key, the tool picked with it (or otherwise) last.
    last_on_key: HashMap<egui::Key, usize>,
    /// A section to unfold next frame, by title: it was asked for (from the
    /// palette or a plugin).
    reveal_section: Option<String>,
    /// The section open in the context area, per kind of object.
    open_sections: properties::OpenSections,
    /// The selection stroke being made, and what's kept between strokes.
    selecting: selecting::Selecting,
    /// Histograms and per-splat values plugins asked for, going out to the
    /// GPU or read back.
    readbacks: readbacks::Readbacks,
    /// What plugins draw in the 3D scene this frame, gathered while the
    /// viewport runs them and drawn with the frame.
    scene_painter: gw_plugin_api::ScenePainter,
    /// Finding the surface point at a pixel, for focus or a tool, and the
    /// camera turning to a focused point.
    picking: picking::Picking,
    /// Actions from tools and panels, applied once all panels have been drawn.
    frame_actions: Vec<ToolAction>,
    /// What transform tools act on this frame, and the selection's axes.
    target: target::Target,
    /// The viewport's rectangle, the press held in it, and where the view
    /// is drawn this frame.
    viewport: viewport_tab::ViewportTab,
    /// The document revision `shared.counts` and `meshes.drawn_faces` were
    /// taken at.
    counted_revision: Option<u64>,
    /// What happened since the plugins were last told
    /// ([`Self::deliver_events`]).
    events: Vec<AppEvent>,
    /// What the GPU's mesh cache and the face highlights were last made
    /// from.
    meshes: frame::MeshCaches,
    /// Soft selection's field around the selection, and what it was made
    /// for.
    soft_field: Option<(SoftFieldKey, Arc<SoftField>)>,
    /// The scene's file and whether it's saved, and quitting with unsaved
    /// work.
    project: project::ProjectState,
    /// Only the viewport is shown: the top bar and column are hidden (View →
    /// Hide Panels, Ctrl+Space).
    panels_hidden: bool,
    /// Which of the Help menu's windows are open.
    windows: about::HelpWindows,
    /// The command palette (Ctrl+K or Ctrl+Shift+P).
    palette: palette::Palette,
    /// The command or page open in the column's context area.
    dialogs: dialogs::Dialogs,
    /// Notices at the viewport's corner.
    toasts: toasts::Toasts,
    /// Asks the user for places in the file system; tests answer
    /// themselves.
    pickers: Pickers,
    /// The last thing said (a notice, a remark, what a file holds), shown
    /// on the viewport while no file is open.
    status: String,
    /// What the scene holds, as last shown in `status`, and the SH degree
    /// of the splats on the GPU.
    summary: String,
    sh_degree: u32,
}

/// What a soft selection field was made for: it's made again when any of
/// it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SoftFieldKey {
    document: Id,
    revision: u64,
    /// The radius's bits, so that equal means the same radius exactly.
    radius_bits: u32,
}

/// Range of the field-of-view setting, in degrees (vertical).
const MIN_FOV_DEGREES: f32 = 10.0;
const MAX_FOV_DEGREES: f32 = 120.0;

const OPEN: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
const SAVE_PROJECT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
/// Hides the panels, leaving the viewport, or shows them again.
pub(crate) const HIDE_PANELS: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Space);
/// Opens Preferences (Edit → Preferences).
const PREFERENCES: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Comma);
const SAVE_PROJECT_AS: egui::KeyboardShortcut = egui::KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    egui::Key::S,
);

/// Closes the scene (File → Close). None on the web: browsers keep Ctrl+W
/// to close the tab, and the page never sees it.
fn close_shortcut() -> Option<egui::KeyboardShortcut> {
    #[cfg(target_arch = "wasm32")]
    return None;
    #[cfg(not(target_arch = "wasm32"))]
    Some(egui::KeyboardShortcut::new(
        egui::Modifiers::COMMAND,
        egui::Key::W,
    ))
}

/// How a job ended, for [`GausswerkApp::report_job`].
struct JobEnd {
    notice: Notice,
    message: String,
    /// The document's revision after its edit, if it made one.
    edited: Option<u64>,
    /// The command whose run it was, by title, if it failed.
    failed_command: Option<String>,
}

impl GausswerkApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // The welcome screen says how to open one.
        let mut status = String::from("No file open.");

        let render_state = cc.wgpu_render_state.clone().filter(|rs| {
            let info = rs.adapter.get_info();
            log::info!("wgpu backend: {:?} on {}", info.backend, info.name);
            let supported = SplatRenderer::is_supported(&rs.device);
            if !supported {
                status = "This GPU backend lacks storage buffers; splats can't be shown. \
                          In a browser, use one with WebGPU support."
                    .into();
            }
            supported
        });
        if let Some(rs) = &render_state {
            // Drawn into a float target, then onto the surface: see
            // `ViewportTarget` for why.
            let format = ViewportTarget::FORMAT;
            let renderer = SplatRenderer::new(&rs.device, format);
            let scene = SceneRenderer::new(&rs.device, &rs.queue, format);
            let grid = GridRenderer::new(&rs.device, format, renderer.occluder_layout());
            let target = ViewportTarget::new(&rs.device, rs.target_format);
            rs.renderer
                .write()
                .callback_resources
                .insert(ViewportResources {
                    renderer,
                    splats: None,
                    scene,
                    grid,
                    target,
                    ctx: cc.egui_ctx.clone(),
                });
        }

        // Read first: sandboxed plugins start only with the rights the user
        // allowed them.
        let mut saved = persisted::load(cc.storage);
        #[cfg_attr(
            not(all(feature = "wasm-plugins", not(target_arch = "wasm32"))),
            expect(unused_mut, reason = "only native sandboxed plugins add approvals")
        )]
        let mut plugin_approvals = saved
            .as_mut()
            .and_then(|s| s.plugin_approvals.0.take())
            .unwrap_or_default();
        #[cfg_attr(
            not(all(feature = "wasm-plugins", not(target_arch = "wasm32"))),
            expect(
                unused_mut,
                reason = "only the native app registers sandboxed plugins before it starts"
            )
        )]
        let mut registry = plugins::registry();
        #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
        let sandboxed =
            sandboxed::SandboxedPlugins::load_from_folder(&mut registry, &mut plugin_approvals);
        // On the web they're read from storage in the background, and
        // registered as they start.
        #[cfg(all(feature = "wasm-plugins", target_arch = "wasm32"))]
        let sandboxed = sandboxed::SandboxedPlugins::load_from_storage(&cc.egui_ctx);

        // Not in tests, whose arguments are the test runner's.
        #[cfg_attr(
            any(target_arch = "wasm32", test),
            expect(
                unused_mut,
                reason = "only the native app opens a file named on its command line"
            )
        )]
        let mut loader = Loader::new(crate::loader::Formats::of(&registry));
        #[cfg(not(any(target_arch = "wasm32", test)))]
        let opening = std::env::args_os().nth(1);
        #[cfg(not(any(target_arch = "wasm32", test)))]
        if let Some(path) = &opening {
            loader.load_path(&cc.egui_ctx, path.into(), LoadMode::Open);
        }

        let mut app = Self {
            registry,
            plugin_settings: BTreeMap::new(),
            plugin_approvals,
            #[cfg(feature = "wasm-plugins")]
            sandboxed,
            render_state,
            loader,
            jobs: jobs::Jobs::default(),
            document: None,
            history: History::default(),
            camera: OrbitCamera::default(),
            walk: Walk::default(),
            navigation: Navigation::default(),
            shared: shared::Shared::default(),
            environment: environment::EnvironmentState::default(),
            new_scene_lighting: LightingSettings::default(),
            new_scene_environment: None,
            next_tool_preview: None,
            theme: Theme::default(),
            column: column::Column::default(),
            recent_files: Vec::new(),
            welcome_logo: None,
            active_tool: None,
            last_on_key: HashMap::new(),
            reveal_section: None,
            open_sections: Default::default(),
            selecting: selecting::Selecting::default(),
            readbacks: readbacks::Readbacks::default(),
            scene_painter: gw_plugin_api::ScenePainter::new(1.0),
            picking: picking::Picking::default(),
            frame_actions: Vec::new(),
            target: target::Target::default(),
            viewport: viewport_tab::ViewportTab::default(),
            counted_revision: None,
            events: Vec::new(),
            meshes: frame::MeshCaches::default(),
            soft_field: None,
            project: project::ProjectState::default(),
            windows: about::HelpWindows::default(),
            panels_hidden: false,
            palette: palette::Palette::default(),
            dialogs: dialogs::Dialogs::default(),
            toasts: toasts::Toasts::default(),
            pickers: Pickers {
                folder: Box::new(pick_folder),
                #[cfg(not(target_arch = "wasm32"))]
                save: Box::new(pick_save),
            },
            status,
            summary: String::new(),
            sh_degree: 0,
        };
        if let Some(saved) = saved {
            app.restore(saved);
        }
        // The last session's environment map, unless a file is opening: a
        // project's own map would race it.
        #[cfg(not(any(target_arch = "wasm32", test)))]
        if opening.is_none() {
            app.reload_environment(&cc.egui_ctx);
        }
        app.active_tool = app.rest_tool();
        // Sets the fonts too, the icon font among them.
        app.theme.apply(&cc.egui_ctx);
        app
    }

    /// Runs `f` on the uploaded splats, if any.
    fn with_gpu_splats<R>(
        &self,
        f: impl FnOnce(&mut GpuSplats, &egui_wgpu::RenderState) -> R,
    ) -> Option<R> {
        let rs = self.render_state.as_ref()?;
        let mut renderer = rs.renderer.write();
        let splats = renderer
            .callback_resources
            .get_mut::<ViewportResources>()?
            .splats
            .as_mut()?;
        Some(f(splats, rs))
    }

    fn receive_files(&mut self) {
        while let Some(result) = self.loader.poll() {
            match result {
                JobResult::Loaded(Ok(loaded)) => {
                    // Replacing unsaved work waits for the user's answer.
                    if self.replaces_scene(&loaded) && self.has_unsaved_changes() {
                        self.ask_about_unsaved(project::AfterPrompt::Open(loaded));
                    } else {
                        self.apply_loaded(*loaded);
                    }
                }
                JobResult::Saved(Ok(path)) => self.notify(Notice::Done, format!("Saved {path}")),
                JobResult::ProjectSaved(result) => self.project_saved(result),
                // An empty message means the dialog was cancelled.
                JobResult::Loaded(Err(msg)) | JobResult::Saved(Err(msg)) if msg.is_empty() => {}
                JobResult::Saved(Err(msg)) => self.save_failed(msg),
                JobResult::Loaded(Err(msg)) => {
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
            Content::Environment(_) => false,
            Content::Project { .. } => true,
            Content::Splats { .. } | Content::Mesh(_) => {
                loaded.mode != LoadMode::Import || self.document.is_none()
            }
        }
    }

    /// Opens or imports a loaded file.
    fn apply_loaded(&mut self, loaded: Loaded) {
        let import = loaded.mode == LoadMode::Import && self.document.is_some();
        if !import
            && !matches!(loaded.content, Content::Environment(_))
            && let Some(path) = &loaded.path
        {
            self.remember_file(path.clone());
        }
        match loaded.content {
            Content::Splats { cloud, antialiased } => {
                // The file says it was trained with anti-aliasing; without
                // that, there's no way to tell, so keep the user's choice.
                if antialiased {
                    self.shared.view_settings.mip_filter = true;
                }
                if import {
                    self.import_layer(loaded.name, cloud);
                } else {
                    self.set_cloud(loaded.name, cloud);
                }
            }
            Content::Mesh(scene) => {
                let layer = self.mesh_layer(&loaded.name, scene);
                if import {
                    self.import_mesh_layer(loaded.name, layer);
                } else {
                    self.new_scene(loaded.name, Document::with_layer(layer));
                }
            }
            Content::Environment(image) => self.load_environment(image, loaded.path),
            // Projects always replace the scene.
            Content::Project { scene, native } => {
                let path = loaded.path.filter(|_| native);
                self.open_project(loaded.name, path, *scene);
            }
        }
    }

    /// Replaces the scene with `cloud`.
    fn set_cloud(&mut self, name: String, cloud: SplatCloud) {
        let layer_name = edit::file_stem(&name).to_owned();
        self.new_scene(name, Document::new(cloud, layer_name));
    }

    /// Replaces the scene with `doc`, a file that isn't a project, lit as
    /// the scene it replaces was.
    fn new_scene(&mut self, name: String, mut doc: Document) {
        doc.set_lighting(self.scene_lighting().clone());
        doc.set_environment(self.scene_environment().cloned());
        self.set_document(name, doc);
    }

    /// The scene's lighting, as the document has it (or, without one, as a
    /// new scene would start).
    pub(super) fn scene_lighting(&self) -> &LightingSettings {
        self.document
            .as_ref()
            .map_or(&self.new_scene_lighting, |doc| doc.lighting())
    }

    /// The lighting to draw with: the scene's, or as a section previews it
    /// while one of its sliders is dragged.
    pub(super) fn lighting(&self) -> &LightingSettings {
        self.shared
            .lighting_preview
            .as_ref()
            .unwrap_or_else(|| self.scene_lighting())
    }

    /// The scene's environment map, as the document has it (or, without
    /// one, as a new scene would start); `None`: the default sky.
    pub(super) fn scene_environment(&self) -> Option<&Arc<HdrImage>> {
        self.document
            .as_ref()
            .map_or(self.new_scene_environment.as_ref(), |doc| doc.environment())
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
        if reloaded || self.document.is_none() {
            self.status = format!("Environment: {}", image.name);
            self.new_scene_environment = Some(image);
        } else if let Some(why) = self.busy().why_no_edit() {
            self.notify(Notice::Info, format!("{} not loaded: {why}", image.name));
        } else {
            self.status = format!("Environment: {}", image.name);
            let environment = Some(image);
            self.edit("Load Environment", Edit::SetEnvironment { environment });
        }
    }

    /// Hands the renderer the scene's environment map when it changed (an
    /// edit, an undo, another scene).
    fn sync_environment(&mut self) {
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

    /// Replaces the scene with `doc`, framing it in view.
    fn set_document(&mut self, name: String, doc: Document) {
        if let Some((center, radius)) = edit::scene_sphere(&doc, None) {
            self.camera.frame_sphere(center, radius);
        }
        if let Some(old) = &self.document {
            self.new_scene_lighting = old.lighting().clone();
            self.new_scene_environment = old.environment().cloned();
        }
        // Before the new scene is uploaded, so the GPU doesn't hold both.
        self.forget_scene();
        // Just opened: nothing to save yet.
        self.project.saved = Some((doc.id(), doc.revision()));
        self.document = Some(Arc::new(doc));
        self.events.push(AppEvent::Opened { name: name.clone() });
        self.project.file_name = name;
        // There's no GPU copy now, so `sync_gpu` uploads all of it.
        self.sync_gpu();
    }

    /// Closes the scene, back to the welcome screen, without asking (File →
    /// Close asks about unsaved changes first: [`Self::close_scene`]).
    fn clear_scene(&mut self) {
        if self.document.is_some() {
            self.events.push(AppEvent::Closed);
        }
        self.forget_scene();
        if let Some(doc) = self.document.take() {
            self.new_scene_lighting = doc.lighting().clone();
            self.new_scene_environment = doc.environment().cloned();
        }
        self.project.saved = None;
        self.project.file_name.clear();
        self.summary.clear();
        self.status = "No file open.".into();
    }

    /// Lets go of what the app keeps about the scene: its jobs, undo
    /// history, GPU copy and what was worked out from it.
    fn forget_scene(&mut self) {
        // A job's edit wouldn't fit another scene.
        self.jobs.cancel();
        edit::drop_gpu_copy(self.render_state.as_ref());
        self.history.clear();
        self.selecting.clear();
        self.shared.histograms = None;
        self.target.clear();
        self.shared.counts = StateCounts::default();
        self.counted_revision = None;
        self.meshes.clear();
        self.shared.face_counts = FaceCounts::default();
        self.soft_field = None;
        self.project.path = None;
    }

    /// Applies an edit through the undo history, or says why it couldn't.
    /// Returns whether it changed the document.
    fn apply_edit(&mut self, named: gw_core::Named) -> bool {
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            return false;
        };
        let name = named.name.clone();
        // Selecting (or selecting nothing) hands the active object back to
        // its layer when it's a part of one, a node or a crop volume, and
        // a measurement or the Scene to the active layer, where the
        // selection lies: Move then moves the selection, and the outline
        // and handles of what it no longer moves go (`docs/ux-grammar.md`).
        if only_selects(&named.edit)
            && let Some(object) = self.shared.active_object
            && !matches!(object, gw_plugin_api::ActiveObject::Layer(_))
        {
            let layer = object.layer().unwrap_or(doc.active_layer());
            self.shared.active_object = Some(gw_plugin_api::ActiveObject::Layer(layer));
        }
        match self.history.apply(doc, named) {
            Ok(true) => {
                self.events.push(AppEvent::Edited { name });
                true
            }
            Ok(false) => false,
            Err(e) => {
                self.notify(Notice::Error, format!("{name} not done: {e}"));
                false
            }
        }
    }

    /// [`Self::apply_edit`] if edits can run now; else the instructions
    /// flash, if editing is paused. Whether it changed the document.
    fn edit_if_free(&mut self, named: gw_core::Named) -> bool {
        if self.can_edit() {
            self.apply_edit(named)
        } else {
            self.refused_edit();
            false
        }
    }

    /// Applies `edit`, made against the document as it is now, as one undo
    /// step named `name` (see [`Self::apply_edit`]).
    fn edit(&mut self, name: impl Into<String>, edit: Edit) -> bool {
        let Some(doc) = &self.document else {
            return false;
        };
        let named = gw_core::Named::new(name, edit, doc);
        self.apply_edit(named)
    }

    /// Records the walk scale (the slider's or the wheel's) as the document's
    /// `units_per_meter`, so it's saved with the project and isn't guessed
    /// again. Returns `false` if it has to wait (see [`Self::can_edit`]).
    fn commit_units_per_meter(&mut self) -> bool {
        if !self.can_edit() {
            return false;
        }
        let new = Some(self.walk.settings.units_per_meter);
        let old = self.document.as_ref().and_then(|doc| doc.units_per_meter());
        if old != new {
            self.edit("Set Units", Edit::SetUnits { per_meter: new });
        }
        true
    }

    /// Soft selection's field around the selection if it applies now: on,
    /// with a tool that uses it, and something selected. Made again when
    /// the document or the radius changes.
    fn soft_field(&mut self) -> Option<Arc<SoftField>> {
        let settings = self.shared.transform_settings;
        let uses = !self.target.editing_axes
            && self
                .active_tool
                .is_some_and(|i| self.registry.tools_mut()[i].shared_options().soft_selection);
        let selected = self.shared.counts.selected > 0 || self.shared.face_counts.selected > 0;
        let doc = self
            .document
            .as_ref()
            .filter(|_| settings.soft && uses && selected);
        let Some(doc) = doc else {
            self.soft_field = None;
            return None;
        };
        let key = SoftFieldKey {
            document: doc.id(),
            revision: doc.revision(),
            radius_bits: settings.soft_radius.to_bits(),
        };
        if let Some((k, field)) = &self.soft_field
            && *k == key
        {
            return Some(Arc::clone(field));
        }
        let field = Arc::new(SoftField::around_selection(doc, settings.soft_radius)?);
        self.soft_field = Some((key, Arc::clone(&field)));
        Some(field)
    }

    /// Edits wait for an in-flight selection, which was computed against the
    /// current state, and for a background job, whose edit will be made
    /// against the document it started from.
    fn can_edit(&self) -> bool {
        self.document.is_some() && self.busy().allows_edits()
    }

    /// What keeps edits from running now, for the plugins'
    /// [`gw_plugin_api::EditorContext`].
    fn busy(&self) -> Busy {
        Busy {
            selection: self.selecting.pending.is_some(),
            job: self.jobs.running().map(|(name, _)| name.to_owned()),
            saving: self.is_saving(),
            preview: self.viewport.preview.clone(),
        }
    }

    /// What keeps the active tool's edits from running: what keeps
    /// anyone's, but its own preview.
    fn tool_busy(&self) -> Busy {
        Busy {
            preview: None,
            ..self.busy()
        }
    }

    /// Whether the active tool's edits run now: as [`Self::can_edit`], but
    /// its own preview doesn't stop them. Other edits that get this far
    /// came from the tool, as the others' contexts drop theirs meanwhile
    /// ([`gw_plugin_api::Busy::preview`]).
    fn tool_can_edit(&self) -> bool {
        self.document.is_some() && self.tool_busy().allows_edits()
    }

    /// The lighting the viewport renders with: the scene's, on the theme's
    /// background.
    fn viewport_lighting(&self) -> gw_render::Lighting {
        let mut lighting = lighting::to_render(self.lighting(), self.camera.up);
        let (bottom, top) = self.theme.viewport_background();
        let srgb = |c: [u8; 3]| c.map(|v| f32::from(v) / 255.0);
        lighting.background_color = srgb(bottom);
        lighting.background_top = srgb(top);
        lighting
    }

    /// That editing is paused, and why, if it is: a job runs or a project
    /// is being saved (not the moment a selection takes, nor a command's
    /// preview, whose panel says so). The instructions say it.
    fn paused(&self) -> Option<String> {
        self.document.as_ref()?;
        if let Some((name, _)) = self.jobs.running() {
            Some(format!("Editing is paused while {name} runs."))
        } else {
            self.is_saving()
                .then(|| "Editing is paused while the project is saved.".to_owned())
        }
    }

    /// A key or click that would have changed the scene was held back: the
    /// instructions, which say editing is paused, flash, if it is; while a
    /// command's preview holds the scene, a remark says to apply or cancel
    /// it first. (Not for the moment a GPU selection takes: it ends by
    /// itself.)
    fn refused_edit(&mut self) {
        if self.paused().is_some() {
            self.viewport.flash = true;
        } else if self.viewport.preview.is_some()
            && let Some(why) = self.why_no_edit()
        {
            self.say(why);
        }
    }

    /// Why [`Self::can_edit`] is false, for disabled items' tooltips.
    fn why_no_edit(&self) -> Option<String> {
        if self.document.is_none() {
            Some("Open a file first.".into())
        } else {
            self.busy().why_no_edit()
        }
    }

    /// Whether a project save is writing the document, which then can't
    /// change until it's done.
    fn is_saving(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| Arc::strong_count(doc) > 1)
    }

    /// Advances the running job; once it has ended, makes its edit, then
    /// hands its result back to its plugin. Returns how it ended.
    fn poll_job(&mut self, ctx: &egui::Context) -> Option<JobEnd> {
        // A finished job's edit waits until a project save has let go of
        // the document.
        if self.is_saving() {
            return None;
        }
        // The job running while the open command's run waits for its result
        // is the run's: noted before it can end.
        if let (Some(title), false) = (self.dialogs.command(), self.dialogs.applied())
            && self.dialogs.has_run()
        {
            self.jobs.note_command(title);
        }
        let finished = self.jobs.poll(ctx, self.render_state.as_ref())?;
        let mut edited = None;
        if let Some(named) = finished.edit
            && self.apply_edit(named)
        {
            edited = self.document.as_ref().map(|doc| doc.revision());
        }
        if let Some(hand_back) = finished.hand_back {
            hand_back();
        }
        Some(JobEnd {
            notice: finished.notice,
            message: finished.message,
            edited,
            failed_command: finished.failed_command,
        })
    }

    /// Says how a job ended: in a toast (with Undo for its edit), or in
    /// the header of the command panel it ran from. A command's failed run
    /// shows in its panel too, which then offers to try again; once the
    /// panel is closed, its toast offers to adjust it.
    fn report_job(&mut self, end: JobEnd) {
        let failed_here = end
            .failed_command
            .as_deref()
            .is_some_and(|title| self.dialogs.command() == Some(title));
        if failed_here {
            self.dialogs.failed = Some(end.message.clone());
        }
        let toasted = if end.edited.is_none() {
            // A run that made no edit (a file saved, nothing found to do)
            // has no result in the document for its panel's header to
            // read: the panel is set up again, and the toast says it.
            self.status.clone_from(&end.message);
            self.toasts.push(end.notice, end.message);
            true
        } else {
            self.toast(end.notice, end.message)
        };
        if !toasted {
            return;
        }
        if let Some(revision) = end.edited {
            self.toasts.offer(toasts::Offer::Undo(revision));
        } else if let Some(title) = end.failed_command.filter(|_| !failed_here) {
            self.toasts.offer(toasts::Offer::Adjust(title));
        }
    }

    /// The top bar, the column and the viewport, the bar framed by
    /// `menu_margin` in the Floating theme.
    fn panels_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, menu_margin: egui::Margin) {
        let mut menu = egui::Panel::top("menu");
        if let Some(frame) = self.theme.bar_frame(ui.style(), menu_margin) {
            menu = menu.frame(frame);
        }
        menu.show(ui, |ui| self.menu_bar(ui, ctx));

        if self.column_shown() {
            self.column_panel(ui);
        }
        // The rest, up to the column's card: what floats over it keeps
        // `EDGE_MARGIN` from its edges, the same gap as the column's.
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.viewport_tab(ui));
    }

    /// The column, at the right. In the Floating theme it's a card a gap
    /// from the window's edge and the bars, over the viewport's backdrop; in
    /// the others it sits against them, a line from the viewport.
    fn column_panel(&mut self, ui: &mut egui::Ui) {
        let gap = if self.theme.floating() {
            Theme::floating_gap()
        } else {
            0
        };
        egui::Panel::right("column")
            .resizable(true)
            .show_separator_line(!self.theme.floating())
            .default_size(300.0)
            .size_range(240.0..=640.0)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                top: gap,
                bottom: gap,
                right: gap,
                left: 0,
            }))
            .show(ui, |ui| self.column_ui(ui));
    }

    /// Hides the top bar and column, leaving the viewport (with its rail and
    /// options bar), or shows them again.
    pub(super) fn toggle_panels(&mut self, ctx: &egui::Context) {
        self.panels_hidden ^= true;
        // Say how to get them back (the top bar is gone too), in a toast
        // that goes once they're back.
        let keys = ctx.format_shortcut(&HIDE_PANELS);
        let message = format!("Panels hidden. {keys} shows them again.");
        if self.panels_hidden {
            self.toasts.push(Notice::Info, message);
        } else {
            self.toasts.dismiss(&message);
        }
    }

    /// Shows `message` as a toast, and keeps it as the last thing said.
    /// What a command's run made goes in its panel's header instead.
    pub(super) fn notify(&mut self, notice: Notice, message: impl Into<String>) {
        self.toast(notice, message);
    }

    /// [`Self::notify`], true if a toast says it (not the header of a
    /// command's panel, [`dialogs::Dialogs::claim_result`]).
    fn toast(&mut self, notice: Notice, message: impl Into<String>) -> bool {
        self.status = message.into();
        if notice == Notice::Done && self.dialogs.claim_result(&self.status) {
            return false;
        }
        self.toasts.push(notice, self.status.clone());
        true
    }

    /// Says `message` in passing (a plugin's remark, what a click found),
    /// in the one toast for remarks, and keeps it as the last thing said;
    /// what a command's run made goes in its panel's header instead.
    pub(super) fn say(&mut self, message: impl Into<String>) {
        self.status = message.into();
        if !self.dialogs.claim_result(&self.status) {
            self.toasts.remark(self.status.clone());
        }
    }

    /// Answers those who asked to hear when a job ends
    /// ([`gw_plugin_api::Request::JobEnded`]), for each job that has: after
    /// its edit and hand-back, which [`Self::poll_job`] makes as it ends.
    fn answer_ended_jobs(&mut self) {
        let waiting = std::mem::take(&mut self.jobs.waiting);
        for (handle, asker, id) in waiting {
            match handle.outcome() {
                Some(outcome) => self.answer(asker, id, Answer::Job(outcome)),
                None => self.jobs.waiting.push((handle, asker, id)),
            }
        }
    }

    /// Hands `answer` to the tool or panel that asked for it, with an editor
    /// context like a panel's. One for a tool that's no longer active is
    /// dropped ([`gw_plugin_api::Tool::answered`]).
    fn answer(&mut self, asker: Asker, id: RequestId, answer: Answer) {
        let camera = self.camera_focus();
        let target = self.transform_target();
        let busy = self.busy();
        let active = self.active_tool;
        let (Some(doc), Some(target)) = (&self.document, target) else {
            return;
        };
        let mut ctx = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        ctx.set_asker(Some(asker));
        match asker {
            Asker::Tool(i) if active == Some(i) => {
                if let Some(tool) = self.registry.tools_mut().get_mut(i) {
                    tool.answered(id, answer, &mut ctx);
                }
            }
            Asker::Tool(_) => {}
            Asker::Panel(i) => {
                if let Some(panel) = self.registry.panels_mut().get_mut(i) {
                    panel.answered(id, answer, &mut ctx);
                }
            }
            Asker::Hook(i) => {
                if let Some(hook) = self.registry.frame_hooks_mut().get_mut(i) {
                    hook.answered(id, answer, &mut ctx);
                }
            }
        }
    }

    /// Calls the plugins' frame hooks with an editor context like a menu
    /// item's, if a document is loaded.
    fn run_frame_hooks(&mut self, ui: &egui::Context) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
            return;
        };
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        for (i, hook) in self.registry.frame_hooks_mut().iter_mut().enumerate() {
            editor.set_asker(Some(Asker::Hook(i)));
            hook.frame(ui, &mut editor);
        }
    }

    /// Undoes the active tool's last step if it has a pending edit (like a
    /// lattice being bent), else the last document edit.
    fn undo(&mut self) {
        if !self.active_tool_mut().is_some_and(|t| t.undo()) {
            self.undo_document();
        }
    }

    fn redo(&mut self) {
        if !self.active_tool_mut().is_some_and(|t| t.redo()) {
            self.redo_document();
        }
    }

    fn undo_document(&mut self) {
        if !self.can_edit() {
            self.refused_edit();
        } else if let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) {
            undo_in(&mut self.history, doc, &mut self.events);
            self.follow_selection();
        }
    }

    fn redo_document(&mut self) {
        if !self.can_edit() {
            self.refused_edit();
        } else if let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) {
            let name = self.history.redo_name().map(str::to_owned);
            if self.history.redo(doc)
                && let Some(name) = name
            {
                self.events.push(AppEvent::Redone { name });
            }
            self.follow_selection();
        }
    }

    /// Tells every tool, panel, menu item and frame hook what happened
    /// since the last call ([`AppEvent`]), whether or not it's shown.
    fn deliver_events(&mut self, ctx: &egui::Context) {
        if self.events.is_empty() {
            return;
        }
        let events = std::mem::take(&mut self.events);
        for tool in self.registry.tools_mut() {
            tool.on_events(&events);
        }
        for panel in self.registry.panels_mut() {
            panel.on_events(&events);
        }
        for item in self.registry.menu_items_mut() {
            item.on_events(&events);
        }
        for hook in self.registry.frame_hooks_mut() {
            hook.on_events(&events);
        }
        // What they do about them is in the next frame's `ui`s and
        // `update`s, which wouldn't come without input otherwise.
        ctx.request_repaint();
    }

    fn active_tool_mut(&mut self) -> Option<&mut dyn gw_plugin_api::Tool> {
        let i = self.active_tool?;
        Some(self.registry.tools_mut()[i].as_mut())
    }

    fn frame_scene(&mut self) {
        if let Some(doc) = &self.document
            && let Some((center, radius)) = edit::scene_sphere(doc, None)
        {
            self.camera.frame_sphere(center, radius);
        }
    }

    fn move_camera(&mut self, camera_move: CameraMove) {
        match camera_move {
            CameraMove::FrameScene => self.frame_scene(),
            CameraMove::FrameSelection if self.target.stats.is_some() => self.frame_selection(),
            CameraMove::FrameSelection => self.frame_scene(),
            CameraMove::ToggleProjection => self.camera.toggle_projection(),
            CameraMove::Look(side) => self.camera.look_from(orientation::direction(side)),
            CameraMove::Go(pose) => self.camera.set_pose(&pose),
        }
    }

    fn set_tool(&mut self, tool: Option<usize>) {
        if tool == self.active_tool {
            return;
        }
        // The tool a command with handles goes back to: the one before it,
        // unless that was one too.
        if self.dialogs.tool_command() != self.active_tool {
            self.dialogs.tool_before = self.active_tool;
        }
        // A handle on the document, so the tool can read it while borrowed.
        let doc = self.document.clone();
        if let Some(old) = self.active_tool_mut() {
            // Apply what the tool had pending rather than lose it; it can be undone.
            let pending = doc.and_then(|doc| old.take_pending(&doc));
            old.deactivate();
            // A stroke the tool won't finish now would keep the selection
            // busy for good. (A finished one is still read back and applied.)
            self.selecting.drop_unfinished();
            if let Some(named) = pending
                && self.tool_can_edit()
            {
                self.apply_edit(named);
            }
        }
        self.active_tool = tool;
        self.shared.active_tool = tool.map(|i| self.registry.tools_mut()[i].name().to_owned());
        self.events.push(AppEvent::ToolChanged {
            tool: self.shared.active_tool.clone(),
        });
        if let Some(i) = tool {
            let tool = &self.registry.tools_mut()[i];
            if let Some(key) = tool.shortcut() {
                self.last_on_key.insert(key, i);
            }
        }
    }

    /// Picks the tool named `name` (`EditorContext::set_tool`), or none.
    fn set_tool_named(&mut self, name: Option<&str>) {
        let Some(name) = name else {
            self.set_tool(None);
            return;
        };
        match self
            .registry
            .tools_mut()
            .iter()
            .position(|t| t.name() == name)
        {
            Some(i) => self.set_tool(Some(i)),
            None => log::warn!("no tool is named {name:?}: the active tool stays"),
        }
    }

    /// The tool a press of `key` (`back`: with Shift) picks among
    /// `sharing`, the tools on that key in strip order: the next one if one
    /// of them is active (the previous one with Shift), else the one used
    /// last.
    fn tool_on_key(&self, key: egui::Key, sharing: &[usize], back: bool) -> usize {
        match self
            .active_tool
            .and_then(|a| sharing.iter().position(|&i| i == a))
        {
            Some(at) => {
                let n = sharing.len();
                sharing[if back { (at + n - 1) % n } else { (at + 1) % n }]
            }
            None => self
                .last_on_key
                .get(&key)
                .copied()
                .filter(|i| sharing.contains(i))
                .unwrap_or(sharing[0]),
        }
    }

    /// The tool the app starts on: the strip's first selection tool (found
    /// by its group, as the app doesn't name plugins), or any tool in a build
    /// without one. `None` only when no tool is registered at all; the left
    /// button then moves the camera as the middle one does.
    fn rest_tool(&mut self) -> Option<usize> {
        let tools = self.registry.tools_mut();
        let select = tools
            .iter()
            .position(|t| t.role() == gw_plugin_api::Role::Select);
        select.or((!tools.is_empty()).then_some(0))
    }

    fn active_tool_name(&mut self) -> Option<String> {
        let i = self.active_tool?;
        Some(self.registry.tools_mut()[i].name().to_owned())
    }

    /// The Range depth limit to show in the viewport: while a selection tool
    /// that would use it is active (not while editing axes).
    fn shown_depth_range(&mut self) -> Option<[f32; 2]> {
        let DepthLimit::Range { near, far } = self.shared.selection_settings.depth else {
            return None;
        };
        let i = self.active_tool.filter(|_| !self.target.editing_axes)?;
        self.registry.tools_mut()[i]
            .shared_options()
            .depth_limit
            .then_some([near, far])
    }

    /// Mirrors edited document data to the GPU.
    fn sync_gpu(&mut self) {
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            return;
        };
        let dirty = doc.take_dirty();
        self.shared.sh_usage.mark(&dirty);
        // Every edit bumps the revision; some (like undoing a paste) change
        // the splat count, or only layers, without marking any splat.
        let edited = self.counted_revision != Some(doc.revision());
        if !edited && dirty.state.is_empty() && dirty.splats.is_empty() {
            return;
        }
        if edited {
            self.shared.counts = doc.state_counts();
            self.shared.face_counts = doc.face_counts();
            self.counted_revision = Some(doc.revision());
            self.meshes.drawn_faces = doc
                .drawn_faces()
                .into_iter()
                .map(|d| {
                    let subset = FaceSubset {
                        id: d.id,
                        primitive: d.key.primitive,
                        indices: d.indices.into(),
                    };
                    (d.key, subset)
                })
                .collect();
            // Mesh layers changed maybe: upload new meshes, free unused ones.
            let subsets: Vec<FaceSubset> = self.meshes.drawn_faces.values().cloned().collect();
            edit::sync_meshes(
                self.render_state.as_ref(),
                doc,
                std::iter::empty(),
                &subsets,
            );
        }
        match edit::sync(self.render_state.as_ref(), doc, &dirty) {
            Ok(Some(sh_degree)) => {
                self.sh_degree = sh_degree;
                self.summary = edit::scene_summary(doc, sh_degree);
                self.status = self.summary.clone();
            }
            // The splats on the GPU didn't change, but layers may have (a
            // mesh imported, layers merged): show that, but don't overwrite
            // other messages otherwise.
            Ok(None) if edited => {
                let summary = edit::scene_summary(doc, self.sh_degree);
                if summary != self.summary {
                    self.status = summary.clone();
                    self.summary = summary;
                }
            }
            Ok(None) => {}
            Err(e) => self.notify(Notice::Error, e),
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::{Key, KeyboardShortcut as S, Modifiers as M};

        // The active tool's own keys first, so the app doesn't act on them
        // too. Not while flying, where the letters move the camera, nor
        // while the axes editor has the tool's place.
        let flying = ctx.input(|i| i.pointer.secondary_down());
        if self.document.is_some()
            && !flying
            && !self.target.editing_axes
            && let Some(tool) = self.active_tool_mut()
        {
            tool_keys::claim(ctx, tool);
        }

        // Copy, paste and the view keys are menu items
        // (the Clipboard and View Menu plugins), run by `menu_shortcuts`.
        let shift_cmd = M::COMMAND | M::SHIFT;
        // `consume_shortcut` ignores extra Shift, so check the Shift variants first.
        let pressed = |s: S| ctx.input_mut(|i| i.consume_shortcut(&s));
        if pressed(S::new(shift_cmd, Key::Z)) || pressed(S::new(M::COMMAND, Key::Y)) {
            self.redo();
        } else if pressed(S::new(M::COMMAND, Key::Z)) {
            self.undo();
        }
        if pressed(SAVE_PROJECT_AS) {
            self.save_project(ctx, true);
        } else if pressed(SAVE_PROJECT) {
            self.save_project(ctx, false);
        }
        if pressed(S::new(M::NONE, Key::F1)) {
            self.windows.controls ^= true;
        }
        if pressed(PREFERENCES) {
            self.windows.preferences ^= true;
        }
        if pressed(HIDE_PANELS) {
            self.toggle_panels(ctx);
        }
        if pressed(dialogs::REPEAT) {
            self.repeat_command();
        }
        if pressed(OPEN) {
            self.loader.open_dialog(ctx, LoadMode::Open);
        }
        // Not while flying, where W moves the camera.
        if !flying && close_shortcut().is_some_and(pressed) {
            self.close_scene();
        }
        // The folded commands rail's flyout, shown, takes Escape, to close.
        if !rail::flyout_shown(ctx) && pressed(S::new(M::NONE, Key::Escape)) {
            // One layer per press: the drag in progress, then the tool's
            // pending edit (or the axes editor). The tool stays active, as in
            // Blender or Photoshop.
            let has_tool = self.target.editing_axes || self.active_tool.is_some();
            if self.viewport.press && has_tool {
                // The tool hears of it in `viewport_tab`, which has its context.
                self.viewport.press_cancelled = true;
                // A stroke the tool won't finish would keep the selection busy.
                self.selecting.drop_unfinished();
            } else if self.shared.transform_settings.edit_axes {
                self.shared.transform_settings.edit_axes = false;
            } else if self.dialogs.tool_command().is_some() {
                // A command with handles: as its Cancel, unless a field
                // being typed in takes it to stop editing.
                if ctx.memory(|m| m.focused().is_none()) {
                    self.escape_dialogs();
                    ctx.request_repaint();
                }
            } else if !self.active_tool_mut().is_some_and(|tool| tool.cancel())
                // A field being typed in takes it to stop editing.
                && ctx.memory(|m| m.focused().is_none())
                && self.escape_dialogs()
            {
                // What the command drew over the viewport goes.
                ctx.request_repaint();
            }
        }
        // Enter runs the open command, a dialog or one with handles. The
        // active tool's keys were claimed above: Crop applies with Enter.
        if self.dialogs.has_command() && pressed(S::new(M::NONE, Key::Enter)) {
            self.dialogs.apply_key = true;
        }

        // Letter shortcuts, but not while flying (WASD/QE are movement keys,
        // Shift and Ctrl change speed), nor with no scene, where the rails
        // that would show the tool picked are hidden.
        if flying || self.document.is_none() {
            return;
        }
        // Each key with the tools on it, in rail order (by role, then as
        // registered).
        let tools = self.registry.tools_mut();
        let strip_order = |i: usize| {
            let role = tools[i].role();
            gw_plugin_api::Role::ALL.iter().position(|&r| r == role)
        };
        let mut order: Vec<usize> = (0..tools.len()).collect();
        order.sort_by_key(|&i| (strip_order(i), i));
        let mut keys: Vec<(egui::Key, Vec<usize>)> = Vec::new();
        for i in order {
            let Some(key) = tools[i].shortcut() else {
                continue;
            };
            match keys.iter_mut().find(|(k, _)| *k == key) {
                Some((_, sharing)) => sharing.push(i),
                None => keys.push((key, vec![i])),
            }
        }
        for (key, sharing) in keys {
            let back = if menus::consume_exact(ctx, S::new(M::NONE, key)) {
                false
            } else if sharing.len() > 1 && menus::consume_exact(ctx, S::new(M::SHIFT, key)) {
                true
            } else {
                continue;
            };
            let tool = self.tool_on_key(key, &sharing, back);
            self.set_tool(Some(tool));
        }
    }
}

/// The dialogs that ask the user for a place in the file system, for
/// plugins.
struct Pickers {
    /// A folder ([`ToolAction::RunFolderJob`]), with a title saying what
    /// for.
    folder: Box<FolderPicker>,
    /// Where to save a file ([`gw_plugin_api::Request::SaveFile`]): with
    /// the name suggested, and the files listed (description, extension).
    /// The web downloads files instead (`Loader::download_file`).
    #[cfg(not(target_arch = "wasm32"))]
    save: Box<SavePicker>,
}

type FolderPicker = dyn FnMut(&str) -> Option<std::path::PathBuf>;
#[cfg(not(target_arch = "wasm32"))]
type SavePicker = dyn FnMut(&str, (&str, &str)) -> Option<std::path::PathBuf>;

/// Undoes the last edit in `history`, noting it in `events`.
fn undo_in(history: &mut History, doc: &mut Document, events: &mut Vec<AppEvent>) {
    let name = history.undo_name().map(str::to_owned);
    if history.undo(doc)
        && let Some(name) = name
    {
        events.push(AppEvent::Undone { name });
    }
}

/// The native folder dialog. The web has no folders to read thousands of
/// files from.
fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    return rfd::FileDialog::new().set_title(title).pick_folder();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = title;
        None
    }
}

/// The native save dialog.
#[cfg(not(target_arch = "wasm32"))]
fn pick_save(name: &str, (description, extension): (&str, &str)) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_file_name(name)
        .add_filter(description, &[extension])
        .save_file()
}

fn panel_infos(registry: &mut gw_plugin_api::Registry) -> Vec<column::PanelInfo> {
    registry
        .panels_mut()
        .iter()
        .map(|p| column::PanelInfo {
            title: p.title().to_owned(),
            kind: p.kind(),
            icon: p.icon().to_owned(),
        })
        .collect()
}

impl eframe::App for GausswerkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Dropping files onto an open scene adds them as layers.
        let drop_mode = if self.document.is_some() {
            LoadMode::Import
        } else {
            LoadMode::Open
        };
        // Plugins dropped are installed; the other files, loaded.
        #[cfg(all(feature = "wasm-plugins", target_arch = "wasm32"))]
        self.receive_sandboxed();
        #[cfg(feature = "wasm-plugins")]
        self.install_dropped_plugins(&ctx);
        self.loader.handle_dropped_files(&ctx, drop_mode);
        self.receive_files();
        self.receive_selection();
        self.receive_filter_error();
        self.receive_histograms(&ctx);
        self.receive_values(&ctx);
        self.receive_pick(ctx.pixels_per_point());
        self.animate_focus(&ctx);
        // The unsaved-changes dialog and the command palette take the
        // keyboard (Escape, Enter).
        if self.project.unsaved_prompt.is_none() && !self.palette.is_open() {
            self.handle_shortcuts(&ctx);
        }
        self.update_axes_editing(&ctx);
        let job_message = self.poll_job(&ctx);
        self.answer_ended_jobs();
        self.sync_gpu();
        if let Some(doc) = self.document.as_deref()
            && self.shared.sh_usage.update(doc)
        {
            ctx.request_repaint();
        }
        // After what this frame opened or edited so far, before the tools
        // and panels run.
        self.deliver_events(&ctx);
        // After the sync, which shows the scene summary when splats change.
        if let Some(end) = job_message {
            self.report_job(end);
        }
        self.target.frame = self.transform_target();
        self.shared.tool_preview = self.next_tool_preview.take();
        if self.project.unsaved_prompt.is_none() && !self.palette.is_open() {
            self.menu_shortcuts(&ctx);
        }
        // Before the panels, so the keys it takes (arrows, Enter) don't reach
        // them, and what it runs shows this frame.
        if self.project.unsaved_prompt.is_none() {
            self.palette_ui(&ctx);
        }

        // Before any panel, so they draw over it.
        self.viewport.reserve_backdrop(ui, self.theme.floating());
        let gap = Theme::floating_gap();
        let side = |top, bottom| egui::Margin {
            left: gap,
            right: gap,
            top,
            bottom,
        };

        if self.panels_hidden {
            // The viewport alone, to the window's edges: what floats over it
            // keeps its own gap.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.viewport_tab(ui));
        } else {
            self.panels_ui(ui, &ctx, side(gap, 0));
        }

        self.dialogs_ui(&ctx);
        self.jobs_tray(&ctx);
        let revision = self.document.as_ref().map(|doc| doc.revision());
        let anchor = self.viewport.toasts_anchor(toasts::WIDTH);
        match self.toasts.ui(&ctx, anchor, self.viewport.rect, revision) {
            Some(toasts::Clicked::Undo) => self.undo_document(),
            Some(toasts::Clicked::Adjust(title)) => self.show_panel(&title),
            None => {}
        }
        self.controls_window(&ctx);
        self.messages_window(&ctx);
        self.licenses_window(&ctx);
        self.about_window(&ctx);
        self.plugins_window(&ctx);
        self.preferences_window(&ctx);
        #[cfg(feature = "wasm-plugins")]
        self.plugin_rights_ui(&ctx);
        self.unsaved_prompt_ui(&ctx);
        self.close_after_saves_ui(&ctx);
        self.check_close(&ctx);
        self.update_title(&ctx);
        // After everything that runs tools, panels and menu items, so what
        // they asked of their plugins this frame can be finished this frame.
        self.run_frame_hooks(&ctx);
        self.finish_frame(&ctx);
        let doc = self.document.as_deref();
        for hook in self.registry.frame_hooks_mut() {
            hook.after_frame(&ctx, doc);
        }
        if !self.events.is_empty() {
            // For the next frame to tell the plugins.
            ctx.request_repaint();
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        crate::walk::intercept_tab(&mut self.walk, raw_input);
        #[cfg(target_arch = "wasm32")]
        crate::pointer_lock::push_motion(raw_input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, persisted::STORAGE_KEY, &self.persisted());
    }
}

#[cfg(test)]
mod tests;

/// Whether `edit` changes the selection and nothing else.
fn only_selects(edit: &Edit) -> bool {
    match edit {
        Edit::Select { .. } | Edit::SelectFaces { .. } => true,
        Edit::Batch(parts) => !parts.is_empty() && parts.iter().all(only_selects),
        _ => false,
    }
}
