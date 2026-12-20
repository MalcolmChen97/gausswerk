//! Sandboxed tools: the host's side of the `tools` and `tool-control`
//! interfaces of `wit/gausswerk.wit`. While one is active, [`WasmTool`] sends the
//! plugin what the pointer does (`input`, only when something changed),
//! the keys it asked for (`key`), the surface points it asked for
//! (`picked`) and the drags of the gizmo it shows (`gizmo-moved`, see
//! `gizmo.rs`), and turns its answers into the same selection steps, picks
//! and commands a compiled-in tool would make. What it draws is data too
//! (`mark`s), kept and drawn every frame until its next answer.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use gw_plugin_api::glam::{self, Mat4, Vec3};
use gw_plugin_api::gw_core::faces::FaceHits;
use gw_plugin_api::gw_core::paint::{Paint, PaintPreview};
use gw_plugin_api::gw_core::{DepthLimit, Document, Named, SelectionMode, SelectionShape, Trs};
use gw_plugin_api::{
    Answer, EditorContext, RequestId, Role, SelectionSettings, SelectionStep, SharedOptions,
    StrokeUse, Tool, ToolContext, ToolKey, egui, icons,
};
use gw_plugin_kit::plane::{FitError, SurfaceFit, fit_surface};

use crate::answer::{Asking, Pending, Reply};
use crate::bindings::gausswerk::plugin::tool_control::{self, GizmoTransform, ScreenShape};
use crate::bindings::gausswerk::plugin::types::SelectionMode as WitMode;
use crate::bindings::gausswerk::plugin::viewport::InputKind;
use crate::engine::{Resource, Store, format_err};
use crate::gizmo::{self, GizmoHandle, Moved, Request, Shown};
use crate::host::{self, State};
use crate::panel::kept_settings;
use crate::registry::{Command, ToolLook, ToolSpec};
use crate::viewport::{Camera, InputEvent, MAX_POINTS, Mark, camera_of, draw_marks};
use crate::widget::{Images, draw};
use crate::{CallError, Instance, Owner, Widget, engine};

/// The keys a tool can ask for, by their names in the WIT file. Escape
/// (the app's, to leave a tool), Tab (egui's, to move the keyboard between
/// widgets) and D (held, the app's, to edit the selection's axes) aren't
/// offered.
const KEYS: &[(&str, egui::Key)] = {
    use egui::Key::*;
    &[
        ("enter", Enter),
        ("backspace", Backspace),
        ("delete", Delete),
        ("insert", Insert),
        ("space", Space),
        ("home", Home),
        ("end", End),
        ("page-up", PageUp),
        ("page-down", PageDown),
        ("arrow-up", ArrowUp),
        ("arrow-down", ArrowDown),
        ("arrow-left", ArrowLeft),
        ("arrow-right", ArrowRight),
        ("a", A),
        ("b", B),
        ("c", C),
        ("e", E),
        ("f", F),
        ("g", G),
        ("h", H),
        ("i", I),
        ("j", J),
        ("k", K),
        ("l", L),
        ("m", M),
        ("n", N),
        ("o", O),
        ("p", P),
        ("q", Q),
        ("r", R),
        ("s", S),
        ("t", T),
        ("u", U),
        ("v", V),
        ("w", W),
        ("x", X),
        ("y", Y),
        ("z", Z),
        ("0", Num0),
        ("1", Num1),
        ("2", Num2),
        ("3", Num3),
        ("4", Num4),
        ("5", Num5),
        ("6", Num6),
        ("7", Num7),
        ("8", Num8),
        ("9", Num9),
        ("[", OpenBracket),
        ("]", CloseBracket),
        ("-", Minus),
        ("=", Equals),
        (",", Comma),
        (".", Period),
        ("/", Slash),
        (";", Semicolon),
    ]
};

/// A key event taken for the tool before the app's shortcuts, to send at
/// its next `update`.
struct Claimed {
    /// Its name in [`KEYS`].
    name: &'static str,
    pressed: bool,
    repeat: bool,
    modifiers: egui::Modifiers,
}

/// A surface point a tool asked for (`pick-surface`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PickRequest {
    /// Viewport pixels.
    pub at: [f32; 2],
    pub tag: u32,
}

/// A step of a selection stroke a tool asked for (`stroke`).
#[derive(Clone, Debug)]
pub(crate) struct StrokeRequest {
    pub shape: ScreenShape,
    pub mode: SelectionMode,
    pub begin: bool,
    pub finish: bool,
    /// Its hits go to the tool's `hits` rather than the selection.
    pub for_tool: bool,
}

/// What a tool asked for with `tool-control` during one call.
#[derive(Default)]
pub(crate) struct Asked {
    pub pick: Option<PickRequest>,
    pub stroke: Option<StrokeRequest>,
    pub preview: Option<PaintPreview>,
    pub gizmo: Option<Request>,
    /// It asked for its marks again (`redraw`).
    pub redraw: bool,
}

/// What a tool's call gave: what only the tool can do while it's active
/// (its marks, the next step of its stroke, the pick, preview and gizmo it
/// asked for), and what it asked of the document (`reply`), which is done
/// even if it isn't active any more.
pub(crate) struct ToolReply {
    /// From `marks`: none keeps those drawn (`painter.keep`), or the
    /// call wasn't `marks`.
    pub marks: Option<Vec<Mark>>,
    pub asked: Asked,
    pub reply: Reply,
}

/// A tool's call's answer, checked, or why it can't be used.
pub(crate) type ToolAnswer = Result<ToolReply, String>;

/// A store's part in tools' requests, and what a tool's call is lent.
#[derive(Default)]
pub(crate) struct ToolState {
    /// The active tool's gizmo is being dragged: it can't be shown again
    /// or hidden until it's let go.
    pub gizmo_dragged: bool,
    /// A tool's call that may ask for picks, strokes and gizmos is
    /// running.
    open: bool,
    asked: Asked,
    /// Strokes asked for in this call, which tells the last one's handle.
    strokes: u32,
    /// The pick lent to `picked`: what was asked, and the point found.
    pub pick: Option<(PickRequest, Option<Vec3>)>,
    /// The camera when the pick lent to `picked` was answered.
    pub pick_camera: Option<Camera>,
    /// The hits lent to `hits`.
    pub hits: Option<Vec<u32>>,
    /// The drag lent to `gizmo-moved`: where it took the gizmo, and
    /// whether it's over.
    pub drag: Option<(Trs, bool)>,
}

impl ToolState {
    /// Why the tool can't show or hide its gizmo now, if it can't.
    fn gizmo_refused(&self) -> Option<&'static str> {
        if !self.open {
            Some(NOT_NOW)
        } else if self.gizmo_dragged {
            Some("not while the gizmo is dragged: it follows the pointer until it's let go")
        } else {
            None
        }
    }

    /// The gizmo request of the running call.
    pub(crate) fn asked_gizmo(&mut self) -> engine::Result<Option<&mut Request>> {
        if !self.open {
            return Err(format_err!(
                "a `gizmo` is only valid during the call that showed it"
            ));
        }
        Ok(self.asked.gizmo.as_mut())
    }

    /// The stroke `handle` asked for, if it's still the call's last.
    fn stroke(
        &mut self,
        handle: &Resource<StrokeStep>,
    ) -> engine::Result<Option<&mut StrokeRequest>> {
        if !self.open {
            return Err(format_err!(
                "a `stroke-step` is only valid during the call that asked for it"
            ));
        }
        Ok(self
            .asked
            .stroke
            .as_mut()
            .filter(|_| handle.rep() == self.strokes))
    }

    /// The preview being set, during the call that asked for it.
    fn preview(&mut self) -> engine::Result<&mut PaintPreview> {
        if !self.open {
            return Err(format_err!(
                "a `hit-preview` is only valid during the call that asked for it"
            ));
        }
        self.asked
            .preview
            .as_mut()
            .ok_or_else(|| format_err!("the stroke's preview was asked for again since"))
    }
}

/// The host's side of a `stroke-step` handle: which of the call's
/// strokes it is.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct StrokeStep;

/// The host's side of a `hit-preview` handle ([`Asked::preview`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct HitPreview;

/// The host's side of a `surface-pick` handle ([`ToolState::pick`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentPick;

/// The host's side of a `surface-fit` handle: the plane found.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct SurfaceFitHandle(SurfaceFit);

/// The host's side of a `stroke-hits` handle ([`ToolState::hits`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentHits;

impl tool_control::Host for State {
    fn pick_surface(&mut self, (x, y): (f32, f32), tag: u32) -> engine::Result<Result<(), String>> {
        let state = &mut self.tool;
        Ok(if !state.open {
            Err(NOT_NOW.into())
        } else if !(x.is_finite() && y.is_finite()) {
            Err("a pixel that isn't a number".into())
        } else {
            state.asked.pick = Some(PickRequest { at: [x, y], tag });
            Ok(())
        })
    }

    fn stroke(
        &mut self,
        shape: ScreenShape,
        mode: WitMode,
    ) -> engine::Result<Result<Resource<StrokeStep>, String>> {
        let state = &mut self.tool;
        if !state.open {
            return Ok(Err(NOT_NOW.into()));
        }
        if let Err(why) = check_shape(&shape) {
            return Ok(Err(why));
        }
        state.strokes += 1;
        state.asked.stroke = Some(StrokeRequest {
            shape,
            mode: mode.into(),
            begin: false,
            finish: false,
            for_tool: false,
        });
        // A new stroke's preview is asked for with it.
        state.asked.preview = None;
        Ok(Ok(Resource::new_own(state.strokes)))
    }

    fn show_gizmo(
        &mut self,
        transform: GizmoTransform,
    ) -> engine::Result<Result<Resource<GizmoHandle>, String>> {
        let state = &mut self.tool;
        Ok(match state.gizmo_refused() {
            Some(why) => Err(why.into()),
            None => gizmo::check(&transform).map(|spec| {
                state.asked.gizmo = Some(Request::Show(spec));
                Resource::new_own(0)
            }),
        })
    }

    fn hide_gizmo(&mut self) -> engine::Result<Result<(), String>> {
        let state = &mut self.tool;
        Ok(match state.gizmo_refused() {
            Some(why) => Err(why.into()),
            None => {
                state.asked.gizmo = Some(Request::Hide);
                Ok(())
            }
        })
    }

    fn redraw(&mut self) -> engine::Result<Result<(), String>> {
        let state = &mut self.tool;
        Ok(match state.open {
            true => {
                state.asked.redraw = true;
                Ok(())
            }
            false => Err(NOT_NOW.into()),
        })
    }
}

impl tool_control::HostStrokeStep for State {
    fn begin(&mut self, step: Resource<StrokeStep>) -> engine::Result<()> {
        if let Some(stroke) = self.tool.stroke(&step)? {
            stroke.begin = true;
        }
        Ok(())
    }

    fn finish(&mut self, step: Resource<StrokeStep>) -> engine::Result<()> {
        if let Some(stroke) = self.tool.stroke(&step)? {
            stroke.finish = true;
        }
        Ok(())
    }

    fn for_tool(&mut self, step: Resource<StrokeStep>) -> engine::Result<()> {
        if let Some(stroke) = self.tool.stroke(&step)? {
            stroke.for_tool = true;
        }
        Ok(())
    }

    fn preview(
        &mut self,
        step: Resource<StrokeStep>,
    ) -> engine::Result<Result<Resource<HitPreview>, String>> {
        let Some(stroke) = self.tool.stroke(&step)? else {
            return Ok(Err("another stroke was asked for since".into()));
        };
        if !(stroke.begin && stroke.for_tool) {
            return Ok(Err(
                "only the step that begins a stroke for the tool is previewed".into(),
            ));
        }
        self.tool.asked.preview = Some(PaintPreview::new(Paint::default()));
        Ok(Ok(Resource::new_own(0)))
    }

    fn drop(&mut self, _: Resource<StrokeStep>) -> engine::Result<()> {
        Ok(())
    }
}

/// `value` if it's 0 to 1, named `what` in why not.
fn unit(what: &str, value: f32) -> Result<f32, String> {
    match (0.0..=1.0).contains(&value) {
        true => Ok(value),
        false => Err(format!("a {what} of {value} (0 to 1 expected)")),
    }
}

impl tool_control::HostHitPreview for State {
    fn set_color(
        &mut self,
        _: Resource<HitPreview>,
        color: Option<(f32, f32, f32)>,
    ) -> engine::Result<Result<(), String>> {
        let paint = &mut self.tool.preview()?.paint;
        let Some((r, g, b)) = color else {
            paint.recolor = false;
            return Ok(Ok(()));
        };
        if ![r, g, b].iter().all(|c| (0.0..=1.0).contains(c)) {
            return Ok(Err(format!(
                "a color of {r}, {g}, {b} (0 to 1 each expected)"
            )));
        }
        paint.recolor = true;
        paint.color = Vec3::new(r, g, b);
        Ok(Ok(()))
    }

    fn set_mode(
        &mut self,
        _: Resource<HitPreview>,
        mode: String,
    ) -> engine::Result<Result<(), String>> {
        let paint = &mut self.tool.preview()?.paint;
        Ok(crate::edit::paint_mode_named(&mode).map(|mode| paint.mode = mode))
    }

    fn set_strength(
        &mut self,
        _: Resource<HitPreview>,
        strength: f32,
    ) -> engine::Result<Result<(), String>> {
        let paint = &mut self.tool.preview()?.paint;
        Ok(unit("strength", strength).map(|v| paint.strength = v))
    }

    fn set_flatten(
        &mut self,
        _: Resource<HitPreview>,
        flatten: f32,
    ) -> engine::Result<Result<(), String>> {
        let paint = &mut self.tool.preview()?.paint;
        Ok(unit("flatten", flatten).map(|v| paint.flatten = v))
    }

    fn set_opacity(
        &mut self,
        _: Resource<HitPreview>,
        opacity: Option<f32>,
    ) -> engine::Result<Result<(), String>> {
        let paint = &mut self.tool.preview()?.paint;
        let Some(opacity) = opacity else {
            paint.set_opacity = false;
            return Ok(Ok(()));
        };
        Ok(unit("opacity", opacity).map(|v| {
            paint.set_opacity = true;
            paint.opacity = v;
        }))
    }

    fn set_only_selected(&mut self, _: Resource<HitPreview>, on: bool) -> engine::Result<()> {
        self.tool.preview()?.only_selected = on;
        Ok(())
    }

    fn drop(&mut self, _: Resource<HitPreview>) -> engine::Result<()> {
        Ok(())
    }
}

impl tool_control::HostSurfacePick for State {
    fn tag(&mut self, _: Resource<LentPick>) -> engine::Result<u32> {
        Ok(lent_pick(self)?.0.tag)
    }

    fn at(&mut self, _: Resource<LentPick>) -> engine::Result<(f32, f32)> {
        let [x, y] = lent_pick(self)?.0.at;
        Ok((x, y))
    }

    fn point(&mut self, _: Resource<LentPick>) -> engine::Result<Option<(f32, f32, f32)>> {
        Ok(lent_pick(self)?.1.map(|p| (p.x, p.y, p.z)))
    }

    fn eye(&mut self, _: Resource<LentPick>) -> engine::Result<(f32, f32, f32)> {
        lent_pick(self)?;
        let camera = self.tool.pick_camera.as_ref();
        let view = camera.map_or(Mat4::IDENTITY, |c| Mat4::from_cols_array(&c.view));
        Ok(view.inverse().w_axis.truncate().into())
    }

    fn fit(
        &mut self,
        _: Resource<LentPick>,
        radius: f32,
    ) -> engine::Result<Result<Resource<SurfaceFitHandle>, String>> {
        let Some(at) = lent_pick(self)?.1 else {
            return Ok(Err("Nothing solid there".into()));
        };
        if !(radius.is_finite() && radius > 0.0) {
            return Ok(Err(format!("a radius of {radius}")));
        }
        let world = self
            .tool
            .pick_camera
            .as_ref()
            .and_then(|camera| world_radius(camera, at, radius));
        let Some(world) = world else {
            return Ok(Err(FitError::TooFew.message().into()));
        };
        // Picks are answered in tools' calls, which are lent the app's
        // document, never a job's copy.
        let fit = host::DOCUMENT.with(|doc| fit_surface(doc, at, world));
        Ok(match fit {
            Ok(fit) => Ok(self.table.push(SurfaceFitHandle(fit))?),
            Err(why) => Err(why.message().into()),
        })
    }

    fn drop(&mut self, _: Resource<LentPick>) -> engine::Result<()> {
        Ok(())
    }
}

fn lent_pick(state: &State) -> engine::Result<&(PickRequest, Option<Vec3>)> {
    state
        .tool
        .pick
        .as_ref()
        .ok_or_else(|| format_err!("a `surface-pick` is only lent during `picked`"))
}

impl tool_control::HostSurfaceFit for State {
    fn point(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<(f32, f32, f32)> {
        Ok(self.table.get(&fit)?.0.plane.point.into())
    }

    fn normal(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<(f32, f32, f32)> {
        Ok(self
            .table
            .get(&fit)?
            .0
            .plane
            .normal
            .normalize_or_zero()
            .into())
    }

    fn radius(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<f32> {
        Ok(self.table.get(&fit)?.0.radius)
    }

    fn samples(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<u32> {
        Ok(self.table.get(&fit)?.0.samples as u32)
    }

    fn on_mesh(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<bool> {
        Ok(self.table.get(&fit)?.0.mesh)
    }

    fn drop(&mut self, fit: Resource<SurfaceFitHandle>) -> engine::Result<()> {
        self.table.delete(fit)?;
        Ok(())
    }
}

/// `points` on screen as a length in the scene at `at`, as `camera` sees
/// it; `None` if it can't see `at`.
fn world_radius(camera: &Camera, at: Vec3, points: f32) -> Option<f32> {
    let view = Mat4::from_cols_array(&camera.view);
    let clip = Mat4::from_cols_array(&camera.proj) * view;
    let (width, height) = camera.size;
    let pixel = |p: Vec3| {
        let c = clip * p.extend(1.0);
        (c.w > 0.0).then(|| glam::Vec2::new(c.x / c.w * width, c.y / c.w * height) * 0.5)
    };
    // A short step along the camera's right, measured on screen.
    let to_camera = view.inverse();
    let right = to_camera.x_axis.truncate().normalize_or_zero();
    let step = at.distance(to_camera.w_axis.truncate()).max(1e-6) * 0.01;
    let per_unit = pixel(at)?.distance(pixel(at + right * step)?) / step;
    (per_unit > 1e-9).then(|| points * camera.pixels_per_point / per_unit)
}

impl tool_control::HostStrokeHits for State {
    fn count(&mut self, _: Resource<LentHits>) -> engine::Result<u32> {
        Ok(lent_hits(self)?.len() as u32)
    }

    fn indices(
        &mut self,
        _: Resource<LentHits>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<u32>> {
        let hits = lent_hits(self)?;
        Ok(hits[host::span(start, count, hits.len())].to_vec())
    }

    fn drop(&mut self, _: Resource<LentHits>) -> engine::Result<()> {
        Ok(())
    }
}

fn lent_hits(state: &State) -> engine::Result<&[u32]> {
    state
        .tool
        .hits
        .as_deref()
        .ok_or_else(|| format_err!("a `stroke-hits` is only lent during `hits`"))
}

const NOT_NOW: &str = concat!(
    "picks, strokes, gizmos and redraws can only be asked for during ",
    crate::tool_calls!()
);

/// Calls `f` (one of [`crate::tool_calls`]) with picks, strokes and
/// gizmos allowed. They're kept in the store for [`take`], unless the
/// call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    let state = &mut store.data_mut().tool;
    state.open = true;
    state.asked = Asked::default();
    let result = f(store);
    let state = &mut store.data_mut().tool;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.asked = Asked::default();
    }
    result
}

/// What the last call asked for.
pub(crate) fn take(store: &mut Store<State>) -> Asked {
    std::mem::take(&mut store.data_mut().tool.asked)
}

/// One of a component's tools.
pub(crate) struct WasmTool {
    spec: ToolSpec,
    /// Its number among the plugin's tools, which finds its look
    /// ([`Instance::with_tool_look`]).
    index: usize,
    /// Its key, if no one else has it.
    shortcut: Option<egui::Key>,
    /// Its key events this frame, taken from egui's input.
    claimed: Vec<Claimed>,
    /// Enter was pressed this frame while it takes "apply".
    apply_pressed: bool,
    instance: Rc<Instance>,
    /// Where the pointer was last sent, and with which keys; `None` while
    /// it's away (or `leave` was sent).
    last: Option<([f32; 2], egui::Modifiers)>,
    /// A press was sent, and its release not yet.
    pressed: bool,
    /// A move (hover or drag) held back while an answer is to come, the
    /// latest one: moves don't queue up behind a busy plugin.
    held: Option<(InputKind, [f32; 2])>,
    /// "cancel" was sent for the drag Escape dropped (`cancel_drag`).
    drag_cancelled: bool,
    /// What the tool draws, from its last `marks`.
    marks: Vec<Mark>,
    /// Whether the stroke under way is the tool's (`for-tool` on its first
    /// step), which its later steps are too.
    stroke_for_tool: bool,
    /// How the viewport saw the scene last frame: the camera of the marks
    /// a call that asks for a redraw gets with its answer.
    camera: Option<Camera>,
    /// The document's revision and the plugin's changes when its marks
    /// were last asked for: none since it was picked, or since it asked
    /// for a redraw.
    marks_asked: Option<(u64, u64)>,
    /// The answers to its calls still to be done, oldest first.
    answers: VecDeque<Pending<ToolAnswer>>,
    /// The options' widgets, or why they can't be shown.
    options: Result<Vec<Widget>, String>,
    /// `options`, asked for again after each of the plugin's
    /// [`Instance::changes`] and each change to the document.
    asking_options: Asking<(u64, u64), Result<Vec<Widget>, CallError>>,
    /// The pick the GPU is working on, and what the tool asked.
    pick: Option<(RequestId, PickRequest)>,
    /// What the GPU found for it, for the plugin to hear next frame.
    picked: Option<(PickRequest, Option<Vec3>)>,
    /// The pick asked for since, which waits for it: the app works on one
    /// at a time, and a newer request would replace one still waiting,
    /// which then never answers.
    next_pick: Option<PickRequest>,
    /// The gizmo it shows, if any.
    gizmo: Option<Shown>,
    /// The options' images on the GPU.
    images: Images,
}

impl WasmTool {
    /// Tool number `index` of the plugin, as `spec` registered it, with
    /// `shortcut` if no one else has it.
    pub(crate) fn new(
        spec: ToolSpec,
        index: usize,
        shortcut: Option<egui::Key>,
        instance: Rc<Instance>,
    ) -> Self {
        Self {
            spec,
            index,
            shortcut,
            claimed: Vec::new(),
            apply_pressed: false,
            instance,
            last: None,
            pressed: false,
            held: None,
            drag_cancelled: false,
            marks: Vec::new(),
            camera: None,
            stroke_for_tool: false,
            marks_asked: None,
            answers: VecDeque::new(),
            options: Ok(Vec::new()),
            asking_options: Asking::default(),
            pick: None,
            picked: None,
            next_pick: None,
            gizmo: None,
            images: Images::default(),
        }
    }

    /// `f` of what the plugin's calls have set of it so far.
    fn look<R>(&self, f: impl FnOnce(&ToolLook) -> R) -> R {
        self.instance.with_tool_look(self.index, f)
    }

    /// Whether it selects, with the shared selection options.
    fn selects(&self) -> bool {
        self.look(|look| look.selects)
    }

    /// The label it takes `command` with, if it takes it now.
    fn takes(&self, command: Command) -> Option<String> {
        self.look(|look| look.takes.get(&command).cloned())
    }

    /// Its gizmo is being dragged: the pointer is the gizmo's.
    fn gizmo_dragged(&self) -> bool {
        self.gizmo.as_ref().is_some_and(Shown::dragged)
    }

    /// What the pointer did since it was last sent, if anything worth
    /// sending, and where it is.
    fn pointer_event(&mut self, ctx: &ToolContext<'_>) -> Option<(InputKind, [f32; 2])> {
        let (latest, pressed, down, modifiers) = ctx.ui().input(|i| {
            let p = &i.pointer;
            (
                p.latest_pos(),
                p.primary_pressed(),
                p.primary_down(),
                i.modifiers,
            )
        });
        let hover = ctx.response().hover_pos();
        let moved = |at: [f32; 2]| self.last != Some((at, modifiers));
        let (kind, at) = if self.pressed {
            // Followed outside the viewport too, until it's let go, and let
            // go where it last was if it's gone.
            let at = latest.or(hover).map(|p| ctx.to_viewport_px(p));
            let at = at.or(self.last.map(|(at, _)| at))?;
            match (down, moved(at)) {
                (false, _) => (InputKind::Release, at),
                (true, true) => (InputKind::Drag, at),
                (true, false) => return None,
            }
        } else if let (true, Some(pos)) = (ctx.can_edit(), hover) {
            let at = ctx.to_viewport_px(pos);
            match (pressed && !modifiers.alt, moved(at)) {
                (true, _) => (InputKind::Press, at),
                (false, true) => (InputKind::Hover, at),
                (false, false) => return None,
            }
        } else {
            let (at, _) = self.last.take()?;
            return Some((InputKind::Leave, at));
        };
        self.last = Some((at, modifiers));
        self.pressed = matches!(kind, InputKind::Press | InputKind::Drag);
        Some((kind, at))
    }

    /// The input event `kind` at `position` with `modifiers` held.
    fn input_event(
        ctx: &ToolContext<'_>,
        kind: InputKind,
        position: Option<[f32; 2]>,
        modifiers: egui::Modifiers,
    ) -> InputEvent {
        InputEvent {
            kind,
            position: position.map(|[x, y]| (x, y)),
            key: None,
            repeat: false,
            shift: modifiers.shift,
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            command: modifiers.command,
            mode: ctx.selection().mode_with(modifiers),
            camera: camera(ctx),
        }
    }

    /// Asks the plugin what to do about `kind` at `at`, and does it.
    fn send(&mut self, ctx: &mut ToolContext<'_>, kind: InputKind, at: [f32; 2]) {
        let modifiers = self.last.map_or_else(Default::default, |(_, m)| m);
        let input = Self::input_event(ctx, kind, Some(at), modifiers);
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_input(&self.spec.id, input, dragged);
        self.take_answers(ctx, answer);
    }

    /// Asks the plugin what to do about `key`, and does it.
    fn send_key(&mut self, ctx: &mut ToolContext<'_>, key: Claimed) {
        let position = ctx.response().hover_pos().map(|p| ctx.to_viewport_px(p));
        let kind = match key.pressed {
            true => InputKind::KeyDown,
            false => InputKind::KeyUp,
        };
        let input = InputEvent {
            key: Some(key.name.into()),
            repeat: key.repeat,
            ..Self::input_event(ctx, kind, position, key.modifiers)
        };
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_input(&self.spec.id, input, dragged);
        self.take_answers(ctx, answer);
    }

    /// Sends command `command` the tool takes, with the document as the
    /// frame leaves it; its answer is done with the others.
    fn send_command(&mut self, command: Command) {
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_command(&self.spec, command, self.camera.clone(), dragged);
        self.answers.push_back(answer);
    }

    /// Tells the plugin what the GPU found at the pixel it asked about,
    /// and does what it answers.
    fn send_pick(&mut self, ctx: &mut ToolContext<'_>, request: PickRequest, point: Option<Vec3>) {
        let dragged = self.gizmo_dragged();
        let answer =
            (self.instance).ask_picked(&self.spec.id, (request, point), Some(camera(ctx)), dragged);
        self.take_answers(ctx, answer);
    }

    /// Feeds the pointer to the gizmo, if one is shown, and tells the
    /// plugin where a drag took it.
    fn update_gizmo(&mut self, ctx: &mut ToolContext<'_>) {
        // `as_mut` lends the gizmo in the `Option` (an `Option<&mut
        // Shown>`) rather than moving it out.
        let Some(Moved { transform, done }) = self.gizmo.as_mut().and_then(|g| g.update(ctx))
        else {
            return;
        };
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_gizmo_moved(
            &self.spec.id,
            (transform, done),
            Some(camera(ctx)),
            dragged,
        );
        self.take_answers(ctx, answer);
    }

    /// Queues `asked` (an answer to come) after those before it, and does
    /// those that have come, in order.
    fn take_answers(&mut self, ctx: &mut ToolContext<'_>, asked: Pending<ToolAnswer>) {
        self.answers.push_back(asked);
        self.do_answers(ctx);
    }

    /// Does the answers that have come, oldest first, up to the first
    /// still to come.
    fn do_answers(&mut self, ctx: &mut ToolContext<'_>) {
        while let Some(answer) = self.answers.front().and_then(Pending::try_take) {
            self.answers.pop_front();
            self.respond(ctx, answer);
        }
    }

    /// Asks the plugin for its marks once it's picked, again once the
    /// document or the plugin changed (what it shows may change with an
    /// `answered` or an undo, which aren't its calls), and when it asks
    /// (`redraw`). The answer queues with those to its calls.
    fn ask_marks(&mut self, ctx: &ToolContext<'_>) {
        let key = (host::revision(ctx.document()), self.instance.changes.get());
        if self.marks_asked == Some(key) {
            return;
        }
        self.marks_asked = Some(key);
        let marks = (self.instance).ask_marks(&self.spec.id, camera(ctx), ctx.document());
        self.answers.push_back(marks);
    }

    /// Hands a pick the GPU has answered to the plugin, then starts the
    /// one waiting, if any.
    fn poll_picks(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some((request, point)) = self.picked.take() {
            self.send_pick(ctx, request, point);
        }
        if self.pick.is_none()
            && let Some(request) = self.next_pick.take()
        {
            let id = RequestId::new();
            ctx.ask(id, gw_plugin_api::Request::Pick { at: request.at });
            self.pick = Some((id, request));
        }
        if self.pick.is_some() {
            // Its answer is read at a later frame, which mustn't wait for
            // the pointer to move.
            ctx.ui().ctx().request_repaint();
        }
    }

    /// Does what the plugin answered to one of its calls: its edits,
    /// actions, job and stroke, and keeps its marks. An answer that failed
    /// the checks was dropped whole.
    fn respond(&mut self, ctx: &mut ToolContext<'_>, answer: ToolAnswer) {
        let ToolReply {
            marks,
            asked,
            mut reply,
        } = match answer {
            Ok(answer) => answer,
            Err(e) => {
                self.marks.clear();
                ctx.say(format!("{}: {e}", self.spec.name));
                return;
            }
        };
        if let Some(request) = asked.pick {
            // Replaces one still waiting: the tool wants the newer.
            self.next_pick = Some(request);
        }
        match asked.gizmo {
            Some(Request::Show(spec)) => match &mut self.gizmo {
                Some(shown) => shown.show(spec),
                None => self.gizmo = Some(Shown::new(spec)),
            },
            Some(Request::Hide) => self.gizmo = None,
            None => {}
        }
        if asked.redraw {
            self.marks_asked = None;
        }
        if let Some(marks) = marks {
            self.marks = marks;
        }
        if !reply.is_for(ctx.document()) {
            // Made on a document since closed: its edits and stroke would
            // land in another scene.
            return;
        }
        // Its GPU work is asked for by the frame hook, which hears the
        // answers whether or not the tool is still active.
        (self.instance).keep_asks(&self.spec.name, &mut reply);
        self.instance.finish(reply, ctx);
        if let Some(mut stroke) = asked.stroke {
            // The step that begins a stroke decides for all of it whether
            // its hits are the tool's.
            match stroke.begin {
                true => self.stroke_for_tool = stroke.for_tool,
                false => stroke.for_tool = self.stroke_for_tool,
            }
            let settings = if self.selects() {
                *ctx.selection()
            } else {
                SelectionSettings::default()
            };
            ctx.select(step(stroke, &settings, asked.preview));
        }
    }

    /// Draws the marks of its last `marks`.
    fn draw_marks(&self, ctx: &ToolContext<'_>) {
        let at = (&ctx.view(), ctx.response().rect);
        draw_marks(&self.marks, ctx.painter(), ctx.scene(), at);
    }
}

impl Tool for WasmTool {
    fn name(&self) -> &str {
        &self.spec.name
    }

    fn shortcut(&self) -> Option<egui::Key> {
        self.shortcut
    }

    fn icon(&self) -> &str {
        self.spec.icon
    }

    fn role(&self) -> Role {
        self.spec.role
    }

    fn hint(&self) -> Option<String> {
        match self.instance.broken() {
            Some(why) => Some(format!("The plugin stopped ({why})")),
            None => self.look(|look| look.hint.clone()),
        }
    }

    fn shared_options(&self) -> SharedOptions {
        if self.selects() {
            SharedOptions::SELECTION
        } else {
            SharedOptions::NONE
        }
    }

    fn receive_hits(&mut self, hits: &[u32], _faces: &FaceHits, doc: &Document) -> Option<Named> {
        let indices = indices(hits, doc.states().len());
        // Its edit is made by the plugin's frame hook, later in the frame.
        let (name, id) = (&self.spec.name, &self.spec.id);
        self.instance.ask_hits(name, id, indices);
        None
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if self.instance.broken().is_some() {
            return;
        }
        if let Some(label) = self.takes(Command::Apply)
            && (ui.button(label).clicked() || std::mem::take(&mut self.apply_pressed))
        {
            self.send_command(Command::Apply);
        }
        let changes = (self.instance.changes.get(), host::revision(ctx.document()));
        let ask = || self.instance.ask_options(&self.spec.id);
        self.asking_options.ask_for(changes, ask);
        if let Some(answer) = self.asking_options.answer() {
            self.options = answer.map_err(|e| e.to_string());
            match &mut self.options {
                Ok(widgets) => self.images.update(ui.ctx(), &self.spec.name, widgets),
                Err(_) => self.images = Images::default(),
            }
        }
        let mut events = Vec::new();
        match &mut self.options {
            Ok(widgets) => draw(ui, widgets, &self.images, &mut events),
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        for event in events {
            let dragged = self.gizmo_dragged();
            let answer =
                (self.instance).ask_set_option(&self.spec.id, event, self.camera.clone(), dragged);
            self.answers.push_back(answer);
        }
    }

    fn save_settings(&self) -> Option<String> {
        let saved = self
            .instance
            .saved_settings(&Owner::Tool(self.spec.id.clone()))?;
        kept_settings(saved, &self.spec.name)
    }

    /// The keys it asked for, all claimed, with what they do; and the
    /// commands it takes in place of the app, with their labels.
    fn keys(&self) -> Vec<ToolKey> {
        let mut keys: Vec<ToolKey> = self
            .spec
            .keys
            .iter()
            .map(|(key, _, does)| ToolKey::new(*key, does.as_str()).claimed())
            .collect();
        let takes = self.look(|look| look.takes.clone());
        for (command, label) in takes {
            keys.push(match command {
                Command::Undo => ToolKey::undo(label),
                Command::Redo => ToolKey::shortcut(
                    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y),
                    label,
                ),
                Command::Cancel => ToolKey::new(egui::Key::Escape, label),
                Command::Apply => ToolKey::new(egui::Key::Enter, label).claimed(),
            });
        }
        keys
    }

    /// Takes the events of the keys it asked for (and Enter while it takes
    /// "apply") out of egui's input, before the app's shortcuts see them,
    /// but not those with Ctrl (or Cmd) held: the app's combos stay the
    /// app's.
    fn claim_keys(&mut self, ctx: &egui::Context) {
        // Last frame's are stale if `update` wasn't called.
        self.claimed.clear();
        self.apply_pressed = false;
        if self.instance.broken().is_some() {
            return;
        }
        let applies = self.takes(Command::Apply).is_some();
        if self.spec.keys.is_empty() && !applies {
            return;
        }
        ctx.input_mut(|i| {
            // `retain` keeps the events the closure returns true for. The
            // closure reads `self.spec` and pushes to `self.claimed`: two
            // fields, which a closure borrows one by one, so reading one
            // while changing the other is fine.
            i.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                let ctrl = modifiers.ctrl || modifiers.command || modifiers.mac_cmd;
                if ctrl {
                    return true;
                }
                if applies && *key == egui::Key::Enter {
                    self.apply_pressed |= *pressed && !*repeat;
                    return false;
                }
                match self.spec.keys.iter().find(|(k, ..)| k == key) {
                    Some(&(_, name, _)) => {
                        self.claimed.push(Claimed {
                            name,
                            pressed: *pressed,
                            repeat: *repeat,
                            modifiers: *modifiers,
                        });
                        false
                    }
                    None => true,
                }
            });
        });
    }

    fn load_settings(&mut self, saved: &str) {
        // Counts as a change, so the options shown are asked for again. A
        // trap is logged, and switches the plugin off.
        self.instance.load_tool_settings(&self.spec.id, saved);
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        self.camera = Some(camera(ctx));
        self.drag_cancelled = false;
        // Those that came since the last frame, before what's sent now.
        self.do_answers(ctx);
        // Taken by `claim_keys` this frame; dropped while edits can't be
        // made, as the pointer is.
        let claimed = std::mem::take(&mut self.claimed);
        if self.instance.broken().is_some() {
            return;
        }
        if ctx.can_edit() {
            for key in claimed {
                self.send_key(ctx, key);
            }
        }
        // Before the pointer: a press on one of its handles is the
        // gizmo's, and the tool hears nothing of it until it's let go, as
        // the app's gizmo tools pick nothing then.
        self.update_gizmo(ctx);
        if !self.gizmo_dragged()
            && let Some((kind, at)) = self.pointer_event(ctx)
        {
            if matches!(kind, InputKind::Hover | InputKind::Drag) && !self.answers.is_empty() {
                // Sent once the plugin has answered, unless a newer move
                // replaces it, or a press, release or leave makes it moot.
                self.held = Some((kind, at));
            } else {
                self.held = None;
                self.send(ctx, kind, at);
            }
        } else if self.answers.is_empty()
            && let Some((kind, at)) = self.held.take()
        {
            self.send(ctx, kind, at);
        }
        self.ask_marks(ctx);
        // After the pointer, so a pick it asked for starts this frame.
        self.poll_picks(ctx);
        self.draw_marks(ctx);
        if let Some(gizmo) = &mut self.gizmo {
            gizmo.draw(ctx);
        }
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        if let (Some((asked, request)), Some(point)) = (self.pick, answer.pick())
            && asked == id
        {
            self.pick = None;
            self.picked = Some((request, point));
        }
    }

    /// While it takes "cancel": sends it once, for the drag Escape dropped,
    /// and keeps drawing its marks; otherwise deactivates, as the app's
    /// tools do.
    fn cancel_drag(&mut self, ctx: &mut ToolContext<'_>) {
        if self.takes(Command::Cancel).is_none() {
            self.deactivate();
            return;
        }
        if !self.drag_cancelled {
            self.drag_cancelled = true;
            // The press is over for the tool: no release follows it.
            self.pressed = false;
            self.last = None;
            self.held = None;
            self.send_command(Command::Cancel);
        }
        self.do_answers(ctx);
        self.draw_marks(ctx);
    }

    fn cancel(&mut self) -> bool {
        self.queue_command(Command::Cancel)
    }

    fn undo(&mut self) -> bool {
        self.queue_command(Command::Undo)
    }

    fn redo(&mut self) -> bool {
        self.queue_command(Command::Redo)
    }

    fn deactivate(&mut self) {
        self.claimed.clear();
        self.apply_pressed = false;
        self.last = None;
        self.pressed = false;
        self.held = None;
        self.drag_cancelled = false;
        self.marks.clear();
        self.marks_asked = None;
        // A drag under way ends without `done`: the tool drops what's half
        // done when deactivated.
        self.gizmo = None;
        // The app drops the answer to a pick still to come, as the tool is
        // no longer active.
        self.pick = None;
        self.picked = None;
        self.next_pick = None;
        // The plugin's answers still to come are made by its frame hook:
        // their edits only, as the rest is the active tool's.
        let answers = self.answers.drain(..);
        self.instance.leave_answers(&self.spec.name, answers);
        self.instance.deactivate(&self.spec);
    }
}

impl WasmTool {
    /// Sends `command` if the tool takes it now, with the document as the
    /// frame leaves it; says whether it does. Its answer is done in the
    /// tool's next `update`.
    fn queue_command(&mut self, command: Command) -> bool {
        if self.takes(command).is_none() || self.instance.broken().is_some() {
            return false;
        }
        self.send_command(command);
        true
    }
}

/// The glyph of Phosphor icon `name` ("arrows-out" is `ARROWS_OUT`), if
/// the app has it.
pub(crate) fn icon_named(name: &str) -> Option<&'static str> {
    let wanted = name.to_uppercase().replace('-', "_");
    icons::ICONS
        .iter()
        .find(|(n, _)| *n == wanted)
        .map(|&(_, glyph)| glyph)
}

/// The key named `name` in the WIT file (in any case), and its name there;
/// `None` for one a tool can't have.
pub(crate) fn tool_key(name: &str) -> Option<(egui::Key, &'static str)> {
    let name = name.to_ascii_lowercase();
    KEYS.iter()
        .find(|(n, _)| *n == name)
        .map(|&(name, key)| (key, name))
}

/// How the viewport sees the scene, as the plugin is told it.
fn camera(ctx: &ToolContext<'_>) -> Camera {
    camera_of(
        ctx.view(),
        ctx.response().rect,
        ctx.ui().ctx().pixels_per_point(),
    )
}

/// The key of a shortcut `letter`, A to Z.
pub(crate) fn letter_key(letter: &str) -> Option<egui::Key> {
    let mut chars = letter.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => {
            egui::Key::from_name(&c.to_ascii_uppercase().to_string())
        }
        _ => None,
    }
}

/// The splats set in `hits` (bit `i % 32` of word `i / 32`), below `n`.
fn indices(hits: &[u32], n: usize) -> Vec<u32> {
    let mut indices = Vec::new();
    for (w, &word) in hits.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let i = w * 32 + bits.trailing_zeros() as usize;
            if i < n {
                indices.push(i as u32);
            }
            // Clears the lowest bit set.
            bits &= bits - 1;
        }
    }
    indices
}

/// The selection step `stroke` asks for, with the shared `settings`'
/// "whole Gaussian" and depth limit, and its hits shown painted as
/// `preview` says (a tool's stroke's; the app takes it from the step that
/// begins one).
fn step(
    stroke: StrokeRequest,
    settings: &SelectionSettings,
    preview: Option<PaintPreview>,
) -> SelectionStep {
    let px = |(x, y): (f32, f32)| [x, y];
    let shape = match stroke.shape {
        ScreenShape::Rect((a, b)) => SelectionShape::Rect {
            min: [a.0.min(b.0), a.1.min(b.1)],
            max: [a.0.max(b.0), a.1.max(b.1)],
        },
        ScreenShape::Lasso(points) => {
            SelectionShape::Lasso(points.into_iter().map(px).collect::<Arc<[_]>>())
        }
        ScreenShape::Capsule((a, b, radius)) => SelectionShape::Capsule {
            a: px(a),
            b: px(b),
            radius,
        },
        ScreenShape::Click(at) => SelectionShape::Click {
            at: px(at),
            behind: 0,
        },
    };
    let purpose = match stroke.for_tool {
        false => StrokeUse::Select,
        true => StrokeUse::Tool {
            preview,
            faces: false,
        },
    };
    SelectionStep {
        mode: stroke.mode,
        whole_gaussian: settings.whole_gaussian,
        depth: match purpose {
            StrokeUse::Select => settings.depth,
            _ => DepthLimit::Off,
        },
        begin: stroke.begin,
        finish: stroke.finish,
        purpose,
        ..SelectionStep::new(shape)
    }
}

/// Whether `shape` can be used: its numbers finite, a lasso not too long.
fn check_shape(shape: &ScreenShape) -> Result<(), String> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let pixel = |(x, y): (f32, f32)| finite(&[x, y]);
    let ok = match shape {
        ScreenShape::Rect((a, b)) => pixel(*a) && pixel(*b),
        ScreenShape::Lasso(points) => {
            if points.len() > MAX_POINTS {
                return Err(format!("a lasso of more than {MAX_POINTS} points"));
            }
            points.iter().all(|p| pixel(*p))
        }
        ScreenShape::Capsule((a, b, r)) => pixel(*a) && pixel(*b) && *r >= 0.0 && r.is_finite(),
        ScreenShape::Click(at) => pixel(*at),
    };
    match ok {
        true => Ok(()),
        false => Err("a stroke with a position that isn't a number".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_become_indices_below_the_end() {
        // Splats 0, 31, 32 and 70; 70 is past the end of 64 splats.
        let hits = [1 | 1 << 31, 1, 1 << 6];
        assert_eq!(indices(&hits, 64), [0, 31, 32]);
        assert_eq!(indices(&hits, 71), [0, 31, 32, 70]);
    }

    #[test]
    fn icons_and_shortcuts_are_looked_up_by_name() {
        assert_eq!(icon_named("eraser"), Some(icons::ERASER));
        assert_eq!(icon_named("arrows-out"), Some(icons::ARROWS_OUT));
        assert_eq!(icon_named("no such icon"), None);
        assert_eq!(letter_key("x"), Some(egui::Key::X));
        assert_eq!(letter_key("X"), Some(egui::Key::X));
        assert_eq!(letter_key("XY"), None);
        assert_eq!(letter_key("1"), None);
        assert_eq!(letter_key(""), None);
    }

    #[test]
    fn the_icons_and_keys_are_names_txt_s() {
        use std::collections::BTreeSet;
        let icons: BTreeSet<String> = icons::ICONS
            .iter()
            .map(|(name, _)| name.to_lowercase().replace('_', "-"))
            .collect();
        let listed: BTreeSet<String> = crate::names::set("icon")
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(icons, listed);
        let keys: BTreeSet<&str> = KEYS.iter().map(|(name, _)| *name).collect();
        assert_eq!(keys, crate::names::set("key"));
    }

    #[test]
    fn tool_keys_are_looked_up_by_their_wit_names() {
        assert_eq!(tool_key("enter"), Some((egui::Key::Enter, "enter")));
        assert_eq!(tool_key("Page-Up"), Some((egui::Key::PageUp, "page-up")));
        assert_eq!(tool_key("]"), Some((egui::Key::CloseBracket, "]")));
        // egui's names aren't the WIT file's.
        assert_eq!(tool_key("PageUp"), None);
        // The app's.
        for kept in ["escape", "tab", "d", "f1"] {
            assert_eq!(tool_key(kept), None, "{kept}");
        }
    }
}
