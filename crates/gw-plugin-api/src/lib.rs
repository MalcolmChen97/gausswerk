//! The extension surface of Gausswerk. Every feature, built-in or third-party,
//! registers itself here instead of being wired into the app directly.
//!
//! A plugin is a crate that depends on this one only: [`gw_core`] (the
//! document, commands and undo), [`glam`], [`egui`] and the gizmo crate are
//! re-exported, so it builds against the same versions as the app. It
//! implements [`Plugin`] and registers its tools and panels in
//! [`Plugin::register`]. `crates/gw-plugin-example` is a small one to start
//! from; see `docs/plugins.md`.
//!
//! This crate is the contract: only what a plugin can't do without the app.
//! Helpers written on top of it (widgets, surface pickers, gizmo and overlay
//! helpers) are in `gw-plugin-kit`, and new shared code goes there too.
//!
//! GPU work goes through requests, not the device: a plugin says what it
//! wants (WGSL against the renderer's helpers, a request of plain data),
//! and the renderer runs it, checks it and hands back plain data. A
//! callback with wgpu's device and the splat buffers wouldn't move
//! features out of the renderer (they need its passes: the sort and
//! projection, the scene's lights and shadow maps), would tie every plugin
//! to wgpu's version, whose API breaks often, and couldn't be offered to
//! sandboxed plugins; a plugin's mistake there (a shader not checked, a
//! buffer too big) would lose the device for the whole app.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use gw_core::attributes::{HistogramRequest, Histograms};
use gw_core::environment::HdrImage;
use gw_core::faces::{FaceCounts, FaceHits};
use gw_core::lattice::Lattice;
use gw_core::paint::PaintPreview;
use gw_core::primitive::SplatStyle;
use gw_core::sh_bands::ShUsage;
use gw_core::{
    DepthLimit, Document, Edit, Layer, Named, SelectionMode, SelectionShape, ShaderColors,
    ShaderFilter, ShaderValues, SplatCloud, StateCounts,
};

mod file;
mod format;
mod job;
pub mod overlay;
mod view;
pub use file::{FileSink, FileTarget};
pub use format::{
    FileFormats, MeshFormat, ProjectFormat, Reader, Resolver, Scene, SceneCamera, SplatFile,
    SplatFormat, WriteSeek, format_for,
};
pub use gw_core::lighting::LightingSettings;
pub use gw_core::progress::{Cancelled, Progress, Span};
pub use gw_core::views::{ColorView, ShownView, ViewCamera, ViewImage, ViewOutput};
pub use job::{
    FolderJob, FolderWork, HandBack, Job, JobError, JobHandle, JobOutcome, JobOutput, JobWork,
    RefinePart, RefineThen, Refined, SplatRefine, ViewJob, ViewRequest, ViewSink, ViewStream,
    ViewWork, ViewsOnUi,
};
pub use overlay::ScenePainter;
pub use view::{CameraMove, StandardView, ViewSettings};

/// Re-exported so plugins build against exactly the versions the app uses.
pub use egui;
pub use glam;
pub use gw_core;
pub use serde;
pub use serde_json;
pub use transform_gizmo_egui;

/// The Phosphor icon font's glyphs (<https://phosphoricons.com>), for tool
/// icons and compact buttons. The app installs the font ([`add_icons`]),
/// so these work in any text.
pub use egui_phosphor::regular as icons;

/// Adds the icon font to `fonts`, as a fallback for proportional text.
pub fn add_icons(fonts: &mut egui::FontDefinitions) {
    egui_phosphor::add_to_fonts(fonts, egui_phosphor::Variant::Regular);
}

/// A bundle of features: the unit the app loads (each one behind a Cargo
/// feature of the `gausswerk` crate) and lists in Help → Plugins.
pub trait Plugin {
    /// Human-readable name shown in the UI.
    fn name(&self) -> &str;

    /// Adds the plugin's tools, panels, menu items and formats to `registry`.
    fn register(&self, registry: &mut Registry);
}

/// An interactive viewport tool, such as box selection or the move gizmo.
///
/// While a tool is active it owns the left mouse button in the viewport; the
/// camera stays on the other buttons (right = fly, middle = orbit, pan and
/// zoom, Alt + left = as middle), which the tool must leave alone: start
/// nothing on an Alt + left press or click (the kit's pickers and gizmo do so).
pub trait Tool {
    /// Name shown in the UI and used as the undo label of its edits.
    fn name(&self) -> &str;

    /// Key that activates the tool. Tools may share one (Box, Brush and
    /// Lasso Select share Q): it first brings back the one of them used
    /// last, then each press moves on to the next in the strip, Shift +
    /// the key back to the previous one.
    fn shortcut(&self) -> Option<egui::Key> {
        None
    }

    /// Its button's icon on the rail: one of [`icons`].
    fn icon(&self) -> &str {
        icons::WRENCH
    }

    /// Its role: the group its button is in on the tools rail (the
    /// commands rail for a command with handles, [`Tool::action`]). More
    /// by default.
    fn role(&self) -> Role {
        Role::More
    }

    /// What the tool does, in one sentence with its full stop, for its tooltip
    /// on the tools rail (under its name) and the command palette.
    fn description(&self) -> Option<&str> {
        None
    }

    /// How to use the tool with the mouse, shown in the instructions at the
    /// viewport's lower right while it is active, under its name and
    /// followed by its [`Tool::keys`]: leave the keys out here. Its parts
    /// are joined by ` · `. Write each `gesture: what it does`, the
    /// gesture short and first ("Drag: select in a box", "Ctrl+click: pick
    /// up the color"), for a row of its own; a part without a `: ` is a
    /// line about the tool's state, under its name ("Now mark its
    /// surroundings"), for while it has one.
    fn hint(&self) -> Option<String> {
        None
    }

    /// The keys the tool reads while it's active, each with what it does,
    /// for the instructions (after [`Tool::hint`]), the rail's tooltip
    /// and the Controls window. List the app's keys that do something of
    /// the tool's too, such as Escape for [`Tool::cancel`] and Ctrl+Z for
    /// [`Tool::undo`]. Called every frame, so the list can follow the
    /// tool's state (a mode with keys of its own).
    ///
    /// A key [`Tool::claim_keys`] takes must be in the list, marked
    /// [`ToolKey::claimed`], whenever it's taken: the app gives the key
    /// events it takes that aren't back to its own shortcuts (and logs a
    /// warning). Keys read in [`Tool::update`] aren't checked; list them all
    /// the same.
    fn keys(&self) -> Vec<ToolKey> {
        Vec::new()
    }

    /// Other words to find it by in the command palette (Ctrl+K), such as
    /// "trim" for Crop. Its name is always searched.
    fn keywords(&self) -> &[&str] {
        &[]
    }

    /// Which of the options all tools share the app shows in the options bar
    /// while the tool is active (before the tool's own [`Tool::options_ui`]).
    /// None by default; [`SharedOptions::SELECTION`] for a tool that selects
    /// with screen shapes, [`SharedOptions::TRANSFORM`] for one that moves
    /// splats.
    fn shared_options(&self) -> SharedOptions {
        SharedOptions::NONE
    }

    /// Whether selected splats are drawn highlighted while the tool is active.
    /// A tool that shows colors (like painting) can turn that off.
    fn shows_selection(&self) -> bool {
        true
    }

    /// The hits of a finished stroke this tool made with
    /// [`StrokeUse::Tool`]: bit `i % 32` of word `i / 32` is set if splat
    /// `i` was hit; `faces`: the mesh faces it touched, if the stroke asked
    /// for them. Returns the edit to make, if any, made against `doc`
    /// ([`Named::new`]).
    fn receive_hits(&mut self, _hits: &[u32], _faces: &FaceHits, _doc: &Document) -> Option<Named> {
        None
    }

    /// The answer to what the tool asked with `id` ([`EditorContext::ask`]),
    /// while it's still the active tool (one that comes after is dropped).
    /// It may edit and ask again through `ctx`.
    fn answered(&mut self, _id: RequestId, _answer: Answer, _ctx: &mut EditorContext<'_>) {}

    /// Tool-specific options, shown in the options bar at the viewport's top
    /// left while the tool is active and a document is loaded. `ui` lays
    /// widgets out in a row, so keep them compact (toggles, short sliders,
    /// drag values) and put rarely changed options in
    /// `gw_plugin_kit::widgets::more_options`. A button there can edit
    /// through `ctx`, as a panel's can; the edit is made at the end of the
    /// frame. A tool with an [`Self::action`] draws them in its command
    /// panel instead, top to bottom, and its main action isn't among them.
    fn options_ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {}

    /// The tool's main action ("Align", "Level"), which makes it a command
    /// with handles: picked, it opens the command panel at the viewport's
    /// lower left, as a command panel's does ([`Panel::action`]),
    /// with its name, its [`Self::options_ui`], and at the bottom
    /// `Cancel  Esc` and this button with `Enter`, disabled with
    /// [`CommandAction::why_not`] under it, [`CommandAction::outcome`]
    /// above. The pointer works on its handles in the viewport. The button
    /// or Enter calls [`Self::run_action`]; Cancel or Escape calls
    /// [`Self::cancel`]; either way the tool used before comes back. Leaving
    /// it any other way keeps the work ([`Self::take_pending`],
    /// [`Self::deactivate`]). So list neither Enter nor Escape in
    /// [`Self::keys`]: they're on the buttons. `None` (the default): an
    /// ordinary tool. Asked every frame it's active.
    fn action(&self, _ctx: &EditorContext<'_>) -> Option<CommandAction> {
        None
    }

    /// Does the tool's main action ([`Self::action`]): its button was
    /// clicked, or Enter pressed, while it could run. Its edit should be one
    /// undo step. The tool is left right after.
    fn run_action(&mut self, _ctx: &mut EditorContext<'_>) {}

    /// Settings to keep between sessions, if any, encoded as the plugin
    /// likes (JSON with the re-exported [`serde_json`] is easiest). The app
    /// saves them when it quits and hands them back to
    /// [`Self::load_settings`] on the next start.
    fn save_settings(&self) -> Option<String> {
        None
    }

    /// Settings saved by [`Self::save_settings`] in an earlier session.
    /// They may be from an older version: ignore what doesn't parse.
    fn load_settings(&mut self, _saved: &str) {}

    /// Called every frame while the tool is active and a document is
    /// loaded, before the app's own shortcuts run, unless a widget has the
    /// keyboard or the camera is flying: the tool can take key presses out
    /// of `ctx`'s input (`ctx.input_mut(|i| i.consume_key(..))`) that it
    /// handles itself, so the app doesn't act on them too, and keep them
    /// for [`Tool::update`]. Most tools read keys in `update` instead, after
    /// the app has taken its own (Delete, Escape, the shortcuts); this is
    /// for one whose keys must win over the app's. Only the keys
    /// [`Tool::keys`] lists as claimed can be taken.
    fn claim_keys(&mut self, _ctx: &egui::Context) {}

    /// Called every frame while the tool is active and a document is loaded.
    fn update(&mut self, ctx: &mut ToolContext<'_>);

    /// Draws over the viewport every frame a document is shown while the
    /// tool is *not* active (e.g. points it placed earlier); while active it
    /// draws in [`Tool::update`]. Over the panels' overlays.
    fn viewport_overlay(&mut self, _ctx: &OverlayContext<'_>) {}

    /// Called when another tool is chosen; drop any half-finished interaction.
    fn deactivate(&mut self) {}

    /// Called before [`Tool::deactivate`]: a pending edit to apply rather than
    /// lose, such as a lattice that was bent but not applied yet, made
    /// against `doc` ([`Named::new`]).
    fn take_pending(&mut self, _doc: &Document) -> Option<Named> {
        None
    }

    /// Escape was pressed while no drag was in progress: drop the pending
    /// edit, if any, and return `true` if there was one. The tool stays
    /// active either way (only picking another tool leaves it), unless it's
    /// a command with handles ([`Self::action`]), which Escape (or its
    /// Cancel) leaves after this.
    fn cancel(&mut self) -> bool {
        false
    }

    /// Escape was pressed while the left button was held down in the
    /// viewport: drop the drag in progress (a box, a stroke, a gizmo drag)
    /// and put back what it changed, but stay active. From then until the
    /// frame the button goes up, the app calls this instead of
    /// [`Tool::update`], so the rest of the press (and its release, which
    /// would be a click) never reaches the tool. Called every frame, so it
    /// must not mind being called again; a tool that previews or draws
    /// something (a bent lattice) keeps doing so here, without reading the
    /// pointer. By default [`Tool::deactivate`], which draws nothing.
    fn cancel_drag(&mut self, _ctx: &mut ToolContext<'_>) {
        self.deactivate();
    }

    /// Undo was asked for. A tool with a pending edit of several steps can
    /// undo its last step and return `true`; otherwise the app undoes the
    /// last document edit.
    fn undo(&mut self) -> bool {
        false
    }

    /// Like [`Tool::undo`], for redo.
    fn redo(&mut self) -> bool {
        false
    }

    /// Called at the start of a frame with what happened since the last
    /// call (see [`AppEvent`]), whether or not the tool is active. There's no
    /// document to edit here (after [`AppEvent::Closed`] there's none at
    /// all): note what's needed and act on it in the next call that has one.
    fn on_events(&mut self, _events: &[AppEvent]) {}
}

/// The options shared by all tools that [`Tool::shared_options`] can show,
/// one `bool` each. Start from a preset and change what differs:
/// `SharedOptions { whole_gaussian: false, ..SharedOptions::SELECTION }`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedOptions {
    /// The selection mode: Set, Add, Subtract, Intersect
    /// ([`SelectionSettings::mode`]).
    pub selection_mode: bool,
    /// "Whole Gaussian": select every splat a shape touches, not only those
    /// whose center is inside ([`SelectionSettings::whole_gaussian`]).
    pub whole_gaussian: bool,
    /// The selection depth limit ([`SelectionSettings::depth`]).
    pub depth_limit: bool,
    /// Global / Local orientation ([`TransformSettings::orientation`]).
    pub orientation: bool,
    /// Soft selection ([`TransformSettings::soft`]): while the tool is
    /// active, the transforms it (or a panel) commits move what's near the
    /// selection too.
    pub soft_selection: bool,
}

impl SharedOptions {
    /// None of them.
    pub const NONE: Self = Self {
        selection_mode: false,
        whole_gaussian: false,
        depth_limit: false,
        orientation: false,
        soft_selection: false,
    };
    /// Those of a tool selecting with screen shapes: mode, whole Gaussian
    /// and depth limit.
    pub const SELECTION: Self = Self {
        selection_mode: true,
        whole_gaussian: true,
        depth_limit: true,
        ..Self::NONE
    };
    /// Those of a tool moving splats: orientation and soft selection.
    pub const TRANSFORM: Self = Self {
        orientation: true,
        soft_selection: true,
        ..Self::NONE
    };
}

/// A key a tool reads while it's active ([`Tool::keys`]), shown as
/// `Enter  apply` in the instructions. Start from [`ToolKey::new`] or
/// [`ToolKey::shortcut`]:
/// `ToolKey::new(Key::OpenBracket, "radius").or(Key::CloseBracket)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolKey {
    /// The keys, with the modifiers they're read with, matched as egui's
    /// `consume_key` matches them: extra Shift and Alt are ignored, a
    /// missing Ctrl (Cmd on a Mac) isn't. More than one for keys that go
    /// together, shown as `[ / ]`.
    pub shortcuts: Vec<egui::KeyboardShortcut>,
    /// What it does, short and lower case but for names: "apply",
    /// "radius", "Align". Empty if the tool doesn't say (a sandboxed
    /// plugin's keys): then the key is in the Controls window only.
    pub action: String,
    /// Taken in [`Tool::claim_keys`], ahead of the app's shortcuts. The
    /// Controls window says which of the app's commands it stands in for.
    pub claimed: bool,
}

impl ToolKey {
    /// `key` without modifiers, read in [`Tool::update`].
    pub fn new(key: egui::Key, action: impl Into<String>) -> Self {
        Self::shortcut(
            egui::KeyboardShortcut::new(egui::Modifiers::NONE, key),
            action,
        )
    }

    /// A key with modifiers, such as Ctrl+Z.
    pub fn shortcut(shortcut: egui::KeyboardShortcut, action: impl Into<String>) -> Self {
        Self {
            shortcuts: vec![shortcut],
            action: action.into(),
            claimed: false,
        }
    }

    /// Ctrl+Z (Cmd+Z on a Mac), the app's undo, for what the tool's
    /// [`Tool::undo`] does ("last point").
    pub fn undo(action: impl Into<String>) -> Self {
        Self::shortcut(
            egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z),
            action,
        )
    }

    /// Another key, without modifiers, for the same action.
    #[must_use]
    pub fn or(mut self, key: egui::Key) -> Self {
        self.shortcuts
            .push(egui::KeyboardShortcut::new(egui::Modifiers::NONE, key));
        self
    }

    /// Taken in [`Tool::claim_keys`] ([`Self::claimed`]).
    #[must_use]
    pub fn claimed(mut self) -> Self {
        self.claimed = true;
        self
    }

    /// Whether a key pressed with `modifiers` is this one, as
    /// [`Self::shortcuts`] says they match.
    pub fn matches(&self, key: egui::Key, modifiers: egui::Modifiers) -> bool {
        self.shortcuts
            .iter()
            .any(|s| s.logical_key == key && modifiers.matches_logically(s.modifiers))
    }
}

/// What a tool or a command is for, by the user's task: the group its
/// button is in on its rail (tools on one, commands on the other), in this
/// order. The set is fixed; a tool or command picks one rather than getting
/// a group of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Picking splats and faces: the selection tools, Select by Attributes.
    Select,
    /// Moving, turning and bending what's there: the gizmo, the lattice,
    /// aligning and levelling.
    Transform,
    /// Getting rid of what isn't wanted: crop volumes, Decimate, Fill
    /// Holes.
    CleanUp,
    /// Changing the splats' colors, by hand or from the scene's light.
    Color,
    Measure,
    /// Making a new layer, such as a mesh from splats or a primitive.
    Create,
    /// Pictures of the scene to show elsewhere: images and videos.
    Output,
    /// For what fits none of the others: shown only when something is in
    /// it.
    More,
}

impl Role {
    pub const ALL: [Role; 8] = [
        Self::Select,
        Self::Transform,
        Self::CleanUp,
        Self::Color,
        Self::Measure,
        Self::Create,
        Self::Output,
        Self::More,
    ];

    /// Its name, as the command palette shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Transform => "Transform",
            Self::CleanUp => "Clean up",
            Self::Color => "Color",
            Self::Measure => "Measure",
            Self::Create => "Create",
            Self::Output => "Output",
            Self::More => "More",
        }
    }
}

/// The app menus that plugins add items to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    /// Opening and attaching things (after Open, Import and Environment map).
    File,
    /// Selecting, hiding, locking, deleting.
    Edit,
    /// How the scene is shown.
    View,
}

/// An entry in one of the app's menus, and optionally a keyboard shortcut,
/// such as Edit → Hide Selected (H). The app greys it out (and ignores its
/// shortcut) while it isn't [`MenuItem::enabled`].
pub trait MenuItem {
    /// The menu label.
    fn name(&self) -> &str;

    fn menu(&self) -> Menu;

    /// Items with the same group are listed together, groups apart with a
    /// separator, in the order their first item was registered.
    fn group(&self) -> &str {
        ""
    }

    /// The key (with modifiers) that runs it from anywhere but a text field.
    /// Letters and digits don't fire while flying (right drag), where
    /// letters move. Copy, cut and paste aren't key presses: see
    /// [`MenuItem::clipboard`].
    fn shortcut(&self) -> Option<egui::KeyboardShortcut> {
        None
    }

    /// More keys that run it, as [`MenuItem::shortcut`] does, for the
    /// conventions of other platforms or programs (e.g. Backspace for Delete,
    /// which is what a Mac's delete key sends). Menus show only the main one.
    fn alt_shortcuts(&self) -> &[egui::KeyboardShortcut] {
        &[]
    }

    /// The platform's copy, cut or paste command (Ctrl+C, Ctrl+X, Ctrl+V,
    /// or the browser's) that runs it. They arrive as events rather than key
    /// presses, so they can't be a [`MenuItem::shortcut`]. A paste hands over
    /// the text pasted in [`EditorContext::pasted`].
    fn clipboard(&self) -> Option<ClipboardCommand> {
        None
    }

    /// For an on/off setting: whether it's on now. The item is then drawn as
    /// a checkbox, and [`MenuItem::run`] should flip it.
    fn checked(&self, _ctx: &EditorContext<'_>) -> Option<bool> {
        None
    }

    /// The submenu of its menu to list it in, if any (e.g. "Standard Views").
    /// Items of a submenu are listed in it in registration order, and the
    /// submenu goes where its first item would be.
    fn submenu(&self) -> Option<&str> {
        None
    }

    /// Also a button in the selection bar, which floats at the bottom of the
    /// viewport while anything is selected: for what's most often done with
    /// a selection next. `None` (the default): only in its menu.
    fn selection_bar(&self) -> Option<BarButton<'_>> {
        None
    }

    /// Also on the tools rail, in this role's group after its tools, for an
    /// action that is a step of the role's task done in one click, such as
    /// Crop in Clean up, which adds a crop volume: a click runs it, as its
    /// menu entry does. Named by [`Self::name`], with [`Self::icon`].
    /// `None` (the default): only in its menu.
    fn role(&self) -> Option<Role> {
        None
    }

    /// Its icon on the rail ([`Self::role`]): one of [`icons`]. A puzzle
    /// piece by default.
    fn icon(&self) -> &str {
        icons::PUZZLE_PIECE
    }

    /// Tooltip: what it does, as a sentence with its full stop.
    fn hint(&self) -> Option<&str> {
        None
    }

    /// Other words to find it by in the command palette (Ctrl+K). Its name
    /// and hint are always searched.
    fn keywords(&self) -> &[&str] {
        &[]
    }

    /// Tooltip while it's greyed out: what it waits for, as a sentence
    /// ("Select some splats first.").
    fn disabled_hint(&self) -> Option<&str> {
        None
    }

    /// Whether it can run now. By default while the document can be edited.
    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        ctx.can_edit()
    }

    /// Runs it: clicked, or its shortcut pressed.
    fn run(&mut self, ctx: &mut EditorContext<'_>);

    /// Settings to keep between sessions, if any, encoded as the plugin
    /// likes (JSON with the re-exported [`serde_json`] is easiest). The app
    /// saves them when it quits and hands them back to
    /// [`Self::load_settings`] on the next start.
    fn save_settings(&self) -> Option<String> {
        None
    }

    /// Settings saved by [`Self::save_settings`] in an earlier session.
    /// They may be from an older version: ignore what doesn't parse.
    fn load_settings(&mut self, _saved: &str) {}

    /// Called at the start of a frame with what happened since the last
    /// call (see [`AppEvent`]), whether or not the item is in a menu that is open. There's no
    /// document to edit here (after [`AppEvent::Closed`] there's none at
    /// all): note what's needed and act on it in the next call that has one.
    fn on_events(&mut self, _events: &[AppEvent]) {}
}

/// Work a plugin does every frame, outside its tools, panels and menu
/// items: finishing what one of them started, such as the edits of an
/// answer that came after the frame that asked for it. Registered with
/// [`Registry::register_frame_hook`].
pub trait FrameHook {
    /// Called every frame while a document is loaded, after the tools,
    /// panels and menu items, before the frame's edits are made: what it
    /// asks for through `ctx` is done this frame, after theirs. `ui` is
    /// egui's context, for work on another thread to wake the app with
    /// (`request_repaint`) once its result is ready, as the app draws
    /// frames only when something happens.
    fn frame(&mut self, ui: &egui::Context, ctx: &mut EditorContext<'_>);

    /// The answer to what the hook asked with `id` in `frame` or here
    /// ([`EditorContext::ask`]): for work no tool or panel waits for, such
    /// as the end of a job a menu item started. Called when the answer
    /// comes, early in a frame, with an editor context like `frame`'s. It may edit and
    /// ask again through `ctx`.
    fn answered(&mut self, _id: RequestId, _answer: Answer, _ctx: &mut EditorContext<'_>) {}

    /// Called at the end of every frame, after its edits are made, whether
    /// or not a document is loaded (`doc`): for work to hand to another
    /// thread with the document as the frame left it, so that a snapshot
    /// of it (`doc.snapshot()`) isn't held while the frame's edits are made,
    /// which would make them copy what they change.
    fn after_frame(&mut self, _ui: &egui::Context, _doc: Option<&Document>) {}

    /// Called at the start of a frame with what happened since the last
    /// call (see [`AppEvent`]), whether or not a document is loaded. There's no
    /// document to edit here (after [`AppEvent::Closed`] there's none at
    /// all): note what's needed and act on it in the next call that has one.
    fn on_events(&mut self, _events: &[AppEvent]) {}
}

/// What happened in the app, handed to every tool, panel, menu item and
/// frame hook through their `on_events` (such as [`Panel::on_events`]) at
/// the start of the frame after it, whether or not they're shown or
/// active: for acting on what happened, such as dropping what a plugin
/// keeps about a document once it's closed. For a value worked out from
/// the document, the kit's `PerEdit` is simpler: it's worked out again
/// once the document has changed, however it did.
///
/// It may gain kinds: a plugin's `match` needs a `_` arm.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppEvent {
    /// A scene became the document, in place of the one before if any: a
    /// file or project opened, or a new scene. `name`: its file's.
    Opened { name: String },
    /// The scene was closed: there's no document now.
    Closed,
    /// An edit was made, named as the History panel names it.
    Edited { name: String },
    /// The edit named `name` was undone.
    Undone { name: String },
    /// The edit named `name` was made again.
    Redone { name: String },
    /// The scene was saved as a project. `path`: natively its full path,
    /// on the web its file name. (An export leaves it unsaved, so it isn't
    /// one of these.)
    Saved { path: String },
    /// Another tool became the active one, or none: `tool`, its name.
    ToolChanged { tool: Option<String> },
}

impl AppEvent {
    /// Whether the document is another one, or gone: what a plugin keeps
    /// about the one before is for a document no longer there.
    pub fn replaces_document(&self) -> bool {
        matches!(self, Self::Opened { .. } | Self::Closed)
    }

    /// Whether the document was changed: an edit made, undone or redone.
    pub fn changes_document(&self) -> bool {
        matches!(
            self,
            Self::Edited { .. } | Self::Undone { .. } | Self::Redone { .. }
        )
    }
}

/// The platform's clipboard commands; see [`MenuItem::clipboard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardCommand {
    Copy,
    Cut,
    Paste,
}

impl ClipboardCommand {
    /// The usual keys for it, to show in menus (the platform may take
    /// others too, such as Shift+Insert).
    pub fn shortcut(self) -> egui::KeyboardShortcut {
        let key = match self {
            Self::Copy => egui::Key::C,
            Self::Cut => egui::Key::X,
            Self::Paste => egui::Key::V,
        };
        egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key)
    }
}

/// A panel: a page, a section of the active object or the outliner, in the
/// column beside the viewport, or a command, in its panel over the
/// viewport. Which one is its [`Panel::kind`].
pub trait Panel {
    /// Its title, which also names it to [`ToolAction::ShowPanel`].
    fn title(&self) -> &str;

    /// What it is, which says where the app shows it. A page by default.
    fn kind(&self) -> PanelKind {
        PanelKind::Page
    }

    /// Shown before its title in the View menu and the command palette, and
    /// as a command's button on the commands rail: one of [`icons`]. A puzzle
    /// piece by default.
    fn icon(&self) -> &str {
        icons::PUZZLE_PIECE
    }

    /// What it is for, in a sentence with its full stop: its tooltip on the
    /// commands rail, and its description in the command palette (Ctrl+K).
    fn hint(&self) -> Option<&str> {
        None
    }

    /// Other words to find it by in the command palette, such as "reduce"
    /// for Decimate. Its title and hint are always searched.
    fn keywords(&self) -> &[&str] {
        &[]
    }

    /// For a section ([`PanelKind::Section`]): a fact at the right end of
    /// its row, a word or a number ("8 cameras", "None"), never a summary
    /// of its settings. `None` (the default): no text. Asked every frame
    /// the section is drawn, so keep it cheap.
    fn summary(&self, _ctx: &EditorContext<'_>) -> Option<String> {
        None
    }

    /// For a section: whether its settings for what it's about (the active
    /// object, the selection) aren't at their defaults: the app puts a dot on
    /// its row, so a glance finds what was changed. Asked every frame a
    /// section is drawn, so keep it cheap. `false` by default.
    fn edited(&self, _ctx: &EditorContext<'_>) -> bool {
        false
    }

    /// For a section: whether [`Self::reset`] puts it back at its
    /// defaults, which makes the dot on its row a button that does. `false`
    /// by default: the dot only marks it.
    fn can_reset(&self) -> bool {
        false
    }

    /// For a section that [`Self::can_reset`]: puts what it's about back at
    /// the defaults [`Self::edited`] compares with, as one undo step named
    /// "Reset" and its title. Called when its row's dot is clicked, while
    /// it's [`Self::edited`] and edits can be made.
    fn reset(&mut self, _ctx: &mut EditorContext<'_>) {}

    /// For a section: small controls on its row, at its right end before
    /// the summary, shown whether it's open or not: on/off settings as icon
    /// toggles (`gw_plugin_kit::widgets::icon_toggle_default`, marked while
    /// one isn't at its default) named by their tooltips, changed without opening the section. Never a choice
    /// between modes, which goes inside the section, in words. The `ui`
    /// lays out right to left. Nothing by default.
    fn row_ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {}

    /// For a command ([`PanelKind::Command`]): its main action
    /// ("Decimate", "Fill holes"), which the app draws as a button at the
    /// command panel's bottom beside `Close  Esc`, disabled with
    /// [`CommandAction::why_not`] under it and as its tooltip, with
    /// [`CommandAction::outcome`] above, and calls [`Self::run_action`]
    /// when it's clicked (or Enter is pressed), so every command runs the
    /// same way. While the job it started runs, the panel's header shows
    /// its progress and Close reads Cancel, which cancels it. After a run,
    /// the header reads the outcome; once a setting changes
    /// ([`Self::save_settings`] differs from what it was at the run, or
    /// always for a command that keeps none), Update undoes the run's
    /// result (the first undo step made after it) and, unless this (asked
    /// again then, on the document without the result) gives a reason it
    /// can't, calls [`Self::run_action`] again; until then the reason it
    /// gives is left out, as it judges the document with the result in it. That lasts while the result is the last
    /// undo step and the same layer is active; then the command is set up
    /// again. `None` (the default): a live command, whose result follows
    /// its settings as they change (Select by Attributes), drawing what
    /// else it needs itself. Asked every frame the command is shown.
    fn action(&self, _ctx: &EditorContext<'_>) -> Option<CommandAction> {
        None
    }

    /// Does the command's main action ([`Self::action`]): its button was
    /// clicked, while it could run. Its result should be one undo step (one
    /// edit, or a job making one), which Update can replace.
    fn run_action(&mut self, _ctx: &mut EditorContext<'_>) {}

    /// For a command that works on the selection (Decimate, Fill Holes): a
    /// button in the selection bar while the selection is one it works on
    /// (splats, say), after the menu items' buttons, which opens it. The
    /// app suggests it there as the next step. `None` (the default): not
    /// in the bar. Asked every frame the bar shows.
    fn selection_bar(&self, _ctx: &EditorContext<'_>) -> Option<BarButton<'_>> {
        None
    }

    /// Draws the panel. Only called while a document is loaded.
    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>);

    /// The answer to what the panel asked with `id` ([`EditorContext::ask`]),
    /// open or not. It may edit and ask again through `ctx`.
    fn answered(&mut self, _id: RequestId, _answer: Answer, _ctx: &mut EditorContext<'_>) {}

    /// Draws over the viewport, every frame a document is shown, whether
    /// the panel is open or not (e.g. a capture's cameras): check
    /// [`OverlayContext::is_open`] to draw only while it is. Under the tools'
    /// overlays.
    fn viewport_overlay(&mut self, _ctx: &OverlayContext<'_>) {}

    /// For a section: the active object's handles in the viewport, while
    /// the section applies to it ([`Section::applies_to`]):
    /// what's changed by pointing at it, such as a crop volume's faces. Draw
    /// them and move them with the pointer, editing through `ctx`. Called
    /// every frame the object is active, whatever tool is active and
    /// whether the sections show, after the tool, so they're drawn over
    /// what it draws. Return whether the pointer is on a handle or dragging
    /// one: while it is, the tool sees the viewport as not hovered, so a
    /// press there is the handles' alone. `false` (the default): none.
    /// While [`EditorContext::can_edit`] is false (a job runs), draw them
    /// but start no drag and return `false`: their edits would be dropped.
    fn handles(&mut self, _ctx: &mut ToolContext<'_>) -> bool {
        false
    }

    /// Which of the panel's objects of the scene drawn in the viewport
    /// (by [`Self::viewport_overlay`]) is under `pos`, a point in the
    /// viewport: the object, and how far `pos` is from what's drawn of it,
    /// in points (0 on it). The app asks every panel while the pointer is
    /// over the viewport and not on the active object's handles; within
    /// [`PICK_REACH`], the nearest shows a pointing hand, and a click there,
    /// with any tool, makes it the active object rather than going to the
    /// tool (`docs/ux-grammar.md`, "Objects of the scene"). `None` (the
    /// default): nothing under it.
    fn pick(&mut self, _ctx: &OverlayContext<'_>, _pos: egui::Pos2) -> Option<(ActiveObject, f32)> {
        None
    }

    /// For a section with [`Section::bar`]: a bar of controls in the
    /// viewport while its object is active, at the bottom center (where the
    /// selection bar is while there's a selection, which there isn't while
    /// an object is picked), such as a camera path's timeline. Lay it out
    /// on one line, as wide as it needs up to `ui.available_width()`. Not
    /// called while another of the object's sections draws its bar: one
    /// bar at a time, the first section's.
    fn object_bar(&mut self, _ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {}

    /// Settings to keep between sessions, if any, encoded as the plugin
    /// likes (JSON with the re-exported [`serde_json`] is easiest). The app
    /// saves them when it quits and hands them back to
    /// [`Self::load_settings`] on the next start.
    fn save_settings(&self) -> Option<String> {
        None
    }

    /// Settings saved by [`Self::save_settings`] in an earlier session.
    /// They may be from an older version: ignore what doesn't parse.
    fn load_settings(&mut self, _saved: &str) {}

    /// Called at the start of a frame with what happened since the last
    /// call (see [`AppEvent`]), whether or not the panel is shown. There's no
    /// document to edit here (after [`AppEvent::Closed`] there's none at
    /// all): note what's needed and act on it in the next call that has one.
    fn on_events(&mut self, _events: &[AppEvent]) {}
}

/// What a panel is ([`Panel::kind`]), which says where the app shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelKind {
    /// A page, for what's looked at or changed now and then on its own:
    /// opened from the View menu or the command palette, it takes the
    /// context area until it's closed.
    #[default]
    Page,
    /// A section of the active object, for what belongs to what's being
    /// worked on (a layer, a node, a crop volume, the scene, the
    /// selection), so it's found in one place: a row among the active
    /// object's sections in the context area that opens it, one at a
    /// time. The row shows its title, a dot while it's [`Panel::edited`],
    /// then its [`Panel::row_ui`] and [`Panel::summary`], so a closed row
    /// can be read. Where it goes and which objects it's for: the
    /// [`Section`].
    Section(Section),
    /// A command, for an operation that's set up, run and closed
    /// (Decimate): its button on the commands rail, in the [`Role`]'s
    /// group, or the command palette opens it in the command panel at the
    /// viewport's lower left. One is open at a time: opening another
    /// closes it. It stays open after running, to show the job's progress
    /// and the result, and to update it; see [`Panel::action`].
    Command(Role),
    /// The outliner, the tree of the scene's objects at the column's top
    /// (the built-in Layers panel). The first panel that says so is; any
    /// other is a page.
    Outliner,
}

/// A command's main action, which the app draws as a button at the command
/// panel's bottom beside `Close  Esc` ([`Panel::action`],
/// [`Tool::action`]). Made with [`CommandAction::new`], the rest filled
/// in with `..` from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandAction {
    /// The button's text: what it does, as a verb ("Decimate"). "Apply"
    /// when empty.
    pub label: String,
    /// What it does, in a sentence or two: the button's tooltip.
    pub hint: String,
    /// Why it can't run now, shown under the disabled button; `None` when
    /// it can.
    pub why_not: Option<String>,
    /// The result line: what running it now would make, in a few words,
    /// shown above the buttons ("80 000 → 40 000 splats"); nothing when
    /// empty. The place for the numbers the settings lead to, rather than a
    /// line in the command's own body.
    pub outcome: String,
}

impl CommandAction {
    /// An action labelled `label` that can run, without a tooltip.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..Self::default()
        }
    }
}

/// Where a section ([`PanelKind::Section`]) goes among the others and
/// which objects it's for. Build it from
/// [`Section::new`] or [`Section::default`] with `..`, so a field added
/// later keeps its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    /// The group it's drawn in.
    pub group: SectionGroup,
    /// Its place in its group, lower first; sections of the same order keep
    /// the order they were registered in. 0 by default: the built-in
    /// sections number theirs 0, 10, 20…, so one can go between them.
    pub order: i32,
    /// The active objects it's shown for. A section that doesn't apply has
    /// nothing to teach, so it isn't shown (unlike a command, shown
    /// disabled with why).
    pub applies_to: AppliesTo,
    /// Whether it has a bar in the viewport while its object is active
    /// ([`Panel::object_bar`]): `false` by default.
    pub bar: bool,
}

impl Section {
    /// A section in `group`, of order 0, for every layer.
    pub const fn new(group: SectionGroup) -> Self {
        Self {
            group,
            order: 0,
            applies_to: AppliesTo::LAYERS,
            bar: false,
        }
    }
}

impl Default for Section {
    /// An Information section, last of its group, for every layer.
    fn default() -> Self {
        Self {
            order: i32::MAX,
            ..Self::new(SectionGroup::Information)
        }
    }
}

/// The groups of sections, drawn in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SectionGroup {
    /// Where it is: Placement.
    Placement,
    /// How it looks: Look, Light.
    Appearance,
    /// What's known about it: Capture, attributes, notes.
    Information,
}

/// Which active objects a section applies to ([`Section::applies_to`]):
/// a set of kinds of object, made from its constants joined with `|`
/// (`AppliesTo::LAYERS | AppliesTo::MESH_NODES`, or with
/// [`AppliesTo::union`] in a `const`). The set is private, so a kind of
/// object added later is a constant more, and sets already made stay as
/// they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AppliesTo(u32);

impl AppliesTo {
    /// Nothing (the default).
    pub const NONE: Self = Self(0);
    /// Splat layers.
    pub const SPLAT_LAYERS: Self = Self(1);
    /// Mesh layers.
    pub const MESH_LAYERS: Self = Self(1 << 1);
    /// The nodes of a mesh layer ([`ActiveObject::Node`]).
    pub const MESH_NODES: Self = Self(1 << 2);
    /// The scene as a whole ([`ActiveObject::Scene`]).
    pub const SCENE: Self = Self(1 << 3);
    /// A splat layer's crop volumes ([`ActiveObject::CropVolume`]).
    pub const CROP_VOLUMES: Self = Self(1 << 4);
    /// The kept measurements ([`ActiveObject::Measurement`]).
    pub const MEASUREMENTS: Self = Self(1 << 5);
    /// The saved views ([`ActiveObject::View`]).
    pub const VIEWS: Self = Self(1 << 6);
    /// The camera paths ([`ActiveObject::Path`]).
    pub const PATHS: Self = Self(1 << 7);
    /// Every layer, splats and meshes.
    pub const LAYERS: Self = Self::SPLAT_LAYERS.union(Self::MESH_LAYERS);

    /// What either applies to: `self | other`, for a `const`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether it applies to everything `other` does.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether it applies to `object` of `doc`.
    pub fn object(self, object: ActiveObject, doc: &Document) -> bool {
        match object {
            ActiveObject::Scene => self.contains(Self::SCENE),
            ActiveObject::Layer(layer) => doc.layers().get(layer).is_some_and(|l| self.layer(l)),
            ActiveObject::Node { .. } => self.contains(Self::MESH_NODES),
            ActiveObject::CropVolume { .. } => self.contains(Self::CROP_VOLUMES),
            ActiveObject::Measurement(_) => self.contains(Self::MEASUREMENTS),
            ActiveObject::View(_) => self.contains(Self::VIEWS),
            ActiveObject::Path(_) => self.contains(Self::PATHS),
        }
    }

    /// Whether it applies to `layer`.
    pub fn layer(self, layer: &gw_core::Layer) -> bool {
        self.contains(if layer.is_mesh() {
            Self::MESH_LAYERS
        } else {
            Self::SPLAT_LAYERS
        })
    }
}

impl std::ops::BitOr for AppliesTo {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl std::ops::BitOrAssign for AppliesTo {
    fn bitor_assign(&mut self, other: Self) {
        *self = self.union(other);
    }
}

/// How near (in points) the pointer picks an object of the scene drawn in
/// the viewport ([`Panel::pick`]).
pub const PICK_REACH: f32 = 6.0;

/// What the sections in the context area adjust, picked in the outliner or
/// by clicking it in the viewport ([`EditorContext::active_object`]). It
/// isn't the selection, which is what's picked inside layers and what
/// commands work on.
///
/// It may gain kinds: a `match` on it needs a `_` arm.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActiveObject {
    /// The scene as a whole: what applies to every layer.
    Scene,
    /// A layer, which is the document's active layer.
    Layer(usize),
    /// A node of a mesh layer, which is the active layer: indices into the
    /// document's layers and that layer's nodes.
    Node { layer: usize, node: usize },
    /// A volume of a splat layer's crop, which is the active layer: indices
    /// into the document's layers and that layer's crop volumes.
    CropVolume { layer: usize, volume: usize },
    /// A kept measurement: an index into the document's measurements
    /// ([`gw_core::Snapshot::measurements`]). It belongs to the scene, not
    /// a layer.
    Measurement(usize),
    /// A saved view: an index into the document's views
    /// ([`gw_core::Snapshot::views`]). It belongs to the scene.
    View(usize),
    /// A camera path: an index into the document's paths
    /// ([`gw_core::Snapshot::paths`]). It belongs to the scene.
    Path(usize),
}

impl ActiveObject {
    /// The layer it is or belongs to; `None` for the scene and its
    /// measurements, views and paths.
    pub fn layer(self) -> Option<usize> {
        match self {
            Self::Scene | Self::Measurement(_) | Self::View(_) | Self::Path(_) => None,
            Self::Layer(layer) | Self::Node { layer, .. } | Self::CropVolume { layer, .. } => {
                Some(layer)
            }
        }
    }

    /// What it is in `doc`: a layer, node or crop volume that's gone, or
    /// isn't of the active layer (an undo or another plugin changed it), or
    /// a measurement, view or path that's gone, is the active layer instead.
    pub fn in_document(self, doc: &Document) -> Self {
        let active = doc.active_layer();
        let has_node = |layer: usize, node: usize| {
            doc.layers()
                .get(layer)
                .filter(|l| !l.removed)
                .and_then(|l| l.mesh_scene())
                .is_some_and(|scene| node < scene.nodes.len())
        };
        let has_volume = |layer: usize, volume: usize| {
            doc.layers()
                .get(layer)
                .filter(|l| !l.removed)
                .and_then(|l| l.crop.as_ref())
                .is_some_and(|crop| volume < crop.volumes.len())
        };
        match self {
            Self::Scene => Self::Scene,
            Self::Node { layer, node } if layer == active && has_node(layer, node) => self,
            Self::CropVolume { layer, volume } if layer == active && has_volume(layer, volume) => {
                self
            }
            Self::Measurement(k) if k < doc.measurements().len() => self,
            Self::View(k) if k < doc.views().len() => self,
            Self::Path(k) if k < doc.paths().len() => self,
            Self::Layer(_)
            | Self::Node { .. }
            | Self::CropVolume { .. }
            | Self::Measurement(_)
            | Self::View(_)
            | Self::Path(_) => Self::Layer(active),
        }
    }
}

/// What [`Panel::viewport_overlay`] and [`Tool::viewport_overlay`] draw with.
///
/// Read through methods, as [`EditorContext`] is, so it can change inside
/// without breaking plugins.
pub struct OverlayContext<'a> {
    document: &'a Document,
    painter: &'a egui::Painter,
    scene: &'a ScenePainter,
    rect: egui::Rect,
    view: ViewInfo,
    camera: CameraFocus,
    open: bool,
}

impl<'a> OverlayContext<'a> {
    /// Called by the app (and tests in its place), for an open panel or a
    /// tool: see [`Self::with_open`].
    pub fn new(
        document: &'a Document,
        painter: &'a egui::Painter,
        scene: &'a ScenePainter,
        rect: egui::Rect,
        (view, camera): (ViewInfo, CameraFocus),
    ) -> Self {
        Self {
            document,
            painter,
            scene,
            rect,
            view,
            camera,
            open: true,
        }
    }

    /// For the app: whether the panel drawing is open ([`Self::is_open`]).
    #[must_use]
    pub fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// The document, to read.
    pub fn document(&self) -> &'a Document {
        self.document
    }

    /// Draws over the viewport, clipped to it.
    pub fn painter(&self) -> &'a egui::Painter {
        self.painter
    }

    /// Draws in the 3D scene, depth tested (see [`ScenePainter`]).
    pub fn scene(&self) -> &'a ScenePainter {
        self.scene
    }

    /// The viewport, in points.
    pub fn rect(&self) -> egui::Rect {
        self.rect
    }

    /// The camera's matrices.
    pub fn view(&self) -> ViewInfo {
        self.view
    }

    /// Where the viewport's camera looks, and the scene's up direction
    /// (as [`EditorContext::camera`]).
    pub fn camera(&self) -> CameraFocus {
        self.camera
    }

    /// For [`Panel::viewport_overlay`]: whether the panel is open (a
    /// command or a page while it's open, a section while the sections
    /// show). A command's settings usually draw only while it's open.
    /// Always `true` for tools.
    pub fn is_open(&self) -> bool {
        self.open
    }
}

/// What a file dialog opened by [`EditorContext::open_dialog`] does with
/// the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Replaces the scene.
    Open,
    /// Adds it to the scene as a layer.
    Import,
    /// Lights the scene with it (an HDRI).
    Environment,
}

/// Options shared by all selection tools.
#[derive(Clone, Copy, Debug)]
pub struct SelectionSettings {
    pub mode: SelectionMode,
    /// Select every splat whose visible footprint the shape touches, rather than
    /// only splats whose center is inside it.
    pub whole_gaussian: bool,
    /// How deep the selection reaches.
    pub depth: DepthLimit,
}

impl Default for SelectionSettings {
    fn default() -> Self {
        Self {
            mode: SelectionMode::Set,
            whole_gaussian: true,
            depth: DepthLimit::Off,
        }
    }
}

impl SelectionSettings {
    /// The mode to use given held modifier keys: Shift adds, Ctrl subtracts,
    /// both intersect, none uses [`SelectionSettings::mode`].
    pub fn mode_with(&self, modifiers: egui::Modifiers) -> SelectionMode {
        modifier_mode(modifiers).unwrap_or(self.mode)
    }
}

/// The selection mode held modifier keys ask for: Shift adds, Ctrl
/// subtracts, both intersect; `None` with neither. For one-off selections
/// such as a layer's "Select contents", which replace the selection
/// without them (rather than follow the Selection panel's mode, as the
/// tools do, see [`SelectionSettings::mode_with`]).
pub fn modifier_mode(modifiers: egui::Modifiers) -> Option<SelectionMode> {
    match (modifiers.shift, modifiers.command) {
        (true, true) => Some(SelectionMode::Intersect),
        (true, false) => Some(SelectionMode::Add),
        (false, true) => Some(SelectionMode::Subtract),
        (false, false) => None,
    }
}

/// One step of a GPU selection, evaluated by the renderer. A stroke is a
/// sequence of steps; the first has `begin`, the last has `finish`, and the
/// app turns the accumulated hits into one undoable edit (or hands them
/// to the tool, see [`StrokeUse`]).
///
/// Build it from [`SelectionStep::new`] with the struct update syntax,
/// `SelectionStep { mode, finish, ..SelectionStep::new(shape) }`, so that
/// fields added later get their defaults.
#[derive(Clone, Debug)]
pub struct SelectionStep {
    pub shape: SelectionShape,
    pub mode: SelectionMode,
    pub whole_gaussian: bool,
    pub depth: DepthLimit,
    /// Discard earlier hits of this stroke first.
    pub begin: bool,
    pub finish: bool,
    /// What the hits are for.
    pub purpose: StrokeUse,
    /// The undo label; `None` uses the active tool's name.
    pub label: Option<String>,
    /// Lets a selection made again with other settings replace its earlier
    /// result rather than pile up in the undo history ("adjust last
    /// operation"): when a stroke with a key begins and the last edit is the
    /// selection made with that key (nothing changed since), that edit is
    /// undone first, so the new one starts from the selection it started from.
    pub amend: Option<SelectionKey>,
}

impl SelectionStep {
    /// A stroke of one step that sets the selection to the splats whose
    /// centers `shape` holds, at any depth, labelled with the active
    /// tool's name.
    pub fn new(shape: SelectionShape) -> Self {
        Self {
            shape,
            mode: SelectionMode::Set,
            whole_gaussian: false,
            depth: DepthLimit::Off,
            begin: true,
            finish: true,
            purpose: StrokeUse::Select,
            label: None,
            amend: None,
        }
    }
}

/// Identifies one selection operation across re-runs; see
/// [`SelectionStep::amend`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SelectionKey(u64);

impl SelectionKey {
    /// A key no other operation has.
    #[expect(
        clippy::new_without_default,
        reason = "each call makes a new key, which a `Default` would hide"
    )]
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// What a stroke's hits are for.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum StrokeUse {
    /// Combined with the selection in the step's `mode`.
    #[default]
    Select,
    /// Handed to the tool that made the stroke ([`Tool::receive_hits`]).
    /// Meanwhile the hit splats are drawn painted with `preview`, if given.
    /// With `faces`, the mesh faces the stroke touches anywhere are handed
    /// over too (hidden and locked ones aren't).
    Tool {
        preview: Option<PaintPreview>,
        faces: bool,
    },
}

/// A value per splat, or why the shader didn't compile.
pub type Values = Result<Vec<f32>, String>;

/// Says which request an answer is for: a tool or panel makes one for each
/// thing it asks ([`EditorContext::ask`]) and keeps it, to tell the
/// answers apart. Each is new, in the whole app, so two parts of a plugin
/// (two pickers in a tool) can't take each other's answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

impl RequestId {
    #[expect(
        clippy::new_without_default,
        reason = "each call makes a new id, which a `Default` would hide"
    )]
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// What a tool or panel asks the app to work out ([`EditorContext::ask`]):
/// the answer comes to its `answered` a few frames later, once the GPU has
/// it ([`Tool::answered`], [`Panel::answered`]).
#[derive(Clone, Debug)]
pub enum Request {
    /// The surface point seen at a viewport pixel (see
    /// [`ToolContext::to_viewport_px`]): splats or meshes, whichever is
    /// nearer. One pick runs at a time: a newer one replaces one still
    /// waiting its turn, which then gets no answer. So to follow the
    /// cursor, ask again only once the last pick has answered; asking on
    /// every move gets no answers until it stops.
    Pick { at: [f32; 2] },
    /// The splats `filter` keeps, run over them on the GPU, without
    /// changing the selection.
    Hits(ShaderFilter),
    /// `shader`'s `fn value(i: u32) -> f32` for every splat, worked out
    /// on the GPU (see [`gw_core::ShaderValues`]). One runs at a time: a
    /// newer request waits for it, and replaces one still waiting (which is
    /// answered with an error).
    Values(ShaderValues),
    /// Word once the job `handle` follows has ended (from
    /// [`EditorContext::run_job`] or its kin), after its edit is made and
    /// its [`JobOutput::hand_back`] has run: how it ended. Asked for after
    /// the job ended, it's answered too.
    JobEnded(JobHandle),
    /// Where to save a file: natively the save dialog, with `name`
    /// suggested and the files of `extension` (without its dot) listed,
    /// `description` naming them ("PNG image"). On the web nothing is
    /// asked: the file is downloaded under `name` once it's written.
    SaveFile {
        name: String,
        description: String,
        extension: String,
    },
}

/// The app's answer to a [`Request`].
///
/// `#[non_exhaustive]`: read it with its methods, which say `None` for
/// an answer to another kind of request.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Answer {
    /// To [`Request::Pick`]: the point, or `None` if nothing solid is seen
    /// there.
    Pick(Option<Vec3>),
    /// To [`Request::Hits`]: bit `i % 32` of word `i / 32` is set if
    /// splat `i` was kept.
    Hits(Vec<u32>),
    /// To [`Request::Values`]: a value per splat (indexed like the
    /// document's splats, NaN for those not asked about), or why the shader
    /// didn't compile.
    Values(Values),
    /// To [`Request::JobEnded`]: how the job ended.
    Job(JobOutcome),
    /// To [`Request::SaveFile`]: the file to write, or `None` if the user
    /// cancelled.
    SaveFile(Option<FileTarget>),
}

impl Answer {
    /// A pick's point (`Some(None)`: nothing solid there).
    pub fn pick(&self) -> Option<Option<Vec3>> {
        match self {
            Self::Pick(point) => Some(*point),
            _ => None,
        }
    }

    /// A filter's hits.
    pub fn into_hits(self) -> Option<Vec<u32>> {
        match self {
            Self::Hits(hits) => Some(hits),
            _ => None,
        }
    }

    /// The values worked out, or why they couldn't be.
    pub fn into_values(self) -> Option<Values> {
        match self {
            Self::Values(values) => Some(values),
            _ => None,
        }
    }

    /// How a job ended.
    pub fn job(&self) -> Option<&JobOutcome> {
        match self {
            Self::Job(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// The file to save to (`Some(None)`: the user cancelled).
    pub fn into_file(self) -> Option<Option<FileTarget>> {
        match self {
            Self::SaveFile(file) => Some(file),
            _ => None,
        }
    }
}

/// Who gets the answers to what a context asks: the tool, panel or frame
/// hook the app made it for, by its index in the registry. Set by the app
/// ([`EditorContext::set_asker`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    Tool(usize),
    Panel(usize),
    Hook(usize),
}

/// Options shared by transform tools and panels.
#[derive(Clone, Copy, Debug)]
pub struct TransformSettings {
    /// Editing one numeric scale field changes all three.
    pub uniform_scale: bool,
    pub orientation: Orientation,
    /// The gizmo turns the selection's local axes instead of the splats.
    pub edit_axes: bool,
    /// Soft selection: transforms of the selection also move what's near
    /// it, less the farther it is (see `gw_core::soft`), while a tool that
    /// [`SharedOptions::soft_selection`] is active.
    pub soft: bool,
    /// How far soft selection reaches from the selection, in world units.
    pub soft_radius: f32,
}

impl Default for TransformSettings {
    fn default() -> Self {
        Self {
            uniform_scale: true,
            orientation: Orientation::Global,
            edit_axes: false,
            soft: false,
            soft_radius: 1.0,
        }
    }
}

impl TransformSettings {
    /// The axes to move, turn and scale along for `target`.
    pub fn axes(&self, target: &TransformTarget) -> Quat {
        match self.orientation {
            Orientation::Global => Quat::IDENTITY,
            Orientation::Local => target.orientation,
        }
    }
}

/// Which axes gizmos and numeric fields use.
///
/// `#[non_exhaustive]`: more may come (such as the view's axes), so a
/// `match` on it outside this crate needs a `_` arm. Ask [`Self::label`],
/// [`Self::description`] and [`TransformSettings::axes`] instead where you
/// can: they know every kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Orientation {
    /// The world's axes.
    #[default]
    Global,
    /// The target's own axes: see [`TransformTarget::orientation`].
    Local,
}

impl Orientation {
    pub const ALL: [Self; 2] = [Self::Global, Self::Local];

    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Local => "Local",
        }
    }

    /// What the axes are, for a tooltip.
    pub fn description(self) -> &'static str {
        match self {
            Self::Global => "The world's axes.",
            Self::Local => {
                "A layer's own axes, or a selection's: X along its longest side and \
                 Y up, or across a flat patch (its normal)."
            }
        }
    }
}

/// What transform tools and panels act on.
#[derive(Clone, Copy, Debug)]
pub struct TransformTarget {
    /// Pivot in world space: the selection's center, or the cloud's.
    pub pivot: Vec3,
    /// Orientation of the target's local axes: the layer's rotation when
    /// transforming a whole layer, else the selection's principal axes (X
    /// along its longest extent, Y across its thinnest, i.e. the normal of a
    /// flat patch; see `gw_core::bounds::principal_frame`). The app carries
    /// a selection's axes along through the transforms it applies to it.
    pub orientation: Quat,
    /// Number of selected splats.
    pub selected: usize,
    /// Number of selected mesh faces. With neither splats nor faces
    /// selected, the whole active layer is transformed.
    pub faces: usize,
}

impl TransformTarget {
    /// Whether the selection is transformed (rather than the active layer).
    pub fn is_selection(&self) -> bool {
        self.selected > 0 || self.faces > 0
    }

    /// "12 splats", "3 faces" or "12 splats and 3 faces".
    pub fn describe(&self) -> String {
        match (self.selected, self.faces) {
            (s, 0) => format!("{s} splats"),
            (0, f) => format!("{f} faces"),
            (s, f) => format!("{s} splats and {f} faces"),
        }
    }
}

/// Where the camera looks, e.g. for placing new things in view.
#[derive(Clone, Copy, Debug)]
pub struct CameraFocus {
    /// The point the camera orbits around, in world space (a middle click
    /// moves it to the point under the cursor).
    pub target: Vec3,
    /// Distance from the eye to `target`: a measure of the scale in view.
    pub distance: f32,
    /// A rotation whose +Y is the scene's up direction.
    pub up_frame: Quat,
    /// The camera's position in world space.
    pub eye: Vec3,
    /// An orthographic view rather than a perspective one.
    pub orthographic: bool,
    /// The vertical field of view, in radians.
    pub fov_y: f32,
}

impl CameraFocus {
    /// Where the camera is and what it sees, to save as a view (and go
    /// back to with [`CameraMove::Go`]).
    pub fn pose(&self) -> gw_core::saved_view::ViewPose {
        gw_core::saved_view::ViewPose {
            eye: self.eye,
            target: self.target,
            fov_y: self.fov_y,
            orthographic: self.orthographic,
        }
    }
}

/// What a notice ([`EditorContext::notify`]) is about, which sets its icon,
/// color and how long it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Something finished as asked (a save, a job).
    Done,
    /// Worth knowing, nothing went wrong (a job cancelled).
    Info,
    /// Something failed or couldn't be done.
    Error,
}

/// What a tool or panel asks the app to do.
pub enum ToolAction {
    /// Apply an edit through the undo history (see [`EditorContext::edit`]).
    Edit(Named),
    Select(SelectionStep),
    /// Show this world-space transform applied to the target, without
    /// changing the document yet.
    PreviewTransform(Mat4),
    /// Show the selected splats bent by this lattice, without changing the
    /// document yet. Apply it with an [`Edit::Deform`].
    PreviewLattice(Lattice),
    /// Light the scene with these settings this frame, without changing
    /// the document yet ([`EditorContext::preview_lighting`]).
    PreviewLighting(LightingSettings),
    /// Apply a world-space transform to the target as one undoable edit.
    CommitTransform {
        delta: Mat4,
        name: String,
    },
    /// Use these as the selection's local axes ([`TransformTarget::orientation`]),
    /// or go back to the ones worked out from its shape (`None`). Not an edit
    /// of the document, so not undoable.
    SetLocalAxes(Option<Quat>),
    /// Make a layer the active one (not an edit, so not undoable).
    SetActiveLayer(usize),
    /// Make this the active object, and its layer the active layer (not an
    /// edit, so not undoable).
    SetActiveObject(ActiveObject),
    /// Draw layer `index` with these settings this frame, without changing
    /// the document (e.g. while a color slider is dragged).
    PreviewLayer {
        index: usize,
        layer: Layer,
    },
    /// Bake mesh layer `layer` into splats (a GPU job the app runs), hand
    /// them to the [`BakeFinish`] if there is one, and add them as a new
    /// layer, hiding the mesh layer; one undoable edit. The handle reports
    /// its progress like a [`Job`]'s. The bake is the renderer's, as picking
    /// is: shading points with the scene's lights and fitting their SH run
    /// side by side, as a value per point per direction is too much to hand
    /// back. Its sample placement (`gw_core::bake`) is shared.
    BakeMesh(BakeRequest, Option<BakeFinish>, JobHandle),
    /// Bake the relit look of splat layers into their colors (a GPU job the
    /// app runs once relighting's sky occlusion is worked out), so they look
    /// the same unrelit; then turn their relighting off, mark their light
    /// baked in and reset their color adjustment (baked in too); one
    /// undoable edit. The handle reports its progress like a [`Job`]'s.
    BakeLight(BakeLightRequest, JobHandle),
    /// Run a long edit in the background (see [`Job`]).
    RunJob(Job),
    /// Draw views of the splats, then run a job with them (see
    /// [`EditorContext::run_view_job`]).
    RunViewJob(ViewJob),
    /// Count histograms of the splats' attributes; they arrive in
    /// [`EditorContext::histograms`] a few frames later.
    RequestHistograms(HistogramRequest),
    /// Work out what a tool or panel asked for, and hand it the answer (see
    /// [`EditorContext::ask`]).
    Ask {
        asker: Asker,
        id: RequestId,
        request: Request,
    },
    /// Draw the splats with `colors`, or as they are (`None`); see
    /// [`EditorContext::set_splat_colors`]. `by`: the context's asker,
    /// which tells a panel's colors (gone once it closes) from others'.
    SetSplatColors {
        colors: Option<ShaderColors>,
        by: Option<Asker>,
    },
    /// Open the panel with this title and bring it to the front.
    ShowPanel(String),
    /// Show a file dialog and open the file chosen.
    OpenDialog(OpenMode),
    /// Ask for a folder, then run a job on it (see [`FolderJob`]).
    RunFolderJob(FolderJob),
    /// Say a message in passing, in a notice at the viewport's bottom that
    /// the next one replaces ([`EditorContext::say`]).
    Say(String),
    /// Show a notice at the viewport's bottom (a toast).
    Notify(Notice, String),
    /// Make the tool with this name the active one (`None`: no tool), as
    /// picking it on the tools rail does.
    SetTool(Option<String>),
    /// Move the camera.
    MoveCamera(CameraMove),
    /// Put this text on the system clipboard.
    CopyText(String),
}

/// What [`ToolAction::BakeMesh`] bakes, and how. Build it from
/// [`BakeRequest::new`] with the struct update syntax,
/// `BakeRequest { sky_occlusion: false, ..BakeRequest::new(layer, spacing) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeRequest {
    /// Index of a mesh layer.
    pub layer: usize,
    /// Distance between splats (`gw_core::bake::place`).
    pub spacing: f32,
    /// Materials are lit at least this rough: degree-3 SH can't hold
    /// sharper highlights.
    pub min_roughness: f32,
    /// The meshes around block the environment's light (ambient occlusion).
    pub sky_occlusion: bool,
    /// The sun's angular diameter in degrees, for soft shadow edges.
    pub sun_size: f32,
    pub style: SplatStyle,
}

/// What a plugin does with a bake's splats before they become a layer
/// ([`EditorContext::bake_mesh_then`], [`EditorContext::bake_mesh_with`]):
/// `then` runs in the background like a [`Job`]'s work, reporting to its
/// own [`Progress`] (0 to 1, a part of the bake's), and returns the splats
/// to add. With a [`RefineRequest`], the app then trains those against
/// views of the mesh on the GPU. The Mesh to Splats plugin merges the
/// splats down to its budget, and refines them.
///
/// `#[non_exhaustive]`: build it with [`BakeFinish::new`], and
/// [`BakeFinish::refined`] for a refine.
#[non_exhaustive]
pub struct BakeFinish {
    pub then: BakeThen,
    /// Training the splats `then` returns against views of the mesh.
    pub refine: Option<RefineRequest>,
}

/// The work of a [`BakeFinish`].
pub type BakeThen =
    Box<dyn FnOnce(SplatCloud, &Progress) -> Result<SplatCloud, JobError> + Send + 'static>;

impl BakeFinish {
    /// `then`, and no refine.
    pub fn new(
        then: impl FnOnce(SplatCloud, &Progress) -> Result<SplatCloud, JobError> + Send + 'static,
    ) -> Self {
        Self {
            then: Box::new(then),
            refine: None,
        }
    }

    /// This, then `refine`.
    #[must_use]
    pub fn refined(self, refine: RefineRequest) -> Self {
        Self {
            refine: Some(refine),
            ..self
        }
    }
}

/// How to train splats on the GPU against views, so that drawn together
/// they look like what the views show: where splats overlap their colors
/// and opacities settle, and edges and silhouettes sharpen. A
/// [`BakeFinish`] asks for it after its `then`, against views of the mesh
/// layer lit as the splats are baked (the job's message says how close the
/// splats came, on the views held out of the training); a [`RefinePart`]
/// against views of other splats. `gw_plugin_kit::views` picks cameras.
///
/// Build it from [`RefineRequest::new`] with the struct update syntax,
/// `RefineRequest { steps: 300, ..RefineRequest::new(cameras) }`, so that
/// fields added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct RefineRequest {
    /// Where the views are drawn from: perspective cameras, any number
    /// (only the cameras are kept, so each step can have a fresh one).
    /// Once there are 8, one in eight, at most 32, is held out of the
    /// training, to measure the result on.
    pub cameras: Vec<ViewCamera>,
    /// Training steps, one view each.
    pub steps: usize,
}

impl RefineRequest {
    /// Views from `cameras`, and 600 steps.
    pub fn new(cameras: Vec<ViewCamera>) -> Self {
        Self {
            cameras,
            steps: 600,
        }
    }
}

/// What [`ToolAction::BakeLight`] bakes. Build it from
/// [`BakeLightRequest::new`] with the struct update syntax, so that fields
/// added later get their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeLightRequest {
    /// Indices of shown, relit splat layers.
    pub layers: Vec<usize>,
}

impl BakeLightRequest {
    /// The light of splat layers `layers`, as relighting shows it now.
    pub fn new(layers: Vec<usize>) -> Self {
        Self { layers }
    }
}

impl BakeRequest {
    /// Mesh layer `layer` baked with splats `spacing` apart: materials at
    /// least half rough, sky occlusion on, the real sun's size (0.53°) and
    /// the default splat style.
    pub fn new(layer: usize, spacing: f32) -> Self {
        Self {
            layer,
            spacing,
            min_roughness: 0.5,
            sky_occlusion: true,
            sun_size: 0.53,
            style: SplatStyle::default(),
        }
    }
}

/// What keeps edits from running now. The app fills it in; tools and panels
/// ask [`EditorContext::can_edit`] and [`EditorContext::why_no_edit`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Busy {
    /// A selection is still being worked out or read back from the GPU.
    pub selection: bool,
    /// The name of the background job running, if any.
    pub job: Option<String>,
    /// A project save is writing the document.
    pub saving: bool,
    /// The command with handles whose preview shows (a bent lattice, an
    /// alignment placed), if any: the scene keeps still under it, so
    /// everything but that command waits. The command's own context
    /// doesn't have it.
    pub preview: Option<String>,
}

impl Busy {
    /// Whether nothing keeps edits from running.
    pub fn allows_edits(&self) -> bool {
        !self.selection && self.job.is_none() && !self.saving && self.preview.is_none()
    }

    /// Why edits don't run now (`None` when they do).
    pub fn why_no_edit(&self) -> Option<String> {
        if self.job.is_some() {
            self.why_no_job()
        } else if let Some(command) = &self.preview {
            Some(format!("Apply or cancel {command} first."))
        } else if self.selection {
            Some("Wait for the selection to finish.".into())
        } else if self.saving {
            Some("Wait for the project to be saved.".into())
        } else {
            None
        }
    }

    /// Why no background job can start now: another one runs.
    pub fn why_no_job(&self) -> Option<String> {
        self.job
            .as_ref()
            .map(|job| format!("{job} is running. Wait for it to finish."))
    }
}

/// How a [`MenuItem`] shows in the selection bar
/// ([`MenuItem::selection_bar`]). Build it from [`BarButton::new`] with the
/// struct update syntax, `BarButton { label: "Hide", ..BarButton::new(icon) }`,
/// so that fields added later get their defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarButton<'a> {
    /// One of the [`icons`].
    pub icon: &'a str,
    /// Text after the icon. Empty: the icon alone, with the item's name as
    /// its tooltip (as always).
    pub label: &'a str,
    /// Buttons go lowest first, those with the same order as their items
    /// were registered.
    pub order: i32,
}

impl<'a> BarButton<'a> {
    /// `icon` alone, at order 0.
    pub fn new(icon: &'a str) -> Self {
        Self {
            icon,
            label: "",
            order: 0,
        }
    }
}

/// The editor as seen by tools and panels for one frame.
///
/// Its state is read through methods rather than public fields, so it can be
/// kept differently (counted when asked, say) without breaking plugins.
pub struct EditorContext<'a> {
    document: &'a Document,
    selection: &'a mut SelectionSettings,
    transform: &'a mut TransformSettings,
    view_settings: &'a mut ViewSettings,
    lighting_preview: Option<&'a LightingSettings>,
    target: TransformTarget,
    camera: CameraFocus,
    tool_preview: Option<Mat4>,
    histograms: Option<&'a Histograms>,
    sh_usage: Option<&'a ShUsage>,
    counts: StateCounts,
    face_counts: FaceCounts,
    splat_colors: Option<&'a ShaderColors>,
    pasted: Option<&'a str>,
    active_tool: Option<&'a str>,
    active_object: ActiveObject,
    asker: Option<Asker>,
    // Private, so that plugins ask `can_edit()` and can't each work out
    // their own (incomplete) answer from the parts.
    busy: Busy,
    actions: &'a mut Vec<ToolAction>,
}

// The getters that hand out what the context borrows for `'a` return it with
// that lifetime rather than one tied to `&self`: `let doc = ctx.document();`
// then leaves `ctx` free for a `selection_mut()` or an `edit` while `doc`
// is in use.
impl<'a> EditorContext<'a> {
    /// Called by the app, which then lends what else it has with the
    /// `with_*` methods (`with_counts`, `with_histograms` and so on).
    #[expect(
        clippy::too_many_arguments,
        reason = "what the context borrows from the app, field by field; only the app (and tests in its place) calls it"
    )]
    pub fn new(
        document: &'a Document,
        selection: &'a mut SelectionSettings,
        transform: &'a mut TransformSettings,
        view_settings: &'a mut ViewSettings,
        busy: Busy,
        target: TransformTarget,
        camera: CameraFocus,
        actions: &'a mut Vec<ToolAction>,
    ) -> Self {
        Self {
            document,
            selection,
            transform,
            view_settings,
            lighting_preview: None,
            target,
            camera,
            tool_preview: None,
            histograms: None,
            sh_usage: None,
            counts: StateCounts::default(),
            face_counts: FaceCounts::default(),
            splat_colors: None,
            pasted: None,
            active_tool: None,
            active_object: ActiveObject::Layer(document.active_layer()),
            asker: None,
            busy,
            actions,
        }
    }

    // What the app lends besides `new`'s arguments. They take the context by
    // value, so a plugin, which is handed `&mut EditorContext`, can't call
    // them on its own.

    /// For the app: the lighting previewed last frame ([`Self::lighting`]).
    #[must_use]
    pub fn with_lighting_preview(mut self, preview: Option<&'a LightingSettings>) -> Self {
        self.lighting_preview = preview;
        self
    }

    /// For the app: the previewed transform ([`Self::tool_preview`]).
    #[must_use]
    pub fn with_tool_preview(mut self, preview: Option<Mat4>) -> Self {
        self.tool_preview = preview;
        self
    }

    /// For the app: the last histograms ([`Self::histograms`]).
    #[must_use]
    pub fn with_histograms(mut self, histograms: Option<&'a Histograms>) -> Self {
        self.histograms = histograms;
        self
    }

    /// For the app: the SH bands in use ([`Self::sh_usage`]).
    #[must_use]
    pub fn with_sh_usage(mut self, usage: Option<&'a ShUsage>) -> Self {
        self.sh_usage = usage;
        self
    }

    /// For the app: the splat and face counts ([`Self::counts`],
    /// [`Self::face_counts`]).
    #[must_use]
    pub fn with_counts(mut self, counts: StateCounts, face_counts: FaceCounts) -> Self {
        self.counts = counts;
        self.face_counts = face_counts;
        self
    }

    /// For the app: the splats' colors ([`Self::splat_colors`]).
    #[must_use]
    pub fn with_splat_colors(mut self, colors: Option<&'a ShaderColors>) -> Self {
        self.splat_colors = colors;
        self
    }

    /// For the app: the text pasted ([`Self::pasted`]).
    #[must_use]
    pub fn with_pasted(mut self, pasted: Option<&'a str>) -> Self {
        self.pasted = pasted;
        self
    }

    /// For the app: the active tool's name ([`Self::active_tool`]).
    #[must_use]
    pub fn with_active_tool(mut self, name: Option<&'a str>) -> Self {
        self.active_tool = name;
        self
    }

    /// For the app: the active object ([`Self::active_object`]), as it is
    /// in the document.
    #[must_use]
    pub fn with_active_object(mut self, object: ActiveObject) -> Self {
        self.active_object = object.in_document(self.document);
        self
    }

    /// The document: read it here, change it with [`Self::edit`].
    pub fn document(&self) -> &'a Document {
        self.document
    }

    /// The selection tools' shared options (mode, whole Gaussians, depth).
    pub fn selection(&self) -> &SelectionSettings {
        self.selection
    }

    /// The selection tools' shared options, to change.
    pub fn selection_mut(&mut self) -> &mut SelectionSettings {
        self.selection
    }

    /// The transform tools' shared options (orientation, soft selection, ...).
    pub fn transform(&self) -> &TransformSettings {
        self.transform
    }

    /// The transform tools' shared options, to change.
    pub fn transform_mut(&mut self) -> &mut TransformSettings {
        self.transform
    }

    /// The scene's lights: the document's ([`gw_core::Snapshot::lighting`]),
    /// or while a section drags one of its settings, as it previewed them
    /// last frame ([`Self::preview_lighting`]). Change them with an
    /// [`Edit::SetLighting`].
    pub fn lighting(&self) -> &'a LightingSettings {
        self.lighting_preview
            .unwrap_or_else(|| self.document.lighting())
    }

    /// How the viewport shows the scene (View menu).
    pub fn view_settings(&self) -> &ViewSettings {
        self.view_settings
    }

    /// How the viewport shows the scene, to change: changes show from the
    /// next frame.
    pub fn view_settings_mut(&mut self) -> &mut ViewSettings {
        self.view_settings
    }

    /// The environment map lighting the scene, the document's
    /// ([`gw_core::Snapshot::environment`], changed with
    /// `Edit::SetEnvironment`); `None`: the default sky
    /// (`gw_core::environment::default_sky`).
    pub fn environment(&self) -> Option<&'a Arc<HdrImage>> {
        let document: &'a Document = self.document;
        document.environment()
    }

    /// What transform tools and panels act on.
    pub fn target(&self) -> TransformTarget {
        self.target
    }

    /// Where the camera looks.
    pub fn camera(&self) -> CameraFocus {
        self.camera
    }

    /// The transform a tool (e.g. a gizmo drag) was previewing last frame, so
    /// panels can show it live. `None` when no tool is mid-edit.
    pub fn tool_preview(&self) -> Option<Mat4> {
        self.tool_preview
    }

    /// Layer `index` as previewed so far this frame
    /// ([`Self::preview_layer`]), if anyone has: the active tool runs
    /// before [`Panel::handles`], so handles drawn there follow what the
    /// tool is dragging (Move dragging a crop volume).
    pub fn layer_preview(&self, index: usize) -> Option<&Layer> {
        self.actions.iter().rev().find_map(|action| match action {
            ToolAction::PreviewLayer { index: i, layer } if *i == index => Some(layer),
            _ => None,
        })
    }

    /// The last histograms counted for anyone's request
    /// ([`Self::request_histograms`]); check their `tag`.
    pub fn histograms(&self) -> Option<&'a Histograms> {
        self.histograms
    }

    /// The SH bands each layer uses, counted in the background.
    pub fn sh_usage(&self) -> Option<&'a ShUsage> {
        self.sh_usage
    }

    /// Selected, hidden, locked and deleted splats (counted once per edit).
    pub fn counts(&self) -> StateCounts {
        self.counts
    }

    /// Selected, hidden and locked mesh faces.
    pub fn face_counts(&self) -> FaceCounts {
        self.face_counts
    }

    /// The colors the splats are drawn with ([`Self::set_splat_colors`]),
    /// whoever set them.
    pub fn splat_colors(&self) -> Option<&'a ShaderColors> {
        self.splat_colors
    }

    /// The text pasted, while a [`MenuItem`] runs for a paste
    /// ([`MenuItem::clipboard`]); `None` otherwise, as when it's clicked in
    /// the menu. Check it's yours before pasting (it may come from another
    /// program).
    pub fn pasted(&self) -> Option<&'a str> {
        self.pasted
    }

    /// The name of the active tool, if any ([`Self::set_tool`]).
    pub fn active_tool(&self) -> Option<&'a str> {
        self.active_tool
    }

    /// What the sections adjust: the scene, the active layer, one of its
    /// nodes or crop volumes, or a measurement, saved view or camera path
    /// of the scene ([`Self::set_active_object`]).
    pub fn active_object(&self) -> ActiveObject {
        self.active_object
    }

    /// Whether edits run now: no selection is being worked out, no job runs,
    /// no project is being saved and no other command's preview shows
    /// ([`Busy::preview`]). Edits asked for meanwhile are dropped, and so
    /// are selections: check this before starting one too.
    pub fn can_edit(&self) -> bool {
        self.busy.allows_edits()
    }

    /// Why edits don't run now (`None` when [`Self::can_edit`]), for the
    /// tooltip of a disabled button: see `gw_plugin_kit::widgets::add_unless`.
    pub fn why_no_edit(&self) -> Option<String> {
        self.busy.why_no_edit()
    }

    /// Why no background job can start now: another one runs (`None`: one
    /// can start).
    pub fn why_no_job(&self) -> Option<String> {
        self.busy.why_no_job()
    }

    /// Asks for `edit` as one undo step named `name` ("Crop", "Paste"),
    /// made against the document as it is now. The app applies it once the
    /// frame's plugins have run, in the order edits were asked for, each
    /// seeing what the ones before it changed; if it can't, it says why in
    /// a notice and changes nothing. An edit that would change nothing
    /// adds no undo step.
    pub fn edit(&mut self, name: impl Into<String>, edit: Edit) {
        let named = Named::new(name, edit, self.document);
        self.edit_named(named);
    }

    /// Asks for an edit made earlier, against the document as it was then
    /// (`named.base`): an answer that comes a few frames after it was asked
    /// for, say. Applied as [`Self::edit`]'s are; refused, and said why, if
    /// an undo has since taken away what it names, or it's for another
    /// document.
    pub fn edit_named(&mut self, named: Named) {
        // Another command's preview shows: the edit would change the scene
        // under it.
        if self.busy.preview.is_none() {
            self.actions.push(ToolAction::Edit(named));
        }
    }

    /// Queues a GPU selection step. At most one is evaluated per frame; later
    /// calls in the same frame replace earlier ones.
    pub fn select(&mut self, step: SelectionStep) {
        self.actions.retain(|a| !matches!(a, ToolAction::Select(_)));
        self.actions.push(ToolAction::Select(step));
    }

    /// Selects the splats `filter` keeps (combined with the selection as
    /// `mode` says), as one undoable edit named `label`. See
    /// [`gw_core::ShaderFilter`] for writing one.
    pub fn select_by_filter(
        &mut self,
        filter: ShaderFilter,
        mode: SelectionMode,
        label: impl Into<String>,
    ) {
        self.select(filter_step(
            filter,
            mode,
            StrokeUse::Select,
            Some(label.into()),
        ));
    }

    /// Asks the app to work out `request` (a pick, a filter's hits, values
    /// per splat): the answer comes to the tool's, panel's or frame hook's
    /// `answered` with `id` a few frames later ([`Tool::answered`],
    /// [`Panel::answered`], [`FrameHook::answered`]). A menu item gets no
    /// answers, so asks nothing: ask from a panel or a frame hook, which
    /// keep what they're waiting for. Within a frame, a later pick replaces
    /// an earlier one.
    pub fn ask(&mut self, id: RequestId, request: Request) {
        let Some(asker) = self.asker else {
            return;
        };
        if matches!(request, Request::Pick { .. }) {
            self.actions.retain(|a| {
                !matches!(a, ToolAction::Ask { asker: by, request: Request::Pick { .. }, .. } if *by == asker)
            });
        }
        self.actions.push(ToolAction::Ask { asker, id, request });
    }

    /// Who gets the answers to what this context asks. Called by the app.
    pub fn set_asker(&mut self, asker: Option<Asker>) {
        self.asker = asker;
    }

    /// Draws the splats with `colors` (see [`gw_core::ShaderColors`]) from
    /// the next frame until they're set again: by anyone, so check
    /// [`EditorContext::splat_colors`] before taking them back. `None`
    /// draws the splats as they are. Only the drawing changes; the colors
    /// aren't saved, and undo doesn't see them. A panel's colors are a
    /// preview: they go once it isn't open ([`OverlayContext::is_open`]),
    /// so set them again when it opens if they're still wanted. A tool's,
    /// a menu item's or a frame hook's stay.
    pub fn set_splat_colors(&mut self, colors: Option<ShaderColors>) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::SetSplatColors { .. }));
        self.actions.push(ToolAction::SetSplatColors {
            colors,
            by: self.asker,
        });
    }

    /// Previews a world-space transform of the target for this frame.
    pub fn preview_transform(&mut self, delta: Mat4) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::PreviewTransform(_)));
        self.actions.push(ToolAction::PreviewTransform(delta));
    }

    /// Lights the scene with `lighting` for this frame, as a slider being
    /// dragged does, without changing the document: apply it with an
    /// [`Edit::SetLighting`] once the drag ends, one undo step.
    pub fn preview_lighting(&mut self, lighting: LightingSettings) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::PreviewLighting(_)));
        self.actions.push(ToolAction::PreviewLighting(lighting));
    }

    /// Previews the selected splats bent by `lattice` for this frame.
    pub fn preview_lattice(&mut self, lattice: Lattice) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::PreviewLattice(_)));
        self.actions.push(ToolAction::PreviewLattice(lattice));
    }

    /// Applies a world-space transform to the target (the selection, or the
    /// whole cloud if nothing is selected).
    pub fn commit_transform(&mut self, delta: Mat4, name: impl Into<String>) {
        if self.busy.preview.is_some() {
            return;
        }
        self.actions.push(ToolAction::CommitTransform {
            delta,
            name: name.into(),
        });
    }

    /// Sets the selection's local axes; `None` goes back to automatic ones.
    pub fn set_local_axes(&mut self, axes: Option<Quat>) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::SetLocalAxes(_)));
        self.actions.push(ToolAction::SetLocalAxes(axes));
    }

    /// Asks for histograms of the attributes of the active layer's splats,
    /// where the selection lies (counted on the GPU); they show up in
    /// [`EditorContext::histograms`] with the request's tag.
    /// The last request in a frame wins; one is counted at a time.
    pub fn request_histograms(&mut self, request: HistogramRequest) {
        self.actions
            .retain(|a| !matches!(a, ToolAction::RequestHistograms(_)));
        self.actions.push(ToolAction::RequestHistograms(request));
    }

    /// Opens the panel titled `title` (any plugin's), or brings it to the front.
    pub fn show_panel(&mut self, title: impl Into<String>) {
        self.actions.push(ToolAction::ShowPanel(title.into()));
    }

    /// Shows a file dialog; the file chosen is opened as `mode` says.
    pub fn open_dialog(&mut self, mode: OpenMode) {
        self.actions.push(ToolAction::OpenDialog(mode));
    }

    /// Asks the user for a folder (titled `title`), then runs `work` on it
    /// in the background like [`EditorContext::run_job`]. If no folder is
    /// chosen the job ends cancelled. The web has no folders: there it
    /// fails at once.
    pub fn run_folder_job(
        &mut self,
        name: impl Into<String>,
        title: impl Into<String>,
        work: impl FnOnce(std::path::PathBuf, &Progress) -> Result<JobOutput, JobError> + Send + 'static,
    ) -> JobHandle {
        let handle = JobHandle::default();
        self.actions.push(ToolAction::RunFolderJob(FolderJob {
            name: name.into(),
            title: title.into(),
            handle: handle.clone(),
            work: Box::new(work),
        }));
        handle
    }

    /// Says `message` in passing, in a notice at the viewport's bottom that
    /// the next one replaces, and that fades out by itself: for what a click
    /// or a command found ("Copied 3 splats"). Saying the same again changes
    /// nothing.
    pub fn say(&mut self, message: impl Into<String>) {
        self.actions.push(ToolAction::Say(message.into()));
    }

    /// Shows `message` as a notice at the viewport's bottom for a few
    /// seconds (longer for an error): for what the
    /// user should see even when looking elsewhere, such as a menu item's
    /// failure. A job's message is shown so already.
    pub fn notify(&mut self, notice: Notice, message: impl Into<String>) {
        self.actions
            .push(ToolAction::Notify(notice, message.into()));
    }

    /// Makes the tool named `name` the active one (`None`: no tool) at the
    /// end of the frame, as picking it on the tools rail does: the tool that
    /// was active applies what it had pending and is deactivated. A name no
    /// tool has is ignored (and logged).
    pub fn set_tool(&mut self, name: Option<&str>) {
        self.actions
            .push(ToolAction::SetTool(name.map(str::to_owned)));
    }

    /// Moves the camera (at the end of the frame).
    pub fn move_camera(&mut self, camera_move: CameraMove) {
        self.actions.push(ToolAction::MoveCamera(camera_move));
    }

    /// Puts `text` on the system clipboard.
    pub fn copy_text(&mut self, text: impl Into<String>) {
        self.actions.push(ToolAction::CopyText(text.into()));
    }

    /// Makes `layer` the active layer, and the active object.
    pub fn set_active_layer(&mut self, layer: usize) {
        self.actions.push(ToolAction::SetActiveLayer(layer));
    }

    /// Makes `object` the active object, and its layer the active layer.
    pub fn set_active_object(&mut self, object: ActiveObject) {
        self.actions.push(ToolAction::SetActiveObject(object));
    }

    /// Draws layer `index` with `layer`'s settings this frame only. Several
    /// layers can be previewed in one frame.
    pub fn preview_layer(&mut self, index: usize, layer: Layer) {
        self.actions.push(ToolAction::PreviewLayer { index, layer });
    }

    /// Bakes a mesh layer into splats ([`ToolAction::BakeMesh`]); the handle
    /// follows the bake.
    pub fn bake_mesh(&mut self, request: BakeRequest) -> JobHandle {
        let handle = JobHandle::default();
        self.actions
            .push(ToolAction::BakeMesh(request, None, handle.clone()));
        handle
    }

    /// Bakes a mesh layer into splats as [`Self::bake_mesh`] does, then
    /// hands them to `then` in the background ([`BakeFinish`]), which
    /// returns the splats the new layer gets: e.g. fewer, merged ones.
    pub fn bake_mesh_then(
        &mut self,
        request: BakeRequest,
        then: impl FnOnce(SplatCloud, &Progress) -> Result<SplatCloud, JobError> + Send + 'static,
    ) -> JobHandle {
        self.bake_mesh_with(request, BakeFinish::new(then))
    }

    /// Bakes a mesh layer into splats as [`Self::bake_mesh`] does, then
    /// finishes them as `finish` says: its `then`, and its refine if it
    /// has one.
    pub fn bake_mesh_with(&mut self, request: BakeRequest, finish: BakeFinish) -> JobHandle {
        let handle = JobHandle::default();
        self.actions
            .push(ToolAction::BakeMesh(request, Some(finish), handle.clone()));
        handle
    }

    /// Bakes the relit look of splat layers into their colors
    /// ([`ToolAction::BakeLight`]); the handle follows the bake.
    pub fn bake_light(&mut self, request: BakeLightRequest) -> JobHandle {
        let handle = JobHandle::default();
        self.actions
            .push(ToolAction::BakeLight(request, handle.clone()));
        handle
    }

    /// Runs `work` in the background (see [`Job`]): it gets a [`Progress`]
    /// to report to and check for cancellation, and returns the edit to make.
    /// The handle follows the job. If another job is running, this one fails
    /// at once (check [`EditorContext::why_no_job`] first).
    pub fn run_job(
        &mut self,
        name: impl Into<String>,
        work: impl FnOnce(&Progress) -> Result<JobOutput, JobError> + Send + 'static,
    ) -> JobHandle {
        let handle = JobHandle::default();
        self.actions.push(ToolAction::RunJob(Job {
            name: name.into(),
            handle: handle.clone(),
            work: Box::new(work),
        }));
        handle
    }

    /// Like [`EditorContext::run_job`], but the app first draws the splats
    /// (or the scene, [`ViewOutput::Shown`]) from the request's cameras
    /// ([`ViewRequest`]), a few views a frame.
    /// `each` turns each view into what the job keeps, on the UI thread as
    /// the view comes back, so keep it cheap (cut a depth map down, convert
    /// a color view); it lets a job of many views hold less than every full
    /// image at once. `work` then gets what `each` made, in the cameras'
    /// order, in the background like a job's work. Fails at once if a camera
    /// is empty or too large, or if another job runs.
    pub fn run_view_job<T: Send + 'static>(
        &mut self,
        name: impl Into<String>,
        request: ViewRequest,
        each: impl FnMut(usize, ViewImage) -> T + Send + 'static,
        work: impl FnOnce(Vec<T>, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static,
    ) -> JobHandle {
        let handle = JobHandle::default();
        let sink = job::view_sink(request.cameras.len(), each, work);
        self.actions.push(ToolAction::RunViewJob(ViewJob {
            name: name.into(),
            handle: handle.clone(),
            request,
            sink,
        }));
        handle
    }

    /// [`EditorContext::run_view_job`] for views too many to hold at once,
    /// such as a video's frames: `work` gets them one by one, in the
    /// cameras' order, from a [`ViewStream`]. Where work can run beside the
    /// UI thread (the desktop, the web's threaded build), it starts at
    /// once, and the views are drawn as it takes them, a few ahead of it;
    /// elsewhere they're all drawn first and held, then the work runs.
    /// Its [`Span`] covers what [`ViewRequest::progress_share`] leaves:
    /// give drawing none of it when the work keeps pace with the views.
    pub fn run_view_stream(
        &mut self,
        name: impl Into<String>,
        request: ViewRequest,
        work: impl FnOnce(ViewStream, Span<'_>) -> Result<JobOutput, JobError> + Send + 'static,
    ) -> JobHandle {
        let handle = JobHandle::default();
        let sink = job::stream_sink(request.cameras.len(), work);
        self.actions.push(ToolAction::RunViewJob(ViewJob {
            name: name.into(),
            handle: handle.clone(),
            request,
            sink,
        }));
        handle
    }

    /// [`EditorContext::run_view_job`] for work that must be done on the UI
    /// thread and ends in its own time, such as feeding the browser's video
    /// encoder and waiting for its last frames: `work` gets the views one
    /// by one in the cameras' order, and is polled once a frame after the
    /// last until it ends the job ([`ViewsOnUi`]). Drawing counts for
    /// [`ViewRequest::progress_share`] of the progress, the rest jumps
    /// when it ends: give drawing all of it when the work keeps pace.
    pub fn run_view_job_on_ui(
        &mut self,
        name: impl Into<String>,
        request: ViewRequest,
        work: impl ViewsOnUi,
    ) -> JobHandle {
        let handle = JobHandle::default();
        let sink = job::ui_sink(request.cameras.len(), work);
        self.actions.push(ToolAction::RunViewJob(ViewJob {
            name: name.into(),
            handle: handle.clone(),
            request,
            sink,
        }));
        handle
    }
}

/// A one-step selection by `filter`.
fn filter_step(
    filter: ShaderFilter,
    mode: SelectionMode,
    purpose: StrokeUse,
    label: Option<String>,
) -> SelectionStep {
    // Filters pick splats wherever they are: whole Gaussian and depth
    // don't matter.
    SelectionStep {
        mode,
        purpose,
        label,
        ..SelectionStep::new(SelectionShape::Shader(Arc::new(filter)))
    }
}

/// Camera matrices for the viewport, e.g. for gizmos.
#[derive(Clone, Copy, Debug)]
pub struct ViewInfo {
    pub view: Mat4,
    pub proj: Mat4,
}

/// A tool's view of the app for one frame: the editor plus the viewport.
///
/// It dereferences to [`EditorContext`] (via the `Deref` trait), so
/// `ctx.document()` or `ctx.select(..)` work directly on a `ToolContext`.
/// Read through methods, as `EditorContext` is.
pub struct ToolContext<'a> {
    ui: &'a egui::Ui,
    response: &'a egui::Response,
    painter: &'a egui::Painter,
    scene: &'a ScenePainter,
    view: ViewInfo,
    editor: EditorContext<'a>,
}

impl<'a> std::ops::Deref for ToolContext<'a> {
    type Target = EditorContext<'a>;

    fn deref(&self) -> &Self::Target {
        &self.editor
    }
}

impl std::ops::DerefMut for ToolContext<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.editor
    }
}

impl<'a> ToolContext<'a> {
    /// Called by the app (and tests in its place).
    pub fn new(
        ui: &'a egui::Ui,
        response: &'a egui::Response,
        painter: &'a egui::Painter,
        scene: &'a ScenePainter,
        view: ViewInfo,
        editor: EditorContext<'a>,
    ) -> Self {
        Self {
            ui,
            response,
            painter,
            scene,
            view,
            editor,
        }
    }

    /// The viewport's `Ui`, for reading input and the egui context.
    pub fn ui(&self) -> &'a egui::Ui {
        self.ui
    }

    /// The viewport's response: hover, clicks and drags.
    pub fn response(&self) -> &'a egui::Response {
        self.response
    }

    /// Draws over the viewport, clipped to it, for overlays like a selection
    /// rectangle.
    pub fn painter(&self) -> &'a egui::Painter {
        self.painter
    }

    /// Draws in the 3D scene, depth tested (see [`ScenePainter`]).
    pub fn scene(&self) -> &'a ScenePainter {
        self.scene
    }

    /// The camera's matrices.
    pub fn view(&self) -> ViewInfo {
        self.view
    }

    /// Converts a screen position to viewport pixels (origin top-left, y down),
    /// the space [`SelectionShape`] uses.
    pub fn to_viewport_px(&self, pos: egui::Pos2) -> [f32; 2] {
        let ppp = self.ui.ctx().pixels_per_point();
        let p = (pos - self.response.rect.min) * ppp;
        [p.x, p.y]
    }

    /// Converts a length in points to viewport pixels.
    pub fn points_to_px(&self, points: f32) -> f32 {
        points * self.ui.ctx().pixels_per_point()
    }
}

/// Everything the plugins registered.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<Registered>,
    tools: Vec<Box<dyn Tool>>,
    panels: Vec<Box<dyn Panel>>,
    menu_items: Vec<Box<dyn MenuItem>>,
    frame_hooks: Vec<Box<dyn FrameHook>>,
    /// Shared with the threads that read and write files.
    formats: Vec<Arc<dyn SplatFormat>>,
    mesh_formats: Vec<Arc<dyn MeshFormat>>,
    project_formats: Vec<Arc<dyn ProjectFormat>>,
}

/// A plugin and what it registered, as index ranges into the registry's lists.
struct Registered {
    plugin: Box<dyn Plugin>,
    tools: Range<usize>,
    panels: Range<usize>,
    menu_items: Range<usize>,
    formats: Range<usize>,
    mesh_formats: Range<usize>,
    project_formats: Range<usize>,
}

/// What one plugin added, for listing it.
pub struct PluginInfo<'a> {
    pub name: &'a str,
    pub tools: Vec<&'a str>,
    pub panels: Vec<&'a str>,
    pub menu_items: Vec<&'a str>,
    /// Splat formats, then mesh formats, then project formats.
    pub formats: Vec<&'a str>,
}

impl Registry {
    /// Loads `plugin`: it registers its tools, panels, menu items and file
    /// formats.
    pub fn register(&mut self, plugin: impl Plugin + 'static) {
        let start = (
            self.tools.len(),
            self.panels.len(),
            self.menu_items.len(),
            self.formats.len(),
            self.mesh_formats.len(),
            self.project_formats.len(),
        );
        plugin.register(self);
        self.plugins.push(Registered {
            plugin: Box::new(plugin),
            tools: start.0..self.tools.len(),
            panels: start.1..self.panels.len(),
            menu_items: start.2..self.menu_items.len(),
            formats: start.3..self.formats.len(),
            mesh_formats: start.4..self.mesh_formats.len(),
            project_formats: start.5..self.project_formats.len(),
        });
    }

    /// Adds a splat file format.
    pub fn register_format(&mut self, format: impl SplatFormat + 'static) {
        self.formats.push(Arc::new(format));
    }

    /// The registered splat formats, in registration order (which also
    /// decides which reads a file that several recognize).
    pub fn formats(&self) -> &[Arc<dyn SplatFormat>] {
        &self.formats
    }

    /// Adds a mesh file format.
    pub fn register_mesh_format(&mut self, format: impl MeshFormat + 'static) {
        self.mesh_formats.push(Arc::new(format));
    }

    /// The registered mesh formats, in registration order; see
    /// [`FileFormats::reader_for`] for which reads a file.
    pub fn mesh_formats(&self) -> &[Arc<dyn MeshFormat>] {
        &self.mesh_formats
    }

    /// Adds a project (whole scene) file format.
    pub fn register_project_format(&mut self, format: impl ProjectFormat + 'static) {
        self.project_formats.push(Arc::new(format));
    }

    /// The registered project formats, in registration order.
    pub fn project_formats(&self) -> &[Arc<dyn ProjectFormat>] {
        &self.project_formats
    }

    pub fn register_tool(&mut self, tool: impl Tool + 'static) {
        self.tools.push(Box::new(tool));
    }

    pub fn register_panel(&mut self, panel: impl Panel + 'static) {
        self.panels.push(Box::new(panel));
    }

    pub fn register_menu_item(&mut self, item: impl MenuItem + 'static) {
        self.menu_items.push(Box::new(item));
    }

    /// The loaded plugins, in load order, with what each one added.
    pub fn plugins(&self) -> impl Iterator<Item = PluginInfo<'_>> {
        self.plugins.iter().map(|p| PluginInfo {
            name: p.plugin.name(),
            tools: self.tools[p.tools.clone()]
                .iter()
                .map(|t| t.name())
                .collect(),
            panels: self.panels[p.panels.clone()]
                .iter()
                .map(|p| p.title())
                .collect(),
            menu_items: self.menu_items[p.menu_items.clone()]
                .iter()
                .map(|m| m.name())
                .collect(),
            formats: self.formats[p.formats.clone()]
                .iter()
                .map(|f| f.name())
                .chain(
                    self.mesh_formats[p.mesh_formats.clone()]
                        .iter()
                        .map(|f| f.name()),
                )
                .chain(
                    self.project_formats[p.project_formats.clone()]
                        .iter()
                        .map(|f| f.name()),
                )
                .collect(),
        })
    }

    /// The registered tools; the app keeps track of which one is active by index.
    pub fn tools_mut(&mut self) -> &mut [Box<dyn Tool>] {
        &mut self.tools
    }

    /// The registered panels, in registration order.
    pub fn panels_mut(&mut self) -> &mut [Box<dyn Panel>] {
        &mut self.panels
    }

    /// The registered menu items, in registration order.
    pub fn menu_items_mut(&mut self) -> &mut [Box<dyn MenuItem>] {
        &mut self.menu_items
    }

    /// Adds work to do every frame ([`FrameHook`]).
    pub fn register_frame_hook(&mut self, hook: impl FrameHook + 'static) {
        self.frame_hooks.push(Box::new(hook));
    }

    /// The registered frame hooks, in registration order, which is the
    /// order they're called in.
    pub fn frame_hooks_mut(&mut self) -> &mut [Box<dyn FrameHook>] {
        &mut self.frame_hooks
    }

    /// Every tool's, panel's and menu item's settings to keep between
    /// sessions ([`Tool::save_settings`]), by a key naming its owner.
    pub fn save_settings(&self) -> BTreeMap<String, String> {
        let tools = self
            .tools
            .iter()
            .map(|t| (settings_key("tool", t.name()), t.save_settings()));
        let panels = self
            .panels
            .iter()
            .map(|p| (settings_key("panel", p.title()), p.save_settings()));
        let items = self
            .menu_items
            .iter()
            .map(|m| (settings_key("menu", m.name()), m.save_settings()));
        tools
            .chain(panels)
            .chain(items)
            .filter_map(|(key, saved)| Some((key, saved?)))
            .collect()
    }

    /// Hands settings saved by [`Self::save_settings`] back to their owners.
    pub fn load_settings(&mut self, saved: &BTreeMap<String, String>) {
        let all = (0..self.tools.len(), 0..self.panels.len());
        self.load_settings_of(all.0, all.1, 0..self.menu_items.len(), saved);
    }

    /// As [`Self::load_settings`], for what the plugin registered last
    /// added only: one registered after the others had theirs, which keep
    /// the settings they have now.
    pub fn load_last_plugin_settings(&mut self, saved: &BTreeMap<String, String>) {
        if let Some(last) = self.plugins.last() {
            let (tools, panels) = (last.tools.clone(), last.panels.clone());
            self.load_settings_of(tools, panels, last.menu_items.clone(), saved);
        }
    }

    fn load_settings_of(
        &mut self,
        tools: Range<usize>,
        panels: Range<usize>,
        menu_items: Range<usize>,
        saved: &BTreeMap<String, String>,
    ) {
        for tool in &mut self.tools[tools] {
            if let Some(s) = saved.get(&settings_key("tool", tool.name())) {
                tool.load_settings(s);
            }
        }
        for panel in &mut self.panels[panels] {
            if let Some(s) = saved.get(&settings_key("panel", panel.title())) {
                panel.load_settings(s);
            }
        }
        for item in &mut self.menu_items[menu_items] {
            if let Some(s) = saved.get(&settings_key("menu", item.name())) {
                item.load_settings(s);
            }
        }
    }
}

fn settings_key(kind: &str, name: &str) -> String {
    format!("{kind}/{name}")
}

#[cfg(test)]
mod tests {
    use super::AppliesTo;

    #[test]
    fn applies_to_is_a_set_of_kinds_of_object() {
        let set = AppliesTo::LAYERS | AppliesTo::MESH_NODES;
        assert!(set.contains(AppliesTo::SPLAT_LAYERS));
        assert!(set.contains(AppliesTo::MESH_LAYERS | AppliesTo::MESH_NODES));
        assert!(!set.contains(AppliesTo::SCENE));
        assert_eq!(AppliesTo::default(), AppliesTo::NONE);
        let mut grown = AppliesTo::SCENE;
        grown |= AppliesTo::MEASUREMENTS;
        assert_eq!(grown, AppliesTo::SCENE.union(AppliesTo::MEASUREMENTS));
        assert!(!grown.contains(AppliesTo::CROP_VOLUMES));
    }
}
