mod about;
mod axes_editor;
mod capture;
mod dialogs;
mod dock;
mod edit;
mod jobs;
mod licenses;
mod menus;
mod orientation;
mod palette;
pub(crate) mod plugins;
mod project;
mod properties;
#[cfg(feature = "wasm-plugins")]
mod sandboxed;
mod selection_ui;
mod shared;
mod toasts;
mod toolbar;
mod welcome;
mod workspaces;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use eframe::{egui, egui_wgpu};
use egui_dock::DockState;
use glam::{Mat3, Mat4, Quat, Vec3};
use gw_core::attributes::HistogramRequest;
use gw_core::environment::HdrImage;
use gw_core::faces::{self, FaceChange, FaceCounts, FaceFlag, FaceStroke, PlacedPrimitive};
use gw_core::mesh::{Id, MeshScene};
use gw_core::paint::PaintPreview;
use gw_core::soft::SoftField;
use gw_core::{
    Batch, Command, DepthLimit, Document, History, SelectionChange, SelectionMode, SelectionShape,
    SelectionStats, ShaderValues, SplatCloud, StateCounts, boxed,
    transform::{rotation_part, transform_command_soft},
};
use gw_plugin_api::{
    Busy, CameraMove, JobOutcome, LightingSettings, Menu, OpenMode, PanelCategory, PickHandle,
    SelectionKey, StrokeUse, ToolAction, TransformTarget, ValuesHandle,
};
use gw_plugin_kit::widgets::{self, format_count};
use gw_render::{
    FaceHighlight, FaceSubset, GpuSplats, GridRenderer, HighlightFaces, OrbitCamera, Projection,
    SceneRenderer, SelectionRequest, SplatRenderer, StandardView, UpAxis,
};

use crate::lighting;
use crate::loader::{Content, JobResult, LoadMode, Loaded, Loader};
use crate::theme::Theme;
use crate::viewport::{
    self, FrameExtras, Navigation, NavigationSettings, ViewSettings, ViewportResources,
};
use crate::walk::{Walk, WalkSettings};
use dock::Tab;
use toasts::Notice;

/// Key for the UI state saved between sessions.
const STORAGE_KEY: &str = "gausswerk_ui_v1";

/// UI state saved between sessions.
#[derive(serde::Serialize, serde::Deserialize)]
struct Persisted {
    dock: DockState<Tab>,
    theme: Theme,
    view: ViewSettings,
    up_axis: usize,
    fly_speed: f32,
    // Added later: `default` lets state saved before them still load.
    #[serde(default)]
    orthographic: bool,
    #[serde(default = "default_fov_degrees")]
    fov_degrees: f32,
    #[serde(default)]
    lighting: LightingSettings,
    #[serde(default)]
    walk: WalkSettings,
    #[serde(default)]
    navigation: NavigationSettings,
    /// [`LAYOUT_VERSION`] when `dock` was saved (0 before it existed).
    #[serde(default)]
    layout_version: u32,
    /// Tools', panels' and menu items' own settings (`Registry::save_settings`).
    #[serde(default)]
    plugin_settings: BTreeMap<String, String>,
    /// The rights the user allowed sandboxed plugins, by file name.
    #[serde(default)]
    plugin_approvals: plugins::Approvals,
    /// The commands last run from the command palette, most recent first.
    #[serde(default)]
    palette_recent: Vec<String>,
    /// Every workspace, the active one's layout also in `dock` (which
    /// builds from before workspaces read). Empty if saved before them.
    #[serde(default)]
    workspaces: Vec<workspaces::Workspace>,
    /// Index of the active one.
    #[serde(default)]
    workspace: usize,
    /// Files opened and projects saved, most recent first (natively).
    #[serde(default)]
    recent_files: Vec<std::path::PathBuf>,
}

/// Bumped when the default layout changes enough that saved layouts should
/// be replaced by it once.
const LAYOUT_VERSION: u32 = 2;

fn default_fov_degrees() -> f32 {
    OrbitCamera::DEFAULT_FOV_DEGREES
}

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
    /// Right-drag walking (Tab) and its collision grid.
    walk: Walk,
    walk_settings: WalkSettings,
    /// Mouse look smoothing, cursor locking and speed preferences.
    navigation: Navigation,
    /// What tools and panels see of the app ([`shared::Shared::context`]).
    shared: shared::Shared,
    /// The environment loaded (or the default sky), which shows where an
    /// environment captured from the splats has no splats.
    environment_base: Option<Arc<HdrImage>>,
    environment_capture: Option<capture::EnvironmentCapture>,
    /// The environment map's irradiance, for relighting splats.
    environment_irradiance: crate::lighting::IrradianceCache,
    shadow_region: crate::lighting::ShadowRegion,
    /// What the active tool previews this frame (`shared.tool_preview`
    /// next frame).
    next_tool_preview: Option<Mat4>,
    theme: Theme,
    /// The active workspace's layout.
    dock: DockState<Tab>,
    workspaces: workspaces::Workspaces,
    /// Files opened and projects saved, most recent first, for the welcome
    /// screen and File → Open Recent (natively).
    recent_files: Vec<std::path::PathBuf>,
    /// Index into `registry.tools_mut()`; `None` = plain navigation.
    active_tool: Option<usize>,
    /// For each tool key, the tool picked with it (or otherwise) last.
    last_on_key: HashMap<egui::Key, usize>,
    /// A section of the Properties tab to unfold next frame, by title: it
    /// was asked for (from the palette, the Window menu or a tool).
    reveal_section: Option<String>,
    /// The selection stroke being gathered on the GPU or read back from it.
    pending_selection: Option<PendingSelection>,
    /// A step of it that a discarded pass couldn't send, for the next pass
    /// (see `finish_frame`).
    unsent_selection: Option<SelectionRequest>,
    /// The last edit, if it is a selection made with a key (see
    /// `SelectionStep::amend`): the key and the document state it made.
    amendable: Option<(SelectionKey, Id, u64)>,
    /// Histograms a panel asked for this frame (`shared.histograms`: the
    /// last ones counted).
    histogram_request: Option<HistogramRequest>,
    /// A plugin's per-splat values waiting their turn
    /// ([`ToolAction::ComputeValues`]), and the ones the GPU works on.
    values_request: Option<(ShaderValues, ValuesHandle)>,
    values_waiting: Option<ValuesHandle>,
    /// What plugins draw in the 3D scene this frame, gathered while the
    /// viewport tab runs them and drawn with the frame.
    scene_painter: gw_plugin_api::ScenePainter,
    /// Finding the surface point at a pixel, for focus or a tool: the pick to
    /// request this frame (viewport pixels), the one being read back, and a
    /// tool's pick waiting for that one to finish.
    pick_request: Option<[f32; 2]>,
    pending_pick: Option<Pick>,
    queued_pick: Option<([f32; 2], PickHandle)>,
    /// The camera turning to a focused point.
    focus_anim: Option<FocusAnim>,
    /// Actions from tools and panels, applied once all tabs have been drawn.
    frame_actions: Vec<ToolAction>,
    /// What transform tools act on this frame.
    frame_target: Option<TransformTarget>,
    /// `frame_target`, valid for the document revision it was computed at.
    target_cache: Option<(u64, TransformTarget)>,
    /// The selection's axes for the document revision they were carried to
    /// by a transform (see [`TransformTarget::orientation`]).
    frame_hint: Option<(u64, Quat)>,
    /// Selections' local axes by their exact stats, most recent last: they
    /// survive undo, redo and unrelated edits, and axes the user turned stick.
    frames: Vec<(SelectionStats, Quat)>,
    /// Stats of the selection in `target_cache`.
    target_stats: Option<SelectionStats>,
    /// The local axes are being turned (Edit axes on, or D held) this frame.
    editing_axes: bool,
    axes_editor: axes_editor::AxesEditor,
    /// The left button was held down in the viewport last frame: Escape
    /// then cancels that drag rather than the tool.
    viewport_press: bool,
    /// Escape cancelled the press still held (or released this frame): the
    /// tool gets [`gw_plugin_api::Tool::cancel_drag`] instead of `update`.
    press_cancelled: bool,
    /// Where the splats get drawn this frame.
    viewport_slot: Option<ViewportSlot>,
    /// In the Floating theme, where the viewport is drawn under the whole
    /// window this frame (see [`Theme::floating`]).
    backdrop: Option<Backdrop>,
    /// Last viewport rectangle, in points.
    viewport_rect: egui::Rect,
    /// The document revision the counts above were taken at.
    counted_revision: Option<u64>,
    /// The document revision and previewed meshes (their primitives) the
    /// GPU's mesh cache last held (synced in the viewport paint).
    preview_meshes: Option<(u64, Vec<Id>)>,
    /// The vertex indices of the selected (and locked) faces, by
    /// `FaceBits::id`, to highlight them.
    face_highlights: HashMap<Id, HighlightFaces>,
    /// The faces of the last selection stroke, for the next one to reuse.
    last_face_stroke: Option<FaceStroke>,
    /// The faces left to draw of placed primitives with hidden faces, as
    /// last synced to the GPU: their draws name the subset instead.
    drawn_faces: HashMap<PlacedPrimitive, FaceSubset>,
    /// The mesh layers with selected faces as a transform being previewed
    /// shows them, and the document revision, transform and soft field
    /// they're for.
    moved_faces: Option<MovedFaces>,
    /// Soft selection's field around the selection, and the document (id,
    /// revision) and radius (bits) it was made for.
    soft_field: Option<((Id, u64, u32), Arc<SoftField>)>,
    file_name: String,
    /// The project file the scene was opened from or last saved as
    /// (natively), where Save Project writes.
    project_path: Option<std::path::PathBuf>,
    /// The document state (id, revision) that is saved in a project or is
    /// as it was opened, and the one a project save is writing.
    saved: Option<(Id, u64)>,
    saving: Option<(Id, u64)>,
    /// Asking whether to save unsaved work before replacing it or quitting.
    unsaved_prompt: Option<project::UnsavedPrompt>,
    /// The user chose to quit without saving: let the window close.
    close_confirmed: bool,
    /// The user asked to quit while files were being written: close once
    /// they're done (unless one fails).
    close_after_saves: bool,
    /// The window title last set.
    title: String,
    /// The Controls window (Help → Controls, F1) is open.
    show_controls: bool,
    /// Only the viewport is shown: the menu bar, status bar and dock are
    /// hidden (Window → Hide Panels, Ctrl+Space).
    panels_hidden: bool,
    /// The About window (Help → About Gausswerk) is open.
    show_about: bool,
    /// The Licenses window (Help → Licenses) is open.
    show_licenses: bool,
    /// The Plugins window (Help → Plugins) is open.
    show_plugins: bool,
    /// The command palette (Ctrl+K or Ctrl+Shift+P).
    palette: palette::Palette,
    /// Panels open as floating dialogs.
    dialogs: dialogs::Dialogs,
    /// The tabs in the dock this frame, for [`OverlayContext::open`] (the
    /// dock itself is taken out of `self` while it's drawn).
    ///
    /// [`OverlayContext::open`]: gw_plugin_api::OverlayContext::open
    docked: Vec<dock::Tab>,
    /// Notices at the viewport's corner.
    toasts: toasts::Toasts,
    /// Asks the user for a folder ([`ToolAction::RunFolderJob`]), titled as
    /// given; tests answer it themselves.
    pick_folder: FolderPicker,
    status: String,
    /// What the scene holds, as last shown in `status`, and the SH degree
    /// of the splats on the GPU.
    summary: String,
    sh_degree: u32,
}

/// Where the splats get drawn this frame: `slot`, a shape reserved in
/// `painter` under the tool overlays, filled in once every tab has had its
/// say. The view is the viewport `rect`'s, drawn into `render_rect` (all
/// of the window in the Floating theme, else `rect` itself).
struct ViewportSlot {
    painter: egui::Painter,
    slot: egui::layers::ShapeIdx,
    rect: egui::Rect,
    render_rect: egui::Rect,
}

/// The Floating theme's viewport under the whole window: shape slots
/// reserved before any panel is drawn, so the panels draw over them, for
/// the background (`gradient`) and the scene. `rect` is the window's.
struct Backdrop {
    painter: egui::Painter,
    gradient: egui::layers::ShapeIdx,
    scene: egui::layers::ShapeIdx,
    rect: egui::Rect,
}

/// A pick, with the camera it was made from.
struct Pick {
    view: Mat4,
    proj: Mat4,
    /// The pixel in normalized device coordinates.
    ndc: glam::Vec2,
    /// The view depth of what the splats and the meshes show there, once
    /// each has been read back (`Some(None)`: nothing).
    splat_depth: Option<Option<f32>>,
    mesh_depth: Option<Option<f32>>,
    /// Who gets the point.
    purpose: PickUse,
}

impl Pick {
    /// The world point at view depth `depth` along the ray through the
    /// pixel, perspective or orthographic.
    ///
    /// Solved in view space from the projection's entries rather than by
    /// unprojecting the far plane: with far ~10⁶ × near, the inverse loses
    /// `w` there to rounding, and in ~4% of picks the ray came out NaN,
    /// which the focus then put into the camera angles.
    fn point_at(&self, depth: f32) -> Vec3 {
        let p = self.proj;
        let z = -depth;
        // Clip w at that depth: -z in perspective, 1 in orthographic.
        let w = p.z_axis.w * z + p.w_axis.w;
        let x = (self.ndc.x * w - p.z_axis.x * z - p.w_axis.x) / p.x_axis.x;
        let y = (self.ndc.y * w - p.z_axis.y * z - p.w_axis.y) / p.y_axis.y;
        self.view.inverse().transform_point3(Vec3::new(x, y, z))
    }
}

enum PickUse {
    /// Turn the camera to it.
    Focus,
    /// A tool asked ([`ToolAction::Pick`]).
    Tool(PickHandle),
}

/// The camera turning to look at a picked point (or, in an orthographic view,
/// moving across to it).
struct FocusAnim {
    from: Vec3,
    to: Vec3,
    start: f64,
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
const SAVE_PROJECT_AS: egui::KeyboardShortcut = egui::KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    egui::Key::S,
);

/// How long the camera takes to turn to a focused point, in seconds.
const FOCUS_SECONDS: f64 = 0.25;

struct PendingSelection {
    mode: SelectionMode,
    label: String,
    /// Who gets the hits instead of the selection ([`StrokeUse::Handle`]).
    handle: Option<gw_plugin_api::HitsHandle>,
    /// The tool to hand the hits to ([`StrokeUse::Tool`]), by index; `None`
    /// changes the selection.
    tool: Option<usize>,
    /// Shown on the hit splats meanwhile.
    paint: Option<PaintPreview>,
    amend: Option<SelectionKey>,
    /// Its last step was sent: the hits are being read back.
    finished: bool,
    /// The mesh faces it hits, for a selection (not a tool).
    faces: Option<FaceStroke>,
    /// The face selection it would make so far.
    face_preview: Option<FacePreview>,
}

/// Faces to highlight: per placed primitive, a key for their vertex
/// indices, and the indices.
type FacePreview = Vec<(PlacedPrimitive, Id, HighlightFaces)>;

/// The document revision and transform a preview of moved faces is for,
/// and the mesh layers (by index) as it shows them.
type MovedFaces = ((u64, Mat4, usize), Vec<(usize, MeshScene)>);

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
            let renderer = SplatRenderer::new(&rs.device, rs.target_format);
            let scene = SceneRenderer::new(&rs.device, &rs.queue, rs.target_format);
            let grid = GridRenderer::new(&rs.device, rs.target_format, renderer.occluder_layout());
            rs.renderer
                .write()
                .callback_resources
                .insert(ViewportResources {
                    renderer,
                    splats: None,
                    scene,
                    grid,
                    ctx: cc.egui_ctx.clone(),
                });
        }

        // Read first: sandboxed plugins start only with the rights the user
        // allowed them.
        let mut saved = cc
            .storage
            .and_then(|s| eframe::get_value::<Persisted>(s, STORAGE_KEY));
        #[cfg_attr(
            not(all(feature = "wasm-plugins", not(target_arch = "wasm32"))),
            expect(unused_mut)
        )]
        let mut plugin_approvals = saved
            .as_mut()
            .map(|s| std::mem::take(&mut s.plugin_approvals))
            .unwrap_or_default();
        let mut registry = plugins::registry();
        #[cfg(all(feature = "wasm-plugins", not(target_arch = "wasm32")))]
        let sandboxed =
            sandboxed::SandboxedPlugins::load_from_folder(&mut registry, &mut plugin_approvals);
        // On the web they're read from storage in the background, and
        // registered as they start.
        #[cfg(all(feature = "wasm-plugins", target_arch = "wasm32"))]
        let sandboxed = sandboxed::SandboxedPlugins::load_from_storage(&cc.egui_ctx);

        // Only mutated on native, where a file can be passed on the command
        // line (not in tests, whose arguments are the test runner's).
        #[cfg_attr(any(target_arch = "wasm32", test), expect(unused_mut))]
        let mut loader = Loader::new(crate::loader::Formats::of(&registry));
        #[cfg(not(any(target_arch = "wasm32", test)))]
        if let Some(path) = std::env::args_os().nth(1) {
            loader.load_path(&cc.egui_ctx, path.into(), LoadMode::Open);
        }

        let panels = panel_infos(&mut registry);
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
            walk_settings: WalkSettings::default(),
            navigation: Navigation::default(),
            shared: shared::Shared::default(),
            environment_base: None,
            environment_capture: None,
            environment_irradiance: Default::default(),
            shadow_region: Default::default(),
            next_tool_preview: None,
            theme: Theme::default(),
            dock: dock::default_layout(&panels),
            workspaces: workspaces::Workspaces::new(&panels),
            recent_files: Vec::new(),
            active_tool: None,
            last_on_key: HashMap::new(),
            reveal_section: None,
            pending_selection: None,
            unsent_selection: None,
            amendable: None,
            histogram_request: None,
            values_request: None,
            values_waiting: None,
            scene_painter: gw_plugin_api::ScenePainter::new(1.0),
            pick_request: None,
            pending_pick: None,
            queued_pick: None,
            focus_anim: None,
            frame_actions: Vec::new(),
            frame_target: None,
            target_cache: None,
            frame_hint: None,
            frames: Vec::new(),
            target_stats: None,
            editing_axes: false,
            viewport_press: false,
            press_cancelled: false,
            axes_editor: axes_editor::AxesEditor::default(),
            viewport_slot: None,
            backdrop: None,
            viewport_rect: egui::Rect::NOTHING,
            counted_revision: None,
            preview_meshes: None,
            drawn_faces: HashMap::new(),
            last_face_stroke: None,
            moved_faces: None,
            soft_field: None,
            face_highlights: HashMap::new(),
            file_name: String::new(),
            project_path: None,
            saved: None,
            saving: None,
            unsaved_prompt: None,
            close_confirmed: false,
            close_after_saves: false,
            title: String::new(),
            show_controls: false,
            panels_hidden: false,
            show_about: false,
            show_licenses: false,
            show_plugins: false,
            palette: palette::Palette::default(),
            dialogs: dialogs::Dialogs::default(),
            docked: Vec::new(),
            toasts: toasts::Toasts::default(),
            pick_folder: Box::new(pick_folder),
            status,
            summary: String::new(),
            sh_degree: 0,
        };
        if let Some(saved) = saved {
            if saved.layout_version >= LAYOUT_VERSION {
                (app.workspaces, app.dock) = workspaces::Workspaces::restore(
                    saved.workspaces,
                    saved.workspace,
                    saved.dock,
                    &panels,
                );
            }
            app.recent_files = saved.recent_files;
            app.theme = saved.theme;
            app.shared.view_settings = saved.view;
            app.camera.up = UpAxis::ALL.get(saved.up_axis).copied().unwrap_or_default();
            app.camera.fly_speed = saved.fly_speed;
            if saved.orthographic {
                app.camera.projection = Projection::Orthographic;
            }
            app.camera.fov_y = saved
                .fov_degrees
                .clamp(MIN_FOV_DEGREES, MAX_FOV_DEGREES)
                .to_radians();
            app.shared.lighting = saved.lighting;
            app.walk_settings = saved.walk;
            app.navigation.settings = saved.navigation;
            app.registry.load_settings(&saved.plugin_settings);
            app.plugin_settings = saved.plugin_settings;
            app.palette.recent = saved.palette_recent;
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
                    self.set_document(loaded.name, Document::with_layer(layer));
                }
            }
            Content::Environment(image) => self.set_environment(Some(Arc::new(image))),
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
        self.set_document(name, Document::new(cloud, layer_name));
    }

    /// Uses `image` as the environment map (`None`: the default sky), also
    /// as the base of environment captures.
    fn set_environment(&mut self, image: Option<Arc<HdrImage>>) {
        self.environment_base = image.clone();
        self.use_environment(image);
    }

    /// Lights with `image` (`None`: the default sky).
    fn use_environment(&mut self, image: Option<Arc<HdrImage>>) {
        self.shared.environment = image;
        if let Some(rs) = &self.render_state
            && let Some(res) = rs
                .renderer
                .write()
                .callback_resources
                .get_mut::<ViewportResources>()
        {
            res.scene
                .set_environment(&rs.device, &rs.queue, self.shared.environment.as_deref());
        }
        if let Some(env) = &self.shared.environment {
            self.status = format!("Environment: {}", env.name);
        }
    }

    /// Replaces the scene with `doc`, framing it in view.
    fn set_document(&mut self, name: String, doc: Document) {
        if let Some((center, radius)) = edit::scene_sphere(&doc, None) {
            self.camera.frame_sphere(center, radius);
        }
        // A job's edit wouldn't fit the new scene.
        self.jobs.cancel();
        // Free the old scene's GPU buffers before the new one is uploaded.
        edit::drop_gpu_copy(self.render_state.as_ref());
        // Just opened: nothing to save yet.
        self.saved = Some((doc.id(), doc.revision()));
        self.document = Some(Arc::new(doc));
        self.history.clear();
        self.pending_selection = None;
        self.unsent_selection = None;
        self.amendable = None;
        self.shared.histograms = None;
        self.target_cache = None;
        self.frame_hint = None;
        self.frames.clear();
        self.target_stats = None;
        self.shared.counts = StateCounts::default();
        self.counted_revision = None;
        self.preview_meshes = None;
        self.shared.face_counts = FaceCounts::default();
        self.drawn_faces.clear();
        self.last_face_stroke = None;
        self.moved_faces = None;
        self.file_name = name;
        self.project_path = None;
        // There's no GPU copy now, so `sync_gpu` uploads all of it.
        self.sync_gpu();
    }

    fn execute(&mut self, command: Box<dyn Command>) {
        if let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) {
            self.history.execute(doc, command);
        }
    }

    /// Records the walk scale (the slider's or the wheel's) as the document's
    /// `units_per_meter`, so it's saved with the project and isn't guessed
    /// again. Returns `false` if it has to wait (see [`Self::can_edit`]).
    fn commit_units_per_meter(&mut self) -> bool {
        if !self.can_edit() {
            return false;
        }
        let new = Some(self.walk_settings.units_per_meter);
        let old = self.document.as_ref().and_then(|doc| doc.units_per_meter());
        if old != new {
            self.execute(Box::new(gw_core::scene_setup::SetUnits { old, new }));
        }
        true
    }

    /// Soft selection's field around the selection if it applies now: on,
    /// with a tool that uses it, and something selected. Made again when
    /// the document or the radius changes.
    fn soft_field(&mut self) -> Option<Arc<SoftField>> {
        let settings = self.shared.transform_settings;
        let uses = !self.editing_axes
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
        let key = (doc.id(), doc.revision(), settings.soft_radius.to_bits());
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
            selection: self.pending_selection.is_some(),
            job: self.jobs.running().map(|(name, _)| name.to_owned()),
            saving: self.is_saving(),
        }
    }

    /// The lighting the viewport renders with: the scene's, on the theme's
    /// background.
    fn viewport_lighting(&self) -> gw_render::Lighting {
        let mut lighting = lighting::to_render(&self.shared.lighting, self.camera.up);
        let (bottom, top) = self.theme.viewport_background();
        let srgb = |c: [u8; 3]| c.map(|v| f32::from(v) / 255.0);
        lighting.background_color = srgb(bottom);
        lighting.background_top = srgb(top);
        lighting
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

    /// Advances the running job; once it has ended, runs its edit, then its
    /// follow-up (whose actions are done with this frame's). Returns its
    /// notice and message, and the document's revision after its edit, if it
    /// made one.
    fn poll_job(&mut self, ctx: &egui::Context) -> Option<(Notice, String, Option<u64>)> {
        // A finished job's edit waits until a project save has let go of
        // the document.
        if self.is_saving() {
            return None;
        }
        let finished = self.jobs.poll(ctx, self.render_state.as_ref())?;
        let mut edited = None;
        if let Some(command) = finished.command {
            self.execute(command);
            edited = self.document.as_ref().map(|doc| doc.revision());
        }
        if let Some(follow_up) = finished.follow_up {
            self.run_follow_up(follow_up);
        }
        Some((finished.notice, finished.message, edited))
    }

    /// The menu bar, the status bar and the dock, the bars framed by
    /// `menu_margin` and `status_margin` in the Floating theme.
    fn panels_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        menu_margin: egui::Margin,
        status_margin: egui::Margin,
    ) {
        let mut menu = egui::Panel::top("menu");
        if let Some(frame) = self.theme.bar_frame(ui.style(), menu_margin) {
            menu = menu.frame(frame);
        }
        menu.show(ui, |ui| self.menu_bar(ui, ctx));

        let mut status = egui::Panel::bottom("status");
        if let Some(frame) = self.theme.bar_frame(ui.style(), status_margin) {
            status = status.frame(frame);
        }
        status.show(ui, |ui| {
            ui.horizontal(|ui| {
                // Files being written come first, in the accent color: quitting
                // waits for them.
                if !self.loader.saves().is_empty() {
                    ui.spinner();
                    let labels: Vec<String> = self
                        .loader
                        .saves()
                        .iter()
                        .map(project::saving_label)
                        .collect();
                    let color = ui.visuals().selection.stroke.color;
                    ui.label(egui::RichText::new(labels.join(", ")).strong().color(color));
                    ui.separator();
                }
                let tray = self.theme.floating();
                if let Some((name, handle)) = self.jobs.running().filter(|_| !tray) {
                    if ui.button("Cancel").clicked() {
                        handle.cancel();
                    }
                    ui.add(
                        egui::ProgressBar::new(handle.fraction())
                            .desired_width(160.0)
                            .show_percentage()
                            .animate(true),
                    );
                    ui.label(format!("{name}…"));
                } else if self.loader.is_loading() {
                    ui.spinner();
                    ui.label("Loading…");
                } else if self.document.is_some() {
                    let selected = match self.shared.face_counts.selected {
                        0 => format!("{} selected", format_count(self.shared.counts.selected)),
                        n => format!(
                            "{} splats and {} faces selected",
                            format_count(self.shared.counts.selected),
                            format_count(n)
                        ),
                    };
                    ui.label(format!(
                        "{}{}: {} — {selected}",
                        self.file_name,
                        if self.has_unsaved_changes() {
                            " •"
                        } else {
                            ""
                        },
                        self.status,
                    ));
                } else {
                    ui.label(&self.status);
                }
                if self.document.is_some() {
                    let hint = self.usage_hint();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(hint).weak()).truncate());
                    });
                }
            });
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                // The dock needs `&mut self` as its tab viewer while also
                // borrowing the dock state, which lives in `self`. Taking the
                // state out for the duration sidesteps the double borrow.
                let mut dock = std::mem::replace(&mut self.dock, DockState::new(Vec::new()));
                self.docked.clear();
                self.docked
                    .extend(dock.iter_all_tabs().map(|(_, tab)| tab.clone()));
                // In the Floating theme the viewport has no tab bar: it's
                // what the cards float over. (Unless panels were docked as
                // tabs beside it, which would then be out of reach.)
                let floating = self.theme.floating();
                if let Some(path) = dock.find_tab(&Tab::Viewport) {
                    let node = &mut dock[path.node_path()];
                    let alone = node.tabs_count() == 1;
                    node.set_tab_bar_hidden(floating && alone);
                }
                egui_dock::DockArea::new(&mut dock)
                    .style(self.theme.dock_style(ui.style()))
                    .show_close_buttons(true)
                    .hidable_tab_bars(floating)
                    .show_inside(ui, self);
                self.dock = dock;
            });
    }

    /// Hides the menu bar, status bar and dock, leaving the viewport (with
    /// its tool strip and options bar), or shows them again.
    pub(super) fn toggle_panels(&mut self, ctx: &egui::Context) {
        self.panels_hidden ^= true;
        // Say how to get them back (the menu bar is gone too): in a toast
        // only, as the status bar is hidden and would keep the message.
        let keys = ctx.format_shortcut(&HIDE_PANELS);
        let message = format!("Panels hidden. {keys} shows them again.");
        if self.panels_hidden {
            self.toasts.push(Notice::Info, message);
        } else {
            self.toasts.dismiss(&message);
        }
    }

    /// Shows `message` in the status bar and as a toast.
    pub(super) fn notify(&mut self, notice: Notice, message: impl Into<String>) {
        self.status = message.into();
        self.toasts.push(notice, self.status.clone());
    }

    /// Runs a finished job's follow-up with an editor context like a menu
    /// item's, on the document as the job's edit left it.
    fn run_follow_up(&mut self, follow_up: gw_plugin_api::FollowUp) {
        let camera = self.camera_focus();
        // Worked out again after the edit (and kept for the frame).
        let target = self.transform_target();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, target) else {
            return;
        };
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        follow_up(&mut editor);
    }

    /// Calls the plugins' frame hooks with an editor context like a menu
    /// item's, if a document is loaded.
    fn run_frame_hooks(&mut self, ui: &egui::Context) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            return;
        };
        let mut editor = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        for hook in self.registry.frame_hooks_mut() {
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
        if self.can_edit()
            && let Some(doc) = self.document.as_mut().and_then(Arc::get_mut)
        {
            self.history.undo(doc);
        }
    }

    fn redo_document(&mut self) {
        if self.can_edit()
            && let Some(doc) = self.document.as_mut().and_then(Arc::get_mut)
        {
            self.history.redo(doc);
        }
    }

    /// Whether the selection's local axes are being edited this frame: the
    /// Edit toggle is on, or D is held. Only with a selection.
    fn update_axes_editing(&mut self, ctx: &egui::Context) {
        let has_selection = self.shared.counts.selected > 0 || self.shared.face_counts.selected > 0;
        if !has_selection {
            self.shared.transform_settings.edit_axes = false;
        }
        let hold_d = !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| {
                i.key_down(egui::Key::D) && i.modifiers.is_none() && !i.pointer.secondary_down()
            });
        self.editing_axes = self.document.is_some()
            && has_selection
            && (self.shared.transform_settings.edit_axes || hold_d);
        if self.editing_axes {
            // Editing them only makes sense if they're used.
            self.shared.transform_settings.orientation = gw_plugin_api::Orientation::Local;
        }
    }

    /// Makes `axes` the selection's local axes, or (with `None`) goes back to
    /// the ones worked out from its shape.
    pub(super) fn set_local_axes(&mut self, axes: Option<Quat>) {
        let (Some(stats), Some((revision, mut target))) = (self.target_stats, self.target_cache)
        else {
            return;
        };
        match axes {
            Some(axes) => {
                remember_frame(&mut self.frames, stats, axes);
                target.orientation = axes;
                self.target_cache = Some((revision, target));
            }
            None => {
                self.frames.retain(|(s, _)| !s.same_as(&stats));
                self.target_cache = None;
            }
        }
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
        use gw_plugin_api::StandardView as Side;
        match camera_move {
            CameraMove::FrameScene => self.frame_scene(),
            CameraMove::FrameSelection if self.target_stats.is_some() => self.frame_selection(),
            CameraMove::FrameSelection => self.frame_scene(),
            CameraMove::ToggleProjection => self.camera.toggle_projection(),
            CameraMove::Look(side) => self.camera.set_standard_view(match side {
                Side::Front => StandardView::Front,
                Side::Back => StandardView::Back,
                Side::Left => StandardView::Left,
                Side::Right => StandardView::Right,
                Side::Top => StandardView::Top,
                Side::Bottom => StandardView::Bottom,
            }),
        }
    }

    fn set_tool(&mut self, tool: Option<usize>) {
        if tool == self.active_tool {
            return;
        }
        if let Some(old) = self.active_tool_mut() {
            // Apply what the tool had pending rather than lose it; it can be undone.
            let pending = old.take_pending();
            old.deactivate();
            // A stroke the tool won't finish now would keep the selection
            // busy for good. (A finished one is still read back and applied.)
            if self.pending_selection.as_ref().is_some_and(|p| !p.finished) {
                self.pending_selection = None;
                self.unsent_selection = None;
            }
            if let Some(command) = pending
                && self.can_edit()
            {
                self.execute(command);
            }
        }
        self.active_tool = tool;
        if let Some(i) = tool
            && let Some(key) = self.registry.tools_mut()[i].shortcut()
        {
            self.last_on_key.insert(key, i);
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
            .position(|t| t.group() == gw_plugin_api::ToolGroup::Select);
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
        let i = self.active_tool.filter(|_| !self.editing_axes)?;
        self.registry.tools_mut()[i]
            .shared_options()
            .depth_limit
            .then_some([near, far])
    }

    /// The selection's center (or the active layer's), recomputed only when
    /// the document changed: both scan every splat.
    fn transform_target(&mut self) -> Option<TransformTarget> {
        let doc = self.document.as_ref()?;
        if let Some((revision, target)) = self.target_cache
            && revision == doc.revision()
        {
            return Some(target);
        }
        let target = match doc.target_stats() {
            Some((stats, splats)) => {
                // Axes carried along by a transform just applied, or the ones
                // this selection had before (also after undo or redo), else
                // worked out from its shape.
                let hint = self.frame_hint.take();
                let carried = hint.filter(|(r, _)| *r == doc.revision()).map(|(_, f)| f);
                let orientation = match carried.or_else(|| recall_frame(&self.frames, &stats)) {
                    Some(frame) => frame,
                    None => {
                        // The scene's up axis is +Y of the reference, so a
                        // patch of ground gets its normal pointing up.
                        let reference = self.camera.up.to_y_up().inverse();
                        gw_core::bounds::principal_frame(stats.covariance, reference)
                    }
                };
                remember_frame(&mut self.frames, stats, orientation);
                self.target_stats = Some(stats);
                TransformTarget {
                    pivot: (stats.min + stats.max) * 0.5,
                    orientation,
                    selected: splats,
                    faces: doc.selected_face_count(),
                }
            }
            None => {
                self.target_stats = None;
                let layer = doc.active_layer();
                let pivot = edit::scene_sphere(doc, Some(layer)).map_or(Vec3::ZERO, |(c, _)| c);
                TransformTarget {
                    pivot,
                    orientation: doc.layers()[layer].transform.rotation,
                    selected: 0,
                    faces: 0,
                }
            }
        };
        self.target_cache = Some((doc.revision(), target));
        Some(target)
    }

    /// Asks the GPU what's seen at `pos` (a point in the viewport), to turn
    /// the camera to it once the answer is back.
    pub(super) fn request_focus(&mut self, pos: egui::Pos2, pixels_per_point: f32) {
        let rect = self.viewport_rect;
        if self.pending_pick.is_some() || !rect.contains(pos) {
            return;
        }
        let px = (pos - rect.min) * pixels_per_point;
        self.request_pick([px.x, px.y], pixels_per_point, PickUse::Focus);
    }

    /// A tool's pick: started now, or once the one being read back is done.
    /// A newer one replaces one still waiting.
    fn request_tool_pick(&mut self, px: [f32; 2], handle: PickHandle, pixels_per_point: f32) {
        if self.pending_pick.is_some() {
            self.queued_pick = Some((px, handle));
        } else {
            self.request_pick(px, pixels_per_point, PickUse::Tool(handle));
        }
    }

    /// Asks for the surface point at `px` (viewport pixels) with the
    /// current camera; [`Self::receive_pick`] hands it to `purpose`.
    fn request_pick(&mut self, px: [f32; 2], pixels_per_point: f32, purpose: PickUse) {
        let size = self.viewport_rect.size() * pixels_per_point;
        self.pick_request = Some(px);
        let ndc = glam::Vec2::new(
            px[0] / size.x.max(1.0) * 2.0 - 1.0,
            1.0 - px[1] / size.y.max(1.0) * 2.0,
        );
        self.pending_pick = Some(Pick {
            view: self.camera.view_matrix(),
            proj: self.camera.projection_matrix(size.x / size.y.max(1.0)),
            ndc,
            splat_depth: None,
            mesh_depth: None,
            purpose,
        });
    }

    /// Hands out a pick once it has been read back, from the splats and the
    /// meshes both: starts turning the camera to it, or gives it to the tool
    /// that asked. Then starts a queued pick, if any.
    fn receive_pick(&mut self, pixels_per_point: f32) {
        let Some(pick) = &mut self.pending_pick else {
            return;
        };
        if let Some(rs) = &self.render_state
            && let Some(res) = rs
                .renderer
                .write()
                .callback_resources
                .get_mut::<ViewportResources>()
        {
            if pick.splat_depth.is_none() {
                pick.splat_depth = match &mut res.splats {
                    Some(splats) => splats.poll_pick(&rs.device),
                    None => Some(None),
                };
            }
            if pick.mesh_depth.is_none() {
                pick.mesh_depth = res.scene.poll_pick(&rs.device);
            }
        }
        let (Some(splat_depth), Some(mesh_depth)) = (pick.splat_depth, pick.mesh_depth) else {
            return;
        };
        let Some(pick) = self.pending_pick.take() else {
            return;
        };
        // Whichever is nearer.
        let depth = match (splat_depth, mesh_depth) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let point = depth
            .map(|depth| pick.point_at(depth))
            .filter(|p| p.is_finite());
        match (pick.purpose, point) {
            (PickUse::Focus, Some(point)) => {
                self.focus_anim = Some(FocusAnim {
                    from: self.camera.target,
                    to: point,
                    start: f64::NAN,
                });
            }
            (PickUse::Focus, None) => {
                self.status = "Nothing solid under the cursor to focus on".into();
            }
            (PickUse::Tool(handle), point) => handle.finish(point),
        }
        if let Some((px, handle)) = self.queued_pick.take() {
            self.request_pick(px, pixels_per_point, PickUse::Tool(handle));
        }
    }

    /// Turns the camera a step towards the focused point.
    fn animate_focus(&mut self, ctx: &egui::Context) {
        let Some(anim) = &mut self.focus_anim else {
            return;
        };
        let now = ctx.input(|i| i.time);
        if anim.start.is_nan() {
            anim.start = now;
        }
        let t = ((now - anim.start) / FOCUS_SECONDS).clamp(0.0, 1.0) as f32;
        // Ease in and out.
        let s = t * t * (3.0 - 2.0 * t);
        let target = anim.from.lerp(anim.to, s);
        match self.camera.projection {
            Projection::Perspective => self.camera.look_at_from_eye(target),
            // Turning would tilt a standard view; slide over to the point instead.
            Projection::Orthographic => self.camera.target = target,
        }
        if t >= 1.0 {
            self.focus_anim = None;
        } else {
            ctx.request_repaint();
        }
    }

    /// Applies a finished selection once the GPU has read its hits back.
    fn receive_selection(&mut self) {
        // It's applied once a project save has let go of the document.
        if self.is_saving() {
            return;
        }
        let Some(hits) = self
            .with_gpu_splats(|splats, rs| splats.poll_selection(&rs.device))
            .flatten()
        else {
            return;
        };
        let Some(pending) = self.pending_selection.take() else {
            return;
        };
        if let Some(handle) = &pending.handle {
            handle.finish(hits);
            return;
        }
        let Some(doc) = &self.document else {
            return;
        };
        let command: Option<Box<dyn Command>> = match pending.tool {
            Some(tool) => self.registry.tools_mut().get_mut(tool).and_then(|t| {
                let faces = pending.faces.as_ref().map(FaceStroke::hits);
                t.receive_hits(&hits, &faces.unwrap_or_default(), doc)
            }),
            None => {
                let faces = pending.faces.as_ref().and_then(|f| {
                    FaceChange::from_hits(&*pending.label, doc, &f.hits(), pending.mode)
                });
                let splats = SelectionChange::from_hits(&*pending.label, doc, &hits, pending.mode);
                Batch::of(&pending.label, [boxed(splats), boxed(faces)])
            }
        };
        self.amendable = None;
        if let Some(command) = command
            && self.can_edit()
        {
            self.execute(command);
            if let (Some(key), Some(doc)) = (pending.amend, &self.document) {
                self.amendable = Some((key, doc.id(), doc.revision()));
            }
        }
        // The next stroke may take its geometry (see `FaceStroke::reusable`).
        self.last_face_stroke = pending.faces;
    }

    /// Shows why a plugin's shader filter or colors didn't compile, if one didn't
    /// (the whole message goes to the log).
    fn receive_filter_error(&mut self) {
        let Some(rs) = &self.render_state else {
            return;
        };
        let renderer = rs.renderer.read();
        let Some(error) = renderer
            .callback_resources
            .get::<ViewportResources>()
            .and_then(|res| res.renderer.take_filter_error())
        else {
            return;
        };
        log::warn!("plugin shader: {error}");
        let first = error.lines().next().unwrap_or_default();
        let message = format!("A plugin's shader doesn't compile: {first} (details in the log)");
        // Not `notify`, which would borrow all of `self` while the renderer
        // (holding `error`) still is.
        self.status = message.clone();
        self.toasts.push(Notice::Error, message);
    }

    /// Takes histograms the GPU has read back, for panels to show.
    fn receive_histograms(&mut self, ctx: &egui::Context) {
        let Some((histograms, pending)) = self.with_gpu_splats(|splats, rs| {
            (
                splats.poll_histograms(&rs.device),
                splats.histograms_pending(),
            )
        }) else {
            return;
        };
        if histograms.is_some() {
            self.shared.histograms = histograms;
        }
        if pending {
            // Keep polling the readback even if nothing else moves.
            ctx.request_repaint();
        }
    }

    /// The values request to send to the GPU this frame, if none is out.
    fn next_values_request(&mut self) -> Option<ShaderValues> {
        if self.values_waiting.is_some() {
            return None;
        }
        let (shader, handle) = self.values_request.take()?;
        self.values_waiting = Some(handle);
        Some(shader)
    }

    /// Hands the values the GPU worked out to whoever asked. The request
    /// went out with last frame's drawing; if the splats it went to are gone
    /// (or there were none), it says so.
    fn receive_values(&mut self, ctx: &egui::Context) {
        if self.values_waiting.is_none() {
            return;
        }
        let polled = self.with_gpu_splats(|splats, rs| {
            (splats.poll_values(&rs.device), splats.values_pending())
        });
        let answer = match polled {
            Some((Some(answer), _)) => answer,
            Some((None, true)) => {
                // Keep polling the readback even if nothing else moves.
                ctx.request_repaint();
                return;
            }
            _ => Err("The splats changed before the values came back.".into()),
        };
        if let Some(handle) = self.values_waiting.take() {
            handle.finish(answer);
        }
    }

    /// Undoes the last edit if it is the selection made with `key` and
    /// nothing changed since: a selection made again with other settings
    /// replaces it (see `SelectionStep::amend`).
    fn undo_amendable(&mut self, key: Option<SelectionKey>) {
        let Some((last, id, revision)) = self.amendable.take() else {
            return;
        };
        if !self.can_edit() || Some(last) != key {
            return;
        }
        if let Some(doc) = self.document.as_mut().and_then(Arc::get_mut)
            && doc.id() == id
            && doc.revision() == revision
        {
            self.history.undo(doc);
        }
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
            self.drawn_faces = doc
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
            let subsets: Vec<FaceSubset> = self.drawn_faces.values().cloned().collect();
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

    /// Applies what tools and panels asked for this frame, then queues the
    /// splat rendering into the viewport's reserved slot.
    fn finish_frame(&mut self, ctx: &egui::Context) {
        let tool_name = self.active_tool_name();
        let tint_selected = self.editing_axes
            || self
                .active_tool
                .is_none_or(|i| self.registry.tools_mut()[i].shows_selection());
        let mut request = None;
        let mut preview = None;
        let mut layer_previews = Vec::new();
        let mut lattice_preview = None;
        for action in std::mem::take(&mut self.frame_actions) {
            match action {
                ToolAction::Execute(command) => {
                    if self.can_edit() {
                        self.execute(command);
                    }
                }
                ToolAction::Select(step) => {
                    if step.begin && self.pending_selection.is_none() {
                        let (tool, paint) = match &step.purpose {
                            StrokeUse::Select | StrokeUse::Handle(_) => (None, None),
                            StrokeUse::Tool { preview, .. } => (self.active_tool, *preview),
                        };
                        let handle = match &step.purpose {
                            StrokeUse::Handle(handle) => Some(handle.clone()),
                            _ => None,
                        };
                        if step.amend.is_some() {
                            self.undo_amendable(step.amend);
                        }
                        // Attribute and shader filters select splats only,
                        // and leave the faces' selection as it is.
                        let by_attributes = matches!(
                            step.shape,
                            SelectionShape::Attributes(_) | SelectionShape::Shader(_)
                        );
                        // Tools that take faces get every face touched.
                        let whole = match &step.purpose {
                            StrokeUse::Select => Some(step.whole_gaussian),
                            StrokeUse::Tool { faces, .. } => faces.then_some(true),
                            StrokeUse::Handle(_) => None,
                        };
                        let faces = match (&self.document, whole) {
                            (Some(doc), Some(whole))
                                if !by_attributes && !doc.placed_primitives().is_empty() =>
                            {
                                let rect = self.viewport_rect;
                                let size = rect.size() * ctx.pixels_per_point();
                                let aspect = rect.width() / rect.height().max(1.0);
                                let view = self.camera.view_matrix();
                                let proj = self.camera.projection_matrix(aspect);
                                let size = [size.x, size.y];
                                // The last stroke's, if nothing it was made
                                // from changed: heavy meshes take a while.
                                match self.last_face_stroke.take() {
                                    Some(mut last)
                                        if last.reusable(doc, view, proj, size, whole) =>
                                    {
                                        last.reset();
                                        Some(last)
                                    }
                                    _ => Some(FaceStroke::new(doc, view, proj, size, whole)),
                                }
                            }
                            _ => None,
                        };
                        self.pending_selection = Some(PendingSelection {
                            mode: step.mode,
                            label: step
                                .label
                                .or_else(|| tool_name.clone())
                                .unwrap_or_else(|| "Select".into()),
                            tool,
                            handle,
                            paint,
                            amend: step.amend,
                            finished: false,
                            faces,
                            face_preview: None,
                        });
                    }
                    if let Some(pending) = &mut self.pending_selection {
                        pending.finished |= step.finish;
                        if let (Some(faces), Some(doc)) = (&mut pending.faces, &self.document) {
                            if faces.needs_seen(&step.shape, step.depth)
                                && let Some(seen) =
                                    edit::render_face_ids(self.render_state.as_ref(), doc, faces)
                            {
                                faces.set_seen(seen);
                            }
                            faces.step(doc, &step.shape, step.depth, step.begin);
                            // (A tool's hits aren't a selection to show.)
                            if pending.tool.is_none() {
                                let masks = masks_faces(self.render_state.as_ref());
                                let preview = face_preview(doc, faces, pending.mode, masks);
                                pending.face_preview = Some(preview);
                            }
                        }
                        request = Some(SelectionRequest {
                            shape: step.shape,
                            whole_gaussian: step.whole_gaussian,
                            depth: step.depth,
                            begin: step.begin,
                            finish: step.finish,
                        });
                    }
                }
                // A flattened (or NaN) preview would draw garbage: show none.
                ToolAction::PreviewTransform(delta) if gw_core::transform::is_invertible(delta) => {
                    preview = Some(delta)
                }
                ToolAction::PreviewTransform(_) => {}
                ToolAction::CommitTransform { delta, name } => {
                    preview = None;
                    let soft = self.soft_field();
                    if self.can_edit()
                        && let Some(doc) = &self.document
                        && let Some(command) =
                            transform_command_soft(doc, delta, name, soft.as_ref())
                    {
                        // A transformed selection keeps its axes, turned along.
                        let frame = self
                            .frame_target
                            .filter(|t| t.is_selection())
                            .map(|t| rotation_part(Mat3::from_mat4(delta)) * t.orientation);
                        self.execute(command);
                        if let (Some(frame), Some(doc)) = (frame, &self.document) {
                            self.frame_hint = Some((doc.revision(), frame.normalize()));
                        }
                    }
                }
                ToolAction::SetActiveLayer(layer) => {
                    if let Some(doc) = self.document.as_mut().and_then(Arc::get_mut)
                        && doc.layers().get(layer).is_some_and(|l| !l.removed)
                    {
                        doc.set_active_layer(layer);
                        // The transform target follows the active layer.
                        self.target_cache = None;
                    }
                }
                ToolAction::PreviewLayer { index, layer } => layer_previews.push((index, layer)),
                ToolAction::PreviewLattice(lattice) => lattice_preview = Some(lattice),
                ToolAction::SetLocalAxes(axes) => self.set_local_axes(axes),
                ToolAction::BakeMesh(request, handle) => match &self.document {
                    Some(doc) => {
                        let lighting = lighting::to_render(&self.shared.lighting, self.camera.up);
                        self.jobs.start_bake(ctx, doc, &request, lighting, handle);
                    }
                    None => handle.finish(JobOutcome::Failed("Nothing to bake.".into())),
                },
                ToolAction::RequestHistograms(request) => self.histogram_request = Some(request),
                ToolAction::ComputeValues(shader, handle) => {
                    if let Some((_, replaced)) = self.values_request.replace((shader, handle)) {
                        replaced.finish(Err("Replaced by a newer request.".into()));
                    }
                }
                ToolAction::SetSplatColors(colors) => self.shared.splat_colors = colors,
                ToolAction::Pick(px, handle) => {
                    self.request_tool_pick(px, handle, ctx.pixels_per_point());
                }
                ToolAction::ShowPanel(title) => self.show_tab(Tab::Panel(title)),
                ToolAction::OpenDialog(mode) => {
                    let mode = match mode {
                        OpenMode::Open => LoadMode::Open,
                        OpenMode::Import => LoadMode::Import,
                        OpenMode::Environment => LoadMode::Environment,
                    };
                    self.loader.open_dialog(ctx, mode);
                }
                ToolAction::SetEnvironment(image) => {
                    self.environment_base = image.clone();
                    self.use_environment(image);
                }
                ToolAction::CaptureEnvironment(handle) => self.start_environment_capture(handle),
                ToolAction::RunFolderJob(job) => {
                    if self.document.is_some() {
                        let folder = (self.pick_folder)(&job.title);
                        self.jobs.start_folder(ctx, job, folder);
                    } else {
                        job.handle
                            .finish(JobOutcome::Failed("Open a scene first.".into()));
                    }
                }
                ToolAction::Status(message) => self.status = message,
                ToolAction::MoveCamera(camera_move) => self.move_camera(camera_move),
                ToolAction::CopyText(text) => ctx.copy_text(text),
                ToolAction::RunJob(job) => {
                    if self.document.is_some() {
                        self.jobs.start(ctx, job);
                    } else {
                        job.handle
                            .finish(JobOutcome::Failed("Open a scene first.".into()));
                    }
                }
                ToolAction::RunViewJob(job) => match &self.document {
                    Some(doc) => {
                        // No Mip filter: the meshing field widens splats
                        // without dimming them, and the views must see them
                        // the same way. Dimmed, bars thinner than a pixel
                        // (railings) looked see-through and were carved.
                        let mut layers = edit::layer_params(doc, &[]);
                        if job.request.alone {
                            for (i, params) in layers.iter_mut().enumerate() {
                                params.visible = i == job.request.layer;
                            }
                        }
                        let frame = jobs::depth_frame(layers, false, job.request.only_selected);
                        self.jobs
                            .start_views(self.render_state.as_ref(), doc, job, frame);
                    }
                    None => job
                        .handle
                        .finish(JobOutcome::Failed("Open a scene first.".into())),
                },
            }
        }
        self.sync_gpu();
        if self.pending_selection.is_some() || self.pending_pick.is_some() {
            // Keep polling the GPU readback even if the mouse is still.
            ctx.request_repaint();
        }
        // GPU work goes out with the viewport's paint callback, and egui
        // drops a discarded pass's paint (a pass laid out again at once, as
        // when a toast appears): it waits for the next pass, the selection
        // step here and the pick, histograms and values left in their
        // fields below. Without that, a stroke whose step was lost would
        // keep the selection busy for good. The step left from before goes
        // first, and one made now waits a pass behind it.
        if ctx.will_discard() {
            if request.is_some() {
                self.unsent_selection = request;
            }
            self.viewport_slot = None;
            return;
        }
        let request = match self.unsent_selection.take() {
            Some(unsent) => {
                self.unsent_selection = request;
                Some(unsent)
            }
            None => request,
        };

        let Some(ViewportSlot {
            painter,
            slot,
            rect,
            render_rect,
        }) = self.viewport_slot.take()
        else {
            return;
        };
        let soft = preview.and_then(|_| self.soft_field());
        let Some(doc) = &self.document else {
            return;
        };
        // Selected faces being transformed show moved (worked out again
        // only when the move or the document changes).
        let moved_faces = match preview {
            Some(delta) if self.shared.face_counts.selected > 0 || soft.is_some() => {
                let key = (
                    doc.revision(),
                    delta,
                    soft.as_ref().map_or(0, |f| Arc::as_ptr(f) as usize),
                );
                if self.moved_faces.as_ref().is_none_or(|(k, _)| *k != key) {
                    let scenes = faces::preview_transformed_faces(doc, delta, soft.as_deref());
                    self.moved_faces = Some((key, scenes));
                }
                self.moved_faces
                    .as_ref()
                    .map_or_else(Vec::new, |(_, scenes)| scenes.clone())
            }
            _ => {
                self.moved_faces = None;
                Vec::new()
            }
        };
        // A layer being previewed with a different node tree (like hiding
        // a node in the outliner) shows that tree.
        let preview_scenes: Vec<_> = layer_previews
            .iter()
            .filter_map(|(i, l)| Some((*i, l.mesh_scene()?.clone())))
            .chain(moved_faces)
            .collect();
        // A preview can show meshes the document doesn't have (like the
        // Outer Shell panel's tinted faces): upload them, again after edits
        // (syncing with the document alone drops them), and drop them after.
        let ids: Vec<Id> = preview_scenes
            .iter()
            .flat_map(|(_, s)| s.nodes.iter().filter_map(|n| n.mesh.as_ref()))
            .flat_map(|m| m.primitives.iter().map(|p| p.id))
            .collect();
        let had_previews = self
            .preview_meshes
            .as_ref()
            .is_some_and(|(_, ids)| !ids.is_empty());
        if !ids.is_empty() || had_previews {
            let key = (doc.revision(), ids);
            if self.preview_meshes.as_ref() != Some(&key) {
                let scenes = preview_scenes.iter().map(|(_, s)| s);
                let subsets: Vec<FaceSubset> = self.drawn_faces.values().cloned().collect();
                edit::sync_meshes(self.render_state.as_ref(), doc, scenes, &subsets);
                self.preview_meshes = Some(key);
            }
        }
        let mut layers = edit::layer_params(doc, &layer_previews);
        let mut selection_transform = None;
        if let Some(delta) = preview {
            // (Soft selection moves splats near selected faces too.)
            if self.shared.counts.selected > 0 || soft.is_some() {
                selection_transform = Some(delta);
            } else if self.shared.face_counts.selected > 0 {
                // Only the faces move (shown above).
            } else if let Some(active) = layers.get_mut(doc.active_layer()) {
                // Nothing selected: the whole active layer moves.
                active.model = delta * active.model;
            }
        }
        let mut mesh_draws = Vec::new();
        // What each draw places, if it's the document's (not a preview's).
        let mut placed = Vec::new();
        for (i, layer) in doc.layers().iter().enumerate() {
            let preview = preview_scenes.iter().find(|(index, _)| *index == i);
            let scene = preview.map_or_else(|| layer.mesh_scene(), |(_, scene)| Some(scene));
            if let Some(scene) = scene {
                let mut draws = Vec::new();
                gw_render::scene::collect_draws(scene, &layers[i], &mut draws);
                for mut draw in draws {
                    let key = preview.is_none().then_some(PlacedPrimitive {
                        layer: i,
                        node: draw.node,
                        primitive: draw.primitive,
                    });
                    // With hidden faces, the rest (if any are left).
                    if let Some(drawn) = key.and_then(|k| self.drawn_faces.get(&k)) {
                        if drawn.indices.is_empty() {
                            continue;
                        }
                        draw.primitive = drawn.id;
                    }
                    mesh_draws.push(draw);
                    placed.push(key);
                }
            }
        }
        let shown = shown_faces(
            self.pending_selection.as_ref(),
            doc,
            &mut self.face_highlights,
            [tint_selected, self.shared.view_settings.tint_locked],
            masks_faces(self.render_state.as_ref()),
        );
        let highlights = placed
            .iter()
            .enumerate()
            .flat_map(|(draw, key)| {
                let key = key.as_ref();
                let faces = key.and_then(|k| shown.get(k));
                faces.into_iter().flatten().map(move |f| FaceHighlight {
                    draw,
                    primitive: key.map_or(Id(0), |k| k.primitive),
                    locked: f.locked,
                    faces: f.faces.clone(),
                    key: f.key,
                })
            })
            .collect();
        let shadow_region = self
            .shadow_region
            .get(doc, || edit::scene_sphere(doc, None));
        let relight = lighting::relight(
            &self.shared.lighting,
            self.camera.up,
            self.environment_irradiance
                .get(self.shared.environment.as_deref()),
            shadow_region,
        );
        let extras = FrameExtras {
            selection: request,
            selection_preview: self
                .pending_selection
                .as_ref()
                .filter(|p| p.tool.is_none() && p.handle.is_none())
                .map(|p| p.mode),
            paint_preview: self.pending_selection.as_ref().and_then(|p| p.paint),
            hide_selection: !tint_selected,
            layers,
            selection_transform,
            selection_lattice: lattice_preview.filter(|_| self.shared.counts.selected > 0),
            selection_soft: soft.filter(|_| selection_transform.is_some()),
            pick: self.pick_request.take(),
            depth_range: self.shown_depth_range(),
            mesh_draws,
            face_highlights: highlights,
            lighting: gw_render::Lighting {
                splat_shadow_region: shadow_region,
                ..self.viewport_lighting()
            },
            splat_exposure: self.shared.lighting.splat_exposure(),
            relight,
            histograms: self.histogram_request.take(),
            values: self.next_values_request(),
            splat_colors: self.shared.splat_colors.clone(),
            geometry: self.scene_painter.take(),
        };
        let shape = viewport::viewport_shape(
            ctx,
            rect,
            render_rect,
            &self.camera,
            &self.shared.view_settings,
            extras,
        );
        painter.set(slot, shape);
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
            && !self.editing_axes
            && let Some(tool) = self.active_tool_mut()
        {
            tool.claim_keys(ctx);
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
            self.show_controls ^= true;
        }
        if pressed(HIDE_PANELS) {
            self.toggle_panels(ctx);
        }
        if pressed(OPEN) {
            self.loader.open_dialog(ctx, LoadMode::Open);
        }
        if pressed(S::new(M::COMMAND, Key::PageDown)) {
            self.cycle_workspace(1);
        } else if pressed(S::new(M::COMMAND, Key::PageUp)) {
            self.cycle_workspace(-1);
        }
        if pressed(S::new(M::NONE, Key::Escape)) {
            // One layer per press: the drag in progress, then the tool's
            // pending edit (or the axes editor). The tool stays active, as in
            // Blender or Photoshop.
            let has_tool = self.editing_axes || self.active_tool.is_some();
            if self.viewport_press && has_tool {
                // The tool hears of it in `viewport_tab`, which has its context.
                self.press_cancelled = true;
                // A stroke the tool won't finish would keep the selection busy.
                if self.pending_selection.as_ref().is_some_and(|p| !p.finished) {
                    self.pending_selection = None;
                    self.unsent_selection = None;
                }
            } else if self.shared.transform_settings.edit_axes {
                self.shared.transform_settings.edit_axes = false;
            } else if let Some(tool) = self.active_tool_mut() {
                tool.cancel();
            }
        }

        // Letter shortcuts, but not while flying (WASD/QE are movement keys,
        // Shift and Ctrl change speed).
        if flying {
            return;
        }
        // Each key with the tools on it, in strip order (by group, then as
        // registered).
        let tools = self.registry.tools_mut();
        let strip_order = |i: usize| {
            let group = tools[i].group();
            gw_plugin_api::ToolGroup::ALL
                .iter()
                .position(|&g| g == group)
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

    fn menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                let open = egui::Button::new("Open…").shortcut_text(ctx.format_shortcut(&OPEN));
                if ui.add(open).on_hover_text("Replace the scene").clicked() {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Open);
                }
                self.open_recent_menu(ui, ctx);
                let has_doc = self.document.is_some();
                let no_doc = (!has_doc).then_some("Open a file first.");
                if widgets::add_unless(ui, no_doc, egui::Button::new("Import…"))
                    .on_hover_text("Add a file to the scene as a new layer")
                    .clicked()
                {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Import);
                }
                if ui
                    .button("Environment map…")
                    .on_hover_text("Light meshes with an HDRI (.hdr, .exr)")
                    .clicked()
                {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Environment);
                }
                self.menu_items_ui(ui, Menu::File);
                ui.separator();
                ui.add_enabled_ui(has_doc, |ui| {
                    let save = egui::Button::new("Save Project")
                        .shortcut_text(ctx.format_shortcut(&SAVE_PROJECT));
                    if ui
                        .add(save)
                        .on_hover_text(
                            "Save all layers, splat states, camera and lighting as a \
                             .gwproj file, to carry on later",
                        )
                        .clicked()
                    {
                        ui.close();
                        self.save_project(ctx, false);
                    }
                    let save_as = egui::Button::new("Save Project As…")
                        .shortcut_text(ctx.format_shortcut(&SAVE_PROJECT_AS));
                    if ui.add(save_as).clicked() {
                        ui.close();
                        self.save_project(ctx, true);
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Save visible splat layers as").weak());
                    let writers: Vec<_> = self
                        .registry
                        .formats()
                        .iter()
                        .filter(|f| f.can_write())
                        .cloned()
                        .collect();
                    for format in writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.save_as(ctx, format);
                        }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Save visible mesh layers as").weak())
                        .on_hover_text(
                            "glTF keeps the node tree, materials and textures; \
                             PLY is one mesh with vertex colors.",
                        );
                    let mesh_writers: Vec<_> = self
                        .registry
                        .mesh_formats()
                        .iter()
                        .filter(|f| f.can_write())
                        .cloned()
                        .collect();
                    for format in mesh_writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.save_mesh_as(ctx, format);
                        }
                    }
                    // Plugins' project formats; Save Project writes Gausswerk's.
                    let scene_writers: Vec<_> = self
                        .registry
                        .project_formats()
                        .iter()
                        .filter(|f| f.can_write() && !crate::loader::is_native(&***f))
                        .cloned()
                        .collect();
                    if !scene_writers.is_empty() {
                        ui.separator();
                        ui.label(egui::RichText::new("Export scene as").weak())
                            .on_hover_text(
                                "The whole scene, in another program's format: what it \
                                 keeps depends on the format. Save Project keeps everything.",
                            );
                    }
                    for format in scene_writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.export_scene(ctx, format);
                        }
                    }
                })
                .response
                .on_disabled_hover_text("Open a file first.");
            });
            ui.menu_button("Edit", |ui| {
                self.undo_redo_items(ui);
                // Cut, copy and paste come first (the Clipboard plugin).
                self.menu_items_ui(ui, Menu::Edit);
            });
            ui.menu_button("View", |ui| {
                // Also at the right end of the viewport's options bar.
                let view = &mut self.shared.view_settings;
                ui.checkbox(&mut view.grid, "Grid");
                ui.checkbox(&mut view.origin_axes, "Origin axes");
                ui.checkbox(&mut view.view_cube, "View cube");
                // Framing, the projection, Mip filter, rings and standard
                // views (the View Menu plugin).
                self.menu_items_ui(ui, Menu::View);
                ui.separator();
                self.view_settings_ui(ui, true);
            });
            let panels = panel_infos(&mut self.registry);
            // The dialogs, and any panels that make or process splats.
            ui.menu_button("Splats", |ui| {
                for category in PanelCategory::ALL {
                    let operation =
                        matches!(category, PanelCategory::Generate | PanelCategory::Process);
                    let listed: Vec<_> = panels
                        .iter()
                        .filter(|p| p.category == category && (p.dialog || operation))
                        .collect();
                    if listed.is_empty() {
                        continue;
                    }
                    ui.label(egui::RichText::new(category.label()).weak());
                    for panel in listed {
                        // The ellipsis: it asks for settings before it runs.
                        let name = if panel.dialog {
                            format!("{}…", panel.title)
                        } else {
                            panel.title.clone()
                        };
                        if ui.button(name).clicked() {
                            self.show_tab(Tab::Panel(panel.title.clone()));
                            ui.close();
                        }
                    }
                }
                self.menu_items_ui(ui, Menu::Splats);
            });
            ui.menu_button("Window", |ui| {
                let tabs = dock::closable_tabs(&panels);
                for category in PanelCategory::ALL {
                    let in_category = tabs
                        .iter()
                        .filter(|t| t.category(&panels) == Some(category));
                    for (i, tab) in in_category.enumerate() {
                        if i == 0 {
                            ui.label(egui::RichText::new(category.label()).weak());
                        }
                        let path = self.dock.find_tab(tab);
                        let mut open = path.is_some();
                        if ui.checkbox(&mut open, tab.title()).changed() {
                            match path {
                                Some(path) => {
                                    self.dock.remove_tab(path);
                                }
                                None => dock::show_tab(&mut self.dock, tab.clone(), &panels),
                            }
                        }
                    }
                }
                ui.separator();
                if ui
                    .button("Reset layout")
                    .on_hover_text("Put the workspace's layout back as it was")
                    .clicked()
                {
                    self.reset_layout();
                    ui.close();
                }
                if ui
                    .button("New Workspace")
                    .on_hover_text("A workspace with this layout, to change as you like")
                    .clicked()
                {
                    self.new_workspace();
                    ui.close();
                }
                let hide = egui::Button::new(if self.panels_hidden {
                    "Show Panels"
                } else {
                    "Hide Panels"
                })
                .shortcut_text(ctx.format_shortcut(&HIDE_PANELS));
                if ui
                    .add(hide)
                    .on_hover_text("Leave only the viewport, or bring the panels back")
                    .clicked()
                {
                    self.toggle_panels(ctx);
                    ui.close();
                }
                ui.separator();
                ui.menu_button("Theme", |ui| {
                    for theme in Theme::ALL {
                        if ui.radio(self.theme == theme, theme.label()).clicked() {
                            self.theme = theme;
                            theme.apply(ui.ctx());
                            ui.close();
                        }
                    }
                });
            });
            ui.menu_button("Help", |ui| {
                let find = egui::Button::new("Find a Command…")
                    .shortcut_text(ctx.format_shortcut(&palette::shortcut()));
                if ui.add(find).clicked() {
                    self.palette.open();
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Controls").shortcut_text("F1"))
                    .clicked()
                {
                    self.show_controls = true;
                    ui.close();
                }
                if ui
                    .button("Plugins")
                    .on_hover_text("The plugins in this build and what they add")
                    .clicked()
                {
                    self.show_plugins = true;
                    ui.close();
                }
                if ui.button("Licenses").clicked() {
                    self.show_licenses = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("About Gausswerk").clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
            ui.separator();
            self.workspace_tabs(ui);
            // At the right end: where to look when you don't know where to look.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let keys = ctx.format_shortcut(&palette::shortcut());
                let search = egui::Button::new(format!(
                    "{}  Search commands",
                    gw_plugin_api::icons::MAGNIFYING_GLASS
                ))
                .shortcut_text(egui::RichText::new(keys).weak());
                if ui
                    .add(search)
                    .on_hover_text("Find any command, tool or panel by name")
                    .clicked()
                {
                    self.palette.open();
                }
            });
        });
    }

    /// Render and camera options, shared by the View menu and the Scene panel.
    /// The menu has items of its own for the projection and the standard
    /// views (`in_menu`).
    fn view_settings_ui(&mut self, ui: &mut egui::Ui, in_menu: bool) {
        if !in_menu {
            ui.horizontal(|ui| {
                for (projection, label) in [
                    (Projection::Perspective, "Perspective"),
                    (Projection::Orthographic, "Orthographic"),
                ] {
                    ui.selectable_value(&mut self.camera.projection, projection, label)
                        .on_hover_text("Toggle with 5");
                }
            });
        }
        let mut fov = self.camera.fov_y.to_degrees();
        let slider = egui::Slider::new(&mut fov, MIN_FOV_DEGREES..=MAX_FOV_DEGREES)
            .suffix("°")
            .text("Field of view");
        let perspective = self.camera.projection == Projection::Perspective;
        if ui
            .add_enabled(perspective, slider)
            .on_hover_text("Vertical field of view.")
            .on_disabled_hover_text("Only for perspective views. Zoom with the wheel.")
            .changed()
        {
            self.camera.fov_y = fov.to_radians();
        }
        if !in_menu {
            ui.horizontal_wrapped(|ui| {
                for side in gw_plugin_api::StandardView::ALL {
                    if ui
                        .button(side.label())
                        .on_hover_text(ui.ctx().format_shortcut(&side.shortcut()))
                        .clicked()
                    {
                        self.move_camera(CameraMove::Look(side));
                    }
                }
            });
        }
        ui.separator();
        egui::ComboBox::from_label("Up axis")
            .selected_text(self.camera.up.label())
            .show_ui(ui, |ui| {
                for axis in UpAxis::ALL {
                    ui.selectable_value(&mut self.camera.up, axis, axis.label());
                }
            });
        ui.add(
            egui::Slider::new(&mut self.shared.view_settings.max_sh_degree, 0..=3)
                .text("SH degree"),
        )
        .on_hover_text("Spherical-harmonic degree: view-dependent color detail.");
        ui.checkbox(
            &mut self.shared.view_settings.tint_locked,
            "Tint locked splats",
        )
        .on_hover_text("Show locked splats grayed out and tinted blue.");
        ui.add(
            egui::Slider::new(&mut self.camera.fly_speed, 0.01..=100.0)
                .logarithmic(true)
                .text("Fly speed"),
        );
        let units = ui
            .add(
                egui::Slider::new(
                    &mut self.walk_settings.units_per_meter,
                    WalkSettings::MIN_UNITS_PER_METER..=WalkSettings::MAX_UNITS_PER_METER,
                )
                .logarithmic(true)
                .text("Units per meter"),
            )
            .on_hover_text(
                "How many scene units make one meter, for walking (Tab while right-dragging): \
                 it sizes the player, speeds and gravity. Scans have arbitrary units. A larger \
                 value means the scene is smaller in meters, so the player is bigger in it. \
                 Saved with the project; the wheel changes it while walking.",
            );
        // Dragging resizes the player live; the document gets the value
        // (one undo step) once it's let go.
        if units.drag_stopped() || (units.changed() && !units.dragged()) {
            self.commit_units_per_meter();
        }
        let walk = &mut self.walk_settings;
        ui.add(
            egui::Slider::new(&mut walk.eye_height, 0.3..=3.0)
                .suffix(" m")
                .text("Eye height"),
        );
        ui.separator();
        let nav = &mut self.navigation.settings;
        let speeds = NavigationSettings::MIN_SPEED..=NavigationSettings::MAX_SPEED;
        ui.add(
            egui::Slider::new(&mut nav.look_speed, speeds.clone())
                .logarithmic(true)
                .suffix("×")
                .text("Look speed"),
        )
        .on_hover_text("How fast right-drag turns the view (flying and walking).");
        ui.add(
            egui::Slider::new(&mut nav.orbit_speed, speeds)
                .logarithmic(true)
                .suffix("×")
                .text("Orbit speed"),
        )
        .on_hover_text("How fast middle-drag (or Alt + left drag) orbits.");
        ui.checkbox(&mut nav.zoom_to_cursor, "Zoom to the cursor")
            .on_hover_text(
                "The wheel and Ctrl + middle drag zoom towards what's under the cursor, and \
                 the point the view orbits around moves along. Off: they zoom towards that \
                 point.",
            );
        let mut smoothing_ms = nav.look_smoothing * 1000.0;
        if ui
            .add(
                egui::Slider::new(
                    &mut smoothing_ms,
                    0.0..=NavigationSettings::MAX_SMOOTHING * 1000.0,
                )
                .suffix(" ms")
                .text("Look smoothing"),
            )
            .on_hover_text(
                "How long the view lags behind the mouse while looking around. A little \
                 evens out choppy turning; 0 turns it off.",
            )
            .changed()
        {
            nav.look_smoothing = smoothing_ms / 1000.0;
        }
        ui.checkbox(&mut nav.invert_y, "Invert mouse look")
            .on_hover_text("Reverses vertical dragging when flying, walking and orbiting.");
    }
}

/// Asks for a folder, with a title saying what for.
type FolderPicker = Box<dyn FnMut(&str) -> Option<std::path::PathBuf>>;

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

fn panel_infos(registry: &mut gw_plugin_api::Registry) -> Vec<dock::PanelInfo> {
    registry
        .panels_mut()
        .iter()
        .map(|p| dock::PanelInfo {
            title: p.title().to_owned(),
            category: p.category(),
            dialog: p.is_dialog(),
            section: p.in_properties() && !p.is_dialog(),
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
        self.step_environment_capture(&ctx);
        self.animate_focus(&ctx);
        // The unsaved-changes dialog and the command palette take the
        // keyboard (Escape, Enter).
        if self.unsaved_prompt.is_none() && !self.palette.is_open() {
            self.handle_shortcuts(&ctx);
        }
        self.update_axes_editing(&ctx);
        let job_message = self.poll_job(&ctx);
        self.sync_gpu();
        if let Some(doc) = self.document.as_deref()
            && self.shared.sh_usage.update(doc)
        {
            ctx.request_repaint();
        }
        // After the sync, which shows the scene summary when splats change.
        if let Some((notice, message, edited)) = job_message {
            self.notify(notice, message);
            if let Some(revision) = edited {
                self.toasts.offer_undo(revision);
            }
        }
        self.frame_target = self.transform_target();
        self.shared.tool_preview = self.next_tool_preview.take();
        if self.unsaved_prompt.is_none() && !self.palette.is_open() {
            self.menu_shortcuts(&ctx);
        }
        // Before the panels, so the keys it takes (arrows, Enter) don't reach
        // them, and what it runs shows this frame.
        if self.unsaved_prompt.is_none() {
            self.palette_ui(&ctx);
        }

        // Before any panel, so they draw over it.
        self.backdrop = self.theme.floating().then(|| {
            let painter = ui.painter().clone();
            Backdrop {
                gradient: painter.add(egui::Shape::Noop),
                scene: painter.add(egui::Shape::Noop),
                rect: ui.max_rect(),
                painter,
            }
        });
        let gap = Theme::floating_gap();
        let side = |top, bottom| egui::Margin {
            left: gap,
            right: gap,
            top,
            bottom,
        };

        if self.panels_hidden {
            // The viewport alone, a gap from the window's edges in the
            // Floating theme (its tool strip and options bar are cards).
            let margin = if self.theme.floating() { gap } else { 0 };
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.inner_margin(margin))
                .show(ui, |ui| self.viewport_tab(ui));
        } else {
            self.panels_ui(ui, &ctx, side(gap, 0), side(0, gap));
        }

        self.dialogs_ui(&ctx);
        self.jobs_tray(&ctx);
        let revision = self.document.as_ref().map(|doc| doc.revision());
        if self.toasts.ui(&ctx, self.viewport_rect, revision) {
            self.undo_document();
        }
        self.controls_window(&ctx);
        self.licenses_window(&ctx);
        self.about_window(&ctx);
        self.plugins_window(&ctx);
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
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        crate::walk::intercept_tab(&mut self.walk, raw_input);
        #[cfg(target_arch = "wasm32")]
        crate::pointer_lock::push_motion(raw_input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let persisted = Persisted {
            dock: self.dock.clone(),
            theme: self.theme,
            view: self.shared.view_settings.clone(),
            up_axis: UpAxis::ALL
                .iter()
                .position(|a| *a == self.camera.up)
                .unwrap_or(1),
            fly_speed: self.camera.fly_speed,
            orthographic: self.camera.projection == Projection::Orthographic,
            fov_degrees: self.camera.fov_y.to_degrees(),
            lighting: self.shared.lighting.clone(),
            walk: self.walk_settings.clone(),
            navigation: self.navigation.settings.clone(),
            layout_version: LAYOUT_VERSION,
            plugin_settings: {
                let mut settings = self.plugin_settings.clone();
                settings.extend(self.registry.save_settings());
                settings
            },
            plugin_approvals: self.plugin_approvals.clone(),
            palette_recent: self.palette.recent.clone(),
            workspaces: self
                .workspaces
                .to_save(&self.dock, &panel_infos(&mut self.registry)),
            workspace: self.workspaces.active,
            recent_files: self.recent_files.clone(),
        };
        eframe::set_value(storage, STORAGE_KEY, &persisted);
    }
}

#[cfg(test)]
mod tests;

/// How many selections' axes are remembered.
const REMEMBERED_FRAMES: usize = 64;

fn recall_frame(frames: &[(SelectionStats, Quat)], stats: &SelectionStats) -> Option<Quat> {
    frames
        .iter()
        .rev()
        .find(|(s, _)| s.same_as(stats))
        .map(|(_, frame)| *frame)
}

fn remember_frame(frames: &mut Vec<(SelectionStats, Quat)>, stats: SelectionStats, frame: Quat) {
    frames.retain(|(s, _)| !s.same_as(&stats));
    frames.push((stats, frame));
    if frames.len() > REMEMBERED_FRAMES {
        frames.remove(0);
    }
}

/// Whether the renderer highlights faces by bitset
/// (`SceneRenderer::masks_faces`, which needs this feature).
fn masks_faces(render_state: Option<&egui_wgpu::RenderState>) -> bool {
    render_state.is_some_and(|rs| {
        rs.device
            .features()
            .contains(eframe::wgpu::Features::PRIMITIVE_INDEX)
    })
}

/// `primitive`'s triangles that `words` marks, as the renderer takes them:
/// the bitset itself with `masks`, else their vertex indices.
fn highlight_faces(
    primitive: &gw_core::mesh::Primitive,
    words: &[u32],
    masks: bool,
) -> HighlightFaces {
    if masks {
        HighlightFaces::Bits(words.into())
    } else {
        HighlightFaces::Indices(faces::marked_indices(primitive, words).into())
    }
}

/// The face selection `stroke` would make with `mode`, for highlighting.
fn face_preview(
    doc: &Document,
    stroke: &FaceStroke,
    mode: SelectionMode,
    masks: bool,
) -> FacePreview {
    let preview = stroke.preview(doc, mode);
    let placed = doc.placed_primitives();
    preview
        .iter()
        .filter_map(|(key, words)| {
            let p = placed.iter().find(|p| p.key == *key)?;
            Some((*key, Id::new(), highlight_faces(p.primitive, words, masks)))
        })
        .collect()
}

/// Faces of a placed primitive to highlight.
struct ShownFaces {
    /// Tinted as locked rather than selected.
    locked: bool,
    /// Identifies `faces`.
    key: Id,
    faces: HighlightFaces,
}

/// The faces to highlight, per placed primitive: with `show[0]`, the
/// selection a stroke would make while one is made, else the document's;
/// with `show[1]`, the locked ones. They're cached in `cache`, by
/// `FaceBits::id`; `masks`: as bitsets (see [`highlight_faces`]).
fn shown_faces(
    pending: Option<&PendingSelection>,
    doc: &Document,
    cache: &mut HashMap<Id, HighlightFaces>,
    [selected, locked]: [bool; 2],
    masks: bool,
) -> HashMap<PlacedPrimitive, Vec<ShownFaces>> {
    let mut out: HashMap<PlacedPrimitive, Vec<ShownFaces>> = HashMap::new();
    let preview = pending.and_then(|p| p.face_preview.as_ref());
    if let (true, Some(preview)) = (selected, preview) {
        for (key, id, faces) in preview {
            out.entry(*key).or_default().push(ShownFaces {
                locked: false,
                key: *id,
                faces: faces.clone(),
            });
        }
    }
    let mut flagged = Vec::new();
    if selected && preview.is_none() {
        flagged.extend(doc.selected_faces().into_iter().map(|f| (f, false)));
    }
    if locked {
        flagged.extend(
            doc.flagged_faces(FaceFlag::Locked)
                .into_iter()
                .map(|f| (f, true)),
        );
    }
    cache.retain(|id, _| flagged.iter().any(|((_, bits), _)| bits.id == *id));
    for ((placed, bits), locked) in flagged {
        let faces = cache
            .entry(bits.id)
            .or_insert_with(|| highlight_faces(placed.primitive, &bits.words, masks));
        out.entry(placed.key).or_default().push(ShownFaces {
            locked,
            key: bits.id,
            faces: faces.clone(),
        });
    }
    out
}
