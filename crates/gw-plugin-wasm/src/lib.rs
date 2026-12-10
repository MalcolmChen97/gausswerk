//! Sandboxed plugins: WebAssembly components that export the `plugin` world
//! of `wit/gausswerk.wit` (or more of `full-plugin`), run with wasmtime on
//! the desktop and wcmp on the web (see `engine.rs`).
//!
//! A component can only call the functions the host links in: the `host`
//! interface (reading the document it's lent, logging) and the parts of WASI
//! that Rust's std and other languages' runtimes need (clocks, random
//! numbers, stderr, a filesystem with no folders; see `wasi.rs`), with no
//! files, network or environment variables granted. It asks for edits by returning
//! [`Action`]s and calling the `editing` interface, which the host turns into
//! the same kind of commands a compiled-in plugin would make (see `edit.rs`).
//! Each call has a time limit and each plugin a memory limit; a plugin that
//! traps (crashes, overruns either) is switched off, and the app carries on.
//! Natively its calls run on a thread of its own and the app never waits
//! for them; on the web they run on the page. Their answers are used when
//! they come (see `calls.rs` and `answer.rs`).
//!
//! Each loaded component becomes an ordinary [`gw_plugin_api::Plugin`]
//! ([`WasmPlugin`]) whose menu items and panels forward to it, so the rest
//! of the app doesn't know it's sandboxed. A panel's UI is data: the plugin
//! lists its widgets, the host draws them (see `panel.rs` and `widget.rs`).
//! So is a tool's: the host sends it what the pointer does (and the keys
//! and surface points it asked for, and the drags of a gizmo it shows), and
//! it answers with selection strokes and marks to draw (see `tool.rs` and
//! `gizmo.rs`). Its file formats and background jobs run on worker
//! threads, each call in a fresh instance (see `format.rs`,
//! `mesh.rs` and `job.rs`; on the web, in a second instance kept for them,
//! `side.rs`); a mesh format may fetch the files a file refers
//! to, from its folder only (see `files.rs`). Compiled code can be kept
//! between runs (see `cache.rs`). Loading and starting a component is
//! `loading.rs`; the started instance its parts call through, `instance.rs`.
//!
//! What a plugin can do (its [`Right`]s) is read from what it imports,
//! before it starts ([`PluginHost::prepare`]), so the app can ask the user
//! first (see `rights.rs`), with what it says about itself in its
//! [`Manifest`], if it has one (see `manifest.rs`).
//!
//! Why components: a native library (`libloading`) would run with all of
//! the app's rights and needs a stable ABI, which Rust doesn't have; a
//! scripting language (Rhai, Lua) would tie authors to one language, while
//! a component can be written in any language with WIT tooling. And unlike
//! `gw-plugin-api`'s Rust traits, the WIT file is a contract both sides
//! generate bindings from, versioned on its own (`tests/compat.rs`).
//!
//! What the contract keeps to:
//! - Data crosses by copy, so calls are coarse: splats are read a chunk at
//!   a time, and what's too big to copy stays in the host behind a
//!   `resource`.
//! - What the host must know within a frame (the keys a tool takes) the
//!   plugin declares up front; only what can wait is asked for, and
//!   answered later.
//! - Asking for work (`start-job`, `editing`, `requests`, a tool's picks
//!   and gizmo) is a call into the host, recorded during the call and acted
//!   on once it returns, as a variant can't gain a case within a minor
//!   version.
//! - Nothing that comes back is trusted: views, indices, labels and shaders
//!   are checked as a compiled-in plugin's are, and a bad view shows why in
//!   place of the panel.
//! - Edits find what they touch when they're applied, in order, so a
//!   `select` after a delete leaves the deleted splats out, and an answer
//!   worked out on an older revision still applies.
//! - A tool hears events, not frames: it's called on pointer and key
//!   events, and asked for its marks after the document or the plugin
//!   changes, so an idle tool costs nothing.
//!
//! What it costs:
//! - wasmtime with Cranelift makes the build bigger and slower (hence the
//!   feature); compiled components are cached on disk, several times their
//!   size.
//! - Natively a slow call holds up only its plugin; on the web menus,
//!   panels and tools run on the page, which waits for them (formats and
//!   jobs too, in the single-threaded build).
//! - An edit made while a call or job holds its snapshot copies what it
//!   changes: the whole cloud for one changed splat.
//! - Edits are held twice while they're checked, and `set-splats` keeps
//!   every touched splat's old data for undo; a mesh being read and a
//!   fetched file are held twice at their peak.
//! - A dragged slider calls `update` and `view` every frame, and a view's
//!   images cross with every view. An active tool is called on every
//!   pointer move, keeping only the latest while an answer is to come, so a
//!   slow hover lags rather than queues.
//! - A plugin that isn't allowed is still compiled at start-up, to read
//!   its imports.
//! - In the threaded web build a call to a worker apart copies its data
//!   twice each way, and each plugin with formats or jobs has a worker
//!   holding the app's whole module.

mod answer;
mod app_control;
mod cache;
#[cfg(wcmp)]
mod call;
mod calls;
mod edit;
mod engine;
mod files;
mod format;
mod gizmo;
mod host;
mod instance;
mod job;
#[cfg(web_threads)]
mod lane;
mod loading;
mod manifest;
mod measure;
#[cfg_attr(
    not(wcmp),
    allow(dead_code, reason = "used on wcmp only; its tests run everywhere")
)]
mod memory;
mod mesh;
mod panel;
mod requests;
mod rights;
mod settings;
#[cfg(wcmp)]
mod side;
mod stderr;
mod tool;
mod wasi;
mod widget;
#[cfg(wire)]
mod wire;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::gw_core::{Document, SelectionMode, ShaderColors, ShaderFilter};
use gw_plugin_api::{EditorContext, Menu, MenuItem, Plugin, Registry, egui};

use self::answer::WasmFrameHook;
use self::bindings::exports::gausswerk::plugin::menus::{self, MenuItem as PluginMenuItem};
pub use self::bindings::exports::gausswerk::plugin::panels::{
    Choice, Event, Image, Number, Plot, Series, Shape, Slider, TextArea, Value, Widget, WidgetKind,
};
use self::bindings::exports::gausswerk::plugin::{formats, panels, tools};
use self::bindings::gausswerk::plugin::types;
pub use self::bindings::gausswerk::plugin::types::{Action, Line, Marker, Shader};
#[cfg(wcmp)]
pub use self::calls::CallMarks;
pub use self::calls::wait_for_calls;
use self::engine::Store;
pub use self::engine::{Error, why};
pub use self::files::MAX_FILES;
use self::host::State;
pub use self::instance::CallError;
use self::instance::{Instance, Owner, Running, Template, wait};
pub use self::loading::{Limits, PluginHost, Prepared};
pub use self::manifest::Manifest;
pub use self::rights::{INTERFACES, Right};
pub use self::widget::{MAX_IMAGE_SIDE, MAX_PLOT_POINTS, MAX_WIDGETS, check};

/// The version of `wit/gausswerk.wit` this host implements. Guests built
/// for it or an earlier 0.2 version load; others (0.1, a later 0.2, 0.3)
/// are refused with a message saying so.
pub const WIT_VERSION: &str = "0.2.3";

mod bindings {
    // Generates Rust types for the WIT records and variants, a `Host` trait
    // per imported interface (implemented in `host.rs`, `edit.rs`, ...), and
    // for each exported interface a `Guest` whose methods call it (and,
    // with wasmtime, a `GuestIndices` that finds it in a component). The
    // world's own struct (`FullPlugin`) is only used to link the imports: it
    // would refuse a component without every export, and the host looks for
    // each export on its own instead.
    crate::engine::bindgen!({
        path: "wit",
        world: "full-plugin",
        // Every host function may trap (fail the call), e.g. when a
        // document handle is used outside its call.
        imports: { default: trappable },
        // The host's types behind the resources it lends.
        with: {
            "gausswerk:plugin/host.document": crate::host::LentDocument,
            "gausswerk:plugin/splat-io.cloud-builder": crate::format::Building,
            "gausswerk:plugin/splat-io.cloud": crate::format::Writing,
            "gausswerk:plugin/splat-io.output": crate::format::Output,
            "gausswerk:plugin/job-control.progress": crate::job::LentProgress,
            "gausswerk:plugin/mesh-io.mesh-builder": crate::mesh::Building,
            "gausswerk:plugin/mesh-io.mesh-scene": crate::mesh::Writing,
            "gausswerk:plugin/files.resolver": crate::files::Lent,
            "gausswerk:plugin/editing.paint": crate::edit::PaintSettings,
            "gausswerk:plugin/editing.step": crate::edit::Step,
        },
    });
}

/// How often the engine's clock ticks: the time limits' granularity.
const TICK: Duration = Duration::from_millis(10);

/// Clock ticks in `time`.
fn ticks(time: Duration) -> u64 {
    time.as_millis().div_ceil(TICK.as_millis()) as u64
}

/// The time `ticks` of the clock make.
#[cfg(wcmp)]
fn time_of(ticks: u64) -> Duration {
    TICK.saturating_mul(ticks.try_into().unwrap_or(u32::MAX))
}

/// Gives the store's next call `ticks` of the clock to run (wcmp has no
/// clock: see `CallMarks`).
fn deadline(store: &mut Store<State>, ticks: u64) {
    // One tick more: the clock's next tick may come right after the call
    // starts, so `ticks` of them could make up to a tick less than the
    // limit. With one more, a call is never stopped before its limit, and at
    // most a tick after it.
    #[cfg(not(wcmp))]
    store.set_epoch_deadline(ticks.saturating_add(1));
    #[cfg(wcmp)]
    let _ = (store, ticks);
}

/// A component loaded by [`PluginHost::load`] or [`Prepared::start`].
pub struct WasmPlugin {
    name: String,
    path: PathBuf,
    /// Its compiled code came from the cache.
    cached: bool,
    rights: BTreeSet<Right>,
    manifest: Option<Manifest>,
    menu_items: Vec<PluginMenuItem>,
    panels: Vec<panels::PanelInfo>,
    formats: Vec<formats::FormatInfo>,
    mesh_formats: Vec<formats::MeshFormatInfo>,
    tools: Vec<tools::ToolInfo>,
    /// The tools' roles the plugin gives (`roles`), by tool id.
    tool_roles: std::collections::HashMap<String, gw_plugin_api::Role>,
    /// The menu items on the tools rail too (`roles`), by menu item id:
    /// their roles and icons.
    menu_item_roles: std::collections::HashMap<String, (gw_plugin_api::Role, &'static str)>,
    instance: Rc<Instance>,
}

impl WasmPlugin {
    /// The file it was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether its compiled code came from the cache rather than being
    /// compiled now.
    pub fn cached(&self) -> bool {
        self.cached
    }

    /// What it can do, from what it imports.
    pub fn rights(&self) -> &BTreeSet<Right> {
        &self.rights
    }

    /// What it says about itself, if it says anything.
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// Runs menu item `id` on `doc`, for the actions it returns (the
    /// edits and job it asks for are dropped: its menu items make them).
    /// Waits for the answer, unlike the app's calls: for tests and tools
    /// that drive a plugin.
    pub fn run_menu_item(&self, id: &str, doc: &Document) -> Result<Vec<Action>, CallError> {
        let (deliver, pending) = answer::pending();
        self.instance.run_menu_item(id, doc, deliver);
        self.instance.send(Some(doc));
        Ok(wait(pending)?.actions)
    }

    /// Its panels' ids and titles.
    pub fn panels(&self) -> impl Iterator<Item = (&str, &str)> {
        self.panels
            .iter()
            .map(|p| (p.id.as_str(), p.title.as_str()))
    }

    /// An error if the plugin has no panel `panel`.
    fn has_panel(&self, panel: &str) -> Result<(), CallError> {
        match self.panels.iter().any(|p| p.id == panel) {
            true => Ok(()),
            false => Err(CallError::Plugin(format!("no panel {panel}"))),
        }
    }

    /// Panel `panel`'s widgets for `doc`, as the plugin gave them (not
    /// [`check`]ed).
    pub fn view(&self, panel: &str, doc: &Document) -> Result<Vec<Widget>, CallError> {
        self.has_panel(panel)?;
        let pending = self.instance.ask_view(panel);
        self.instance.send(Some(doc));
        wait(pending)
    }

    /// Panel `panel`'s shapes in the scene, as the plugin gave them.
    pub fn overlay(&self, panel: &str, doc: &Document) -> Result<Vec<Shape>, CallError> {
        self.has_panel(panel)?;
        let pending = self.instance.ask_overlay(panel);
        self.instance.send(Some(doc));
        wait(pending)
    }

    /// Tells panel `panel` what the user did, for the actions it returns
    /// (the edits and job it asks for are dropped: its panel makes them).
    pub fn update(
        &self,
        panel: &str,
        event: &Event,
        doc: &Document,
    ) -> Result<Vec<Action>, CallError> {
        self.has_panel(panel)?;
        let (deliver, pending) = answer::pending();
        self.instance.update(panel, event, doc, deliver);
        self.instance.send(Some(doc));
        Ok(wait(pending)?.actions)
    }

    /// Why it was switched off, if it was.
    pub fn broken(&self) -> Option<&str> {
        self.instance.broken()
    }
}

impl Plugin for WasmPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_frame_hook(WasmFrameHook::new(Rc::clone(&self.instance)));
        for item in &self.menu_items {
            registry.register_menu_item(WasmMenuItem {
                item: item.clone(),
                rail: self.menu_item_roles.get(&item.id).copied(),
                instance: Rc::clone(&self.instance),
            });
        }
        for info in &self.panels {
            // The app tells panels apart by title, so one already taken
            // (by the app or another plugin) gets the plugin's name.
            let taken = |registry: &mut Registry, title: &str| {
                registry.panels_mut().iter().any(|p| p.title() == title)
            };
            let mut title = info.title.clone();
            let mut n = 1;
            while taken(registry, &title) {
                title = match n {
                    1 => format!("{} ({})", info.title, self.name),
                    n => format!("{} ({} {n})", info.title, self.name),
                };
                n += 1;
            }
            let instance = Rc::clone(&self.instance);
            let panel = panel::WasmPanel::new(info, title, instance);
            registry.register_panel(panel);
        }
        for info in &self.tools {
            let key = info.shortcut.as_deref().and_then(tool::letter_key);
            let shortcut = key.filter(|&key| !taken(registry, key));
            if key.is_some() && shortcut.is_none() {
                log::warn!("{}: the shortcut of {} is taken", self.name, info.name);
            }
            let keys = info
                .keys
                .iter()
                .filter_map(|name| {
                    let key = tool::tool_key(name);
                    if key.is_none() {
                        log::warn!("{}: {} can't have the key {name:?}", self.name, info.name);
                    }
                    key
                })
                .collect();
            let instance = Rc::clone(&self.instance);
            let role = self.tool_roles.get(&info.id).copied();
            let tool = tool::WasmTool::new(info.clone(), role, shortcut, keys, instance);
            registry.register_tool(tool);
        }
        for info in &self.formats {
            if let Some(format) =
                format::WasmFormat::new(info.clone(), Arc::clone(&self.instance.template))
            {
                registry.register_format(format);
            }
        }
        for info in &self.mesh_formats {
            if let Some(format) =
                mesh::WasmMeshFormat::new(info.clone(), Arc::clone(&self.instance.template))
            {
                registry.register_mesh_format(format);
            }
        }
    }
}

/// Whether the app or another tool already has `key` (pressed on its own).
fn taken(registry: &mut Registry, key: egui::Key) -> bool {
    // Held to edit the selection's axes.
    let app = [egui::Key::D];
    let alone = egui::KeyboardShortcut::new(egui::Modifiers::NONE, key);
    app.contains(&key)
        || registry
            .tools_mut()
            .iter()
            .any(|t| t.shortcut() == Some(key))
        || registry
            .menu_items_mut()
            .iter()
            .any(|m| m.shortcut() == Some(alone) || m.alt_shortcuts().contains(&alone))
}

/// One of a component's menu items.
struct WasmMenuItem {
    item: PluginMenuItem,
    /// Its role and icon on the tools rail, if it's there too.
    rail: Option<(gw_plugin_api::Role, &'static str)>,
    instance: Rc<Instance>,
}

impl MenuItem for WasmMenuItem {
    fn name(&self) -> &str {
        &self.item.label
    }

    fn menu(&self) -> Menu {
        match self.item.menu {
            menus::Menu::File => Menu::File,
            menus::Menu::Edit => Menu::Edit,
            menus::Menu::View => Menu::View,
            // The app has no Splats menu: its items go in the Edit menu.
            menus::Menu::Splats => Menu::Edit,
        }
    }

    fn role(&self) -> Option<gw_plugin_api::Role> {
        self.rail.map(|(role, _)| role)
    }

    fn icon(&self) -> &str {
        self.rail
            .map_or(gw_plugin_api::icons::PUZZLE_PIECE, |(_, icon)| icon)
    }

    fn hint(&self) -> Option<&str> {
        self.item.hint.as_deref()
    }

    fn disabled_hint(&self) -> Option<&str> {
        self.instance.broken()
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit() && self.instance.broken().is_none()
    }

    /// Its edits are made by the plugin's frame hook, later in the frame.
    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        self.instance
            .ask_menu_item(&self.item.label, &self.item.id, ctx.document());
    }
}

/// The calls [`allowing`] wraps, as the errors of what they allow name
/// them.
macro_rules! asking_calls {
    () => {
        "`run-menu-item`, `update`, `answered`"
    };
}
pub(crate) use asking_calls;

/// The calls [`allowing_tool`] wraps, as the errors name them.
macro_rules! tool_calls {
    () => {
        "a tool's `input`, `key`, `picked` or `gizmo-moved`"
    };
}
pub(crate) use tool_calls;

/// Calls `f` (`run-menu-item`, a panel's `update` or `answered`) with
/// `start-job`, edits and requests of the GPU allowed.
fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    job::allowing(store, |store| {
        edit::allowing(store, |store| {
            app_control::allowing(store, |store| requests::allowing(store, f))
        })
    })
}

/// Calls `f` (a tool's `input`, `key`, `picked` or `gizmo-moved`) with
/// `start-job`, edits, requests of the GPU, picks, previews and gizmos
/// allowed.
fn allowing_tool<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    allowing(store, |store| tool::allowing(store, f))
}

/// Does what a GPU action (`select-by-filter`, `set-splat-colors`) asks.
/// Also for those a job or a tool's hits asked for, done once their edit
/// is made (see `edit::Outcome`). Other actions are left to the caller.
fn apply_gpu(action: Action, ctx: &mut EditorContext<'_>) {
    match action {
        Action::SelectByFilter((shader, mode, label)) => {
            let (source, params) = shader_parts(shader);
            ctx.select_by_filter(ShaderFilter { source, params }, mode.into(), label);
        }
        Action::SetSplatColors(shader) => ctx.set_splat_colors(shader.map(shader_colors)),
        Action::Select(_) | Action::Status(_) => {}
    }
}

fn shader_colors(shader: Shader) -> ShaderColors {
    let (source, params) = shader_parts(shader);
    ShaderColors { source, params }
}

fn shader_parts(shader: Shader) -> (Arc<str>, Vec<[f32; 4]>) {
    let params = shader
        .params
        .into_iter()
        .take(ShaderFilter::MAX_PARAMS)
        .map(|(x, y, z, w)| [x, y, z, w])
        .collect();
    (shader.source.into(), params)
}

impl From<types::SelectionMode> for SelectionMode {
    fn from(mode: types::SelectionMode) -> Self {
        match mode {
            types::SelectionMode::Set => Self::Set,
            types::SelectionMode::Add => Self::Add,
            types::SelectionMode::Subtract => Self::Subtract,
            types::SelectionMode::Intersect => Self::Intersect,
        }
    }
}

impl From<SelectionMode> for types::SelectionMode {
    fn from(mode: SelectionMode) -> Self {
        match mode {
            SelectionMode::Set => Self::Set,
            SelectionMode::Add => Self::Add,
            SelectionMode::Subtract => Self::Subtract,
            SelectionMode::Intersect => Self::Intersect,
        }
    }
}
