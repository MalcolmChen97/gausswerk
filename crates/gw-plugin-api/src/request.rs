//! Requests: what tools and panels ask the app to work out (selection
//! steps on the GPU, values, histograms), and its answers.

use glam::Vec3;
use gw_core::paint::PaintPreview;
use gw_core::{DepthLimit, SelectionMode, SelectionShape, ShaderFilter, ShaderValues};

use crate::{FileTarget, JobHandle, JobOutcome, PickedFiles};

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
    /// The stroke's last step. One with an attribute or shader filter that
    /// begins and doesn't finish previews what it would select: ask for it
    /// at each frame, as it goes once a frame doesn't, then for one that
    /// finishes.
    pub finish: bool,
    /// What the hits are for.
    pub purpose: StrokeUse,
    /// The undo label; `None` uses the active tool's name.
    pub label: Option<String>,
    /// Lets a selection made again with other settings replace its earlier
    /// result rather than pile up in the undo history ("adjust last
    /// operation"): when a stroke with a key begins and the last edit is the
    /// one made with that key (undone and redone or not), that edit is
    /// undone first, so the new one starts from the selection it started from.
    pub amend: Option<StepKey>,
    /// The selection joins the last undo step ([`gw_core::Named::joins`]):
    /// for one made in answer to an edit, which has no `amend`.
    pub joins: bool,
    /// With [`StrokeUse::Tool`]: hand the tool the hits so far every few
    /// frames while the stroke lasts ([`crate::StrokeResult::LiveHits`]),
    /// for what it previews. Read at each step: a stroke stops asking once
    /// it has what it needs (Paint's Blend, once it has its radius).
    pub live: bool,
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
            joins: false,
            live: false,
        }
    }
}

/// Identifies one operation across re-runs, each an undo step that replaces
/// the one before: a selection ([`SelectionStep::amend`]) or an edit
/// ([`crate::EditorContext::replace_edit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StepKey(u64);

impl StepKey {
    /// A key no other operation has.
    #[expect(
        clippy::new_without_default,
        reason = "each call makes a new key, which a `Default` would hide"
    )]
    pub fn new() -> Self {
        #[expect(
            plugin_global_state,
            reason = "a counter, so keys are unique across plugins"
        )]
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
    /// Handed to the tool that made the stroke ([`crate::Tool::receive`]).
    /// Meanwhile the hit splats are drawn painted with `preview`, if given.
    /// With `faces`, the mesh faces the stroke touches anywhere are handed
    /// over too (hidden and locked ones aren't). As a selection, it hits
    /// the active layer only, unless it's a click.
    Tool {
        preview: Option<PaintPreview>,
        faces: bool,
    },
}

/// A value per splat, or why the shader didn't compile.
pub type Values = Result<Vec<f32>, String>;

/// Says which request an answer is for: a tool or panel makes one for each
/// thing it asks ([`crate::EditorContext::ask`]) and keeps it, to tell the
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
        #[expect(
            plugin_global_state,
            reason = "a counter, so ids are unique across plugins"
        )]
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// What a tool or panel asks the app to work out ([`crate::EditorContext::ask`]):
/// the answer comes to its `answered` a few frames later, once the GPU has
/// it ([`crate::Tool::answered`], [`crate::Panel::answered`]).
#[derive(Clone, Debug)]
pub enum Request {
    /// The surface point seen at a viewport pixel (see
    /// [`crate::ToolContext::to_viewport_px`]): splats or meshes, whichever is
    /// nearer. One pick runs at a time: a newer one replaces one still
    /// waiting its turn, which then gets no answer. So to follow the
    /// cursor, ask again only once the last pick has answered; asking on
    /// every move gets no answers until it stops.
    Pick { at: [f32; 2] },
    /// The color seen in the circle of `radius` pixels around a viewport pixel
    /// (see [`crate::ToolContext::to_viewport_px`]), averaged: of splats and
    /// meshes in any layer, locked ones and textures included, without tints,
    /// the grid, the background and what plugins draw. With `lit` it's the
    /// color on screen, with the scene's lights, shadows, exposure and tone
    /// mapping; else the surface's own, what the light falls on.
    ///
    /// The scene is drawn again for each, one a frame, so ask on a click
    /// rather than whenever the pointer moves.
    Color {
        at: [f32; 2],
        radius: f32,
        lit: bool,
    },
    /// The splats `filter` keeps, run over them on the GPU, without
    /// changing the selection.
    Hits(ShaderFilter),
    /// `shader`'s `fn value(i: u32) -> f32` for every splat, worked out
    /// on the GPU (see [`gw_core::ShaderValues`]). One runs at a time: a
    /// newer request waits for it, and replaces one still waiting (which is
    /// answered with an error).
    Values(ShaderValues),
    /// Word once the job `handle` follows has ended (from
    /// [`crate::EditorContext::run_job`] or its kin), after its edit is made and
    /// its [`crate::JobOutput::hand_back`] has run: how it ended. Asked for after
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
    /// Files for the user to pick, to read: the open dialog, listing the
    /// files with `extensions` (without their dots; none: every file), which
    /// `description` names ("Environment maps"). With `several` they can pick
    /// more than one.
    ///
    /// Ask for it, or a folder, when the user does something: a browser shows
    /// the dialog only shortly after a click or a key.
    OpenFiles {
        description: String,
        extensions: Vec<String>,
        several: bool,
    },
    /// A folder for the user to pick, to read with everything under it: the
    /// folder dialog, titled `title` (a browser titles it itself).
    OpenFolder { title: String },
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
    /// To [`Request::Color`]: the color (sRGB, 0–1), or `None` if nothing is
    /// seen there.
    Color(Option<Vec3>),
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
    /// To [`Request::OpenFiles`] and [`Request::OpenFolder`]: what the user
    /// picked, or `None` if they cancelled.
    Picked(Option<PickedFiles>),
}

impl Answer {
    /// A pick's point (`Some(None)`: nothing solid there).
    pub fn pick(&self) -> Option<Option<Vec3>> {
        match self {
            Self::Pick(point) => Some(*point),
            _ => None,
        }
    }

    /// The color seen (`Some(None)`: nothing is seen there).
    pub fn color(&self) -> Option<Option<Vec3>> {
        match self {
            Self::Color(color) => Some(*color),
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

    /// The files or folder picked (`Some(None)`: the user cancelled).
    pub fn into_picked(self) -> Option<Option<PickedFiles>> {
        match self {
            Self::Picked(picked) => Some(picked),
            _ => None,
        }
    }
}

/// Who gets the answers to what a context asks: the tool, panel or frame
/// hook the app made it for, by its index in the registry. Set by the app
/// ([`crate::EditorContext::set_asker`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    Tool(usize),
    Panel(usize),
    Hook(usize),
}
