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

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::faces::FaceHits;
use gw_plugin_api::gw_core::paint::{Paint, PaintMode, PaintPreview};
use gw_plugin_api::gw_core::{DepthLimit, Document, Named, SelectionShape};
use gw_plugin_api::{
    Answer, EditorContext, RequestId, Role, SelectionSettings, SelectionStep, SharedOptions,
    StrokeUse, Tool, ToolContext, ToolKey, icons,
};

use crate::answer::{Asking, Pending, Reply};
use crate::bindings::exports::gausswerk::plugin::tools::{
    Camera, KeyEvent, Mark, Modifiers, Pointer, PointerKind, Response, ScreenShape,
    Stroke as PluginStroke, SurfacePick, ToolInfo,
};
use crate::bindings::exports::gausswerk::plugin::{roles, tools};
use crate::bindings::gausswerk::plugin::tool_control::{self, Gizmo, HitPaint};
use crate::engine::Store;
use crate::gizmo::{self, Moved, Request, Shown};
use crate::host::{self, State};
use crate::panel::{MAX_SHAPES, color32, kept_settings, line_ok, marker_ok, point};
use crate::widget::{Images, draw};
use crate::{CallError, Instance, Owner, Widget, check, engine};

/// The most points a lasso, or all of a response's paths together, may
/// have.
pub(crate) const MAX_POINTS: usize = 10_000;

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

/// What a tool asked for with `tool-control` during one call.
#[derive(Default)]
pub(crate) struct Asked {
    pub pick: Option<PickRequest>,
    pub preview: Option<PaintPreview>,
    pub gizmo: Option<Request>,
}

/// What a tool's call gave: what only the tool can do while it's active
/// (its marks, the next step of its stroke, the pick, preview and gizmo it
/// asked for), and what it asked of the document (`reply`), which is done
/// even if it isn't active any more.
pub(crate) struct ToolReply {
    /// None keeps those drawn (`tool-marks` asked for none).
    pub marks: Option<Vec<Mark>>,
    pub stroke: Option<PluginStroke>,
    pub asked: Asked,
    pub reply: Reply,
}

/// A tool's call's answer, checked, or why it can't be used.
pub(crate) type ToolAnswer = Result<ToolReply, String>;

/// A store's part in tools' requests.
#[derive(Default)]
pub(crate) struct ToolState {
    /// The active tool's gizmo is being dragged: it can't be shown again
    /// or hidden until it's let go.
    pub gizmo_dragged: bool,
    /// A tool's call that may ask for picks, previews and gizmos is
    /// running.
    open: bool,
    asked: Asked,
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
}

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

    fn preview_hits(&mut self, paint: HitPaint) -> engine::Result<Result<(), String>> {
        let state = &mut self.tool;
        Ok(if !state.open {
            Err(NOT_NOW.into())
        } else {
            paint_preview(&paint).map(|preview| state.asked.preview = Some(preview))
        })
    }

    fn show_gizmo(&mut self, gizmo: Gizmo) -> engine::Result<Result<(), String>> {
        let state = &mut self.tool;
        Ok(match state.gizmo_refused() {
            Some(why) => Err(why.into()),
            None => gizmo::check(&gizmo).map(|spec| state.asked.gizmo = Some(Request::Show(spec))),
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
}

const NOT_NOW: &str = concat!(
    "picks, previews and gizmos can only be asked for during ",
    crate::tool_calls!()
);

/// Calls `f` (a tool's `input`, `key`, `picked` or `gizmo-moved`) with
/// picks, previews and gizmos allowed. They're kept in the store for
/// [`take`], unless the call fails.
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

/// How the app's renderer shows hits painted as `paint` says; an error for
/// numbers that aren't. Those out of range are brought into it.
fn paint_preview(paint: &HitPaint) -> Result<PaintPreview, String> {
    let color = paint.color.map(|(r, g, b)| [r, g, b]);
    let numbers = [paint.strength, paint.flatten, paint.opacity.unwrap_or(0.0)];
    // `Option::iter` yields the color if there is one, and `flatten` its
    // three numbers.
    let mut values = numbers.iter().chain(color.iter().flatten());
    if !values.all(|v| v.is_finite()) {
        return Err("a paint with a number that isn't one".into());
    }
    let unit = |v: f32| v.clamp(0.0, 1.0);
    // The WIT's paint has no falloff: hits are drawn at full weight.
    Ok(PaintPreview {
        only_selected: paint.only_selected,
        ..PaintPreview::new(Paint {
            recolor: color.is_some(),
            color: Vec3::from_array(color.unwrap_or_default().map(unit)),
            mode: if paint.tint {
                PaintMode::Tint
            } else {
                PaintMode::Paint
            },
            strength: unit(paint.strength),
            flatten: unit(paint.flatten),
            set_opacity: paint.opacity.is_some(),
            opacity: unit(paint.opacity.unwrap_or(0.0)),
        })
    })
}

/// The app's role for one the plugin gives (`roles`).
pub(crate) fn role(role: roles::Role) -> Role {
    match role {
        roles::Role::Select => Role::Select,
        roles::Role::Transform => Role::Transform,
        roles::Role::CleanUp => Role::CleanUp,
        roles::Role::Color => Role::Color,
        roles::Role::Measure => Role::Measure,
        roles::Role::Create => Role::Create,
        roles::Role::More => Role::More,
    }
}

/// One of a component's tools.
pub(crate) struct WasmTool {
    info: ToolInfo,
    /// The one the plugin gives (`roles`), or else its group's.
    role: Role,
    icon: &'static str,
    shortcut: Option<egui::Key>,
    /// The keys it asked for, and their names.
    keys: Vec<(egui::Key, &'static str)>,
    /// Its key events this frame, taken from egui's input.
    claimed: Vec<Claimed>,
    instance: Rc<Instance>,
    /// Where the pointer was last sent, and with which keys; `None` while
    /// it's away (or `leave` was sent).
    last: Option<([f32; 2], egui::Modifiers)>,
    /// A press was sent, and its release not yet.
    pressed: bool,
    /// A move (hover or drag) held back while an answer is to come, the
    /// latest one: moves don't queue up behind a busy plugin.
    held: Option<(PointerKind, [f32; 2])>,
    /// What the tool draws, from its last response (or `tool-marks`).
    marks: Vec<Mark>,
    /// The document's revision and the plugin's changes when its marks
    /// were last asked for (`tool-marks`): none since it was picked.
    marks_asked: Option<(u64, u64)>,
    /// The answers to its calls still to be done, oldest first.
    answers: VecDeque<Pending<ToolAnswer>>,
    /// The options' widgets, or why they can't be shown.
    options: Result<Vec<Widget>, String>,
    /// `options`, asked for again after each of the plugin's
    /// [`Instance::changes`].
    asking_options: Asking<u64, Result<Vec<Widget>, CallError>>,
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
    /// `shortcut` is the tool's key, if no one else has it; `keys` those
    /// it hears while active ([`tool_key`]).
    pub(crate) fn new(
        info: ToolInfo,
        role: Option<Role>,
        shortcut: Option<egui::Key>,
        keys: Vec<(egui::Key, &'static str)>,
        instance: Rc<Instance>,
    ) -> Self {
        Self {
            role: role.unwrap_or(match info.group {
                tools::ToolGroup::Select => Role::Select,
                tools::ToolGroup::Transform | tools::ToolGroup::Deform => Role::Transform,
                tools::ToolGroup::Paint => Role::Color,
                tools::ToolGroup::Other => Role::More,
            }),
            icon: icon(info.icon.as_deref()),
            info,
            shortcut,
            keys,
            claimed: Vec::new(),
            instance,
            last: None,
            pressed: false,
            held: None,
            marks: Vec::new(),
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

    /// Its gizmo is being dragged: the pointer is the gizmo's.
    fn gizmo_dragged(&self) -> bool {
        self.gizmo.as_ref().is_some_and(Shown::dragged)
    }

    /// What the pointer did since it was last sent, if anything worth
    /// sending, and where it is.
    fn pointer_event(&mut self, ctx: &ToolContext<'_>) -> Option<(PointerKind, [f32; 2])> {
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
                (false, _) => (PointerKind::Release, at),
                (true, true) => (PointerKind::Drag, at),
                (true, false) => return None,
            }
        } else if let (true, Some(pos)) = (ctx.can_edit(), hover) {
            let at = ctx.to_viewport_px(pos);
            match (pressed && !modifiers.alt, moved(at)) {
                (true, _) => (PointerKind::Press, at),
                (false, true) => (PointerKind::Hover, at),
                (false, false) => return None,
            }
        } else {
            let (at, _) = self.last.take()?;
            return Some((PointerKind::Leave, at));
        };
        self.last = Some((at, modifiers));
        self.pressed = matches!(kind, PointerKind::Press | PointerKind::Drag);
        Some((kind, at))
    }

    /// Asks the plugin what to do about `kind` at `at`, and does it.
    fn send(&mut self, ctx: &mut ToolContext<'_>, kind: PointerKind, at: [f32; 2]) {
        let modifiers = self.last.map_or_else(Default::default, |(_, m)| m);
        let pointer = Pointer {
            kind,
            position: (at[0], at[1]),
            modifiers: plugin_modifiers(modifiers),
            mode: ctx.selection().mode_with(modifiers).into(),
            camera: camera(ctx),
        };
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_input(&self.info.id, pointer, dragged, ctx.document());
        self.take_answers(ctx, answer);
    }

    /// Asks the plugin what to do about `key`, and does it.
    fn send_key(&mut self, ctx: &mut ToolContext<'_>, key: Claimed) {
        let position = ctx.response().hover_pos().map(|p| {
            let [x, y] = ctx.to_viewport_px(p);
            (x, y)
        });
        let event = KeyEvent {
            key: key.name.into(),
            pressed: key.pressed,
            repeat: key.repeat,
            modifiers: plugin_modifiers(key.modifiers),
            mode: ctx.selection().mode_with(key.modifiers).into(),
            position,
            camera: camera(ctx),
        };
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_key(&self.info.id, event, dragged, ctx.document());
        self.take_answers(ctx, answer);
    }

    /// Tells the plugin what the GPU found at the pixel it asked about,
    /// and does what it answers.
    fn send_pick(&mut self, ctx: &mut ToolContext<'_>, request: PickRequest, point: Option<Vec3>) {
        let pick = SurfacePick {
            tag: request.tag,
            at: (request.at[0], request.at[1]),
            point: point.map(|p| (p.x, p.y, p.z)),
        };
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_picked(&self.info.id, pick, dragged, ctx.document());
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
        let transform = gizmo::plugin_transform(&transform);
        let dragged = self.gizmo_dragged();
        let answer = (self.instance).ask_gizmo_moved(
            &self.info.id,
            transform,
            done,
            dragged,
            ctx.document(),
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

    /// Asks the plugin for its marks (`tool-marks`) once it's picked, and
    /// again once the document or the plugin changed: what it shows may
    /// change with an `answered` or an undo, which aren't its calls. The
    /// answer queues with those to its calls, so the marks of a response
    /// asked for before it are replaced by these, not the other way round.
    fn ask_marks(&mut self, ctx: &ToolContext<'_>) {
        if !self.instance.redraws_marks {
            return;
        }
        let key = (host::revision(ctx.document()), self.instance.changes.get());
        if self.marks_asked == Some(key) {
            return;
        }
        self.marks_asked = Some(key);
        let marks = (self.instance).ask_marks(&self.info.id, camera(ctx), ctx.document());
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

    /// Does what the plugin answered to a pointer event, a key, a pick or
    /// a gizmo's drag: its edits, actions, job and stroke, and keeps its
    /// marks. An answer that failed the checks was dropped whole.
    fn respond(&mut self, ctx: &mut ToolContext<'_>, answer: ToolAnswer) {
        let ToolReply {
            marks,
            stroke,
            asked,
            mut reply,
        } = match answer {
            Ok(answer) => answer,
            Err(e) => {
                self.marks.clear();
                ctx.say(format!("{}: {e}", self.info.name));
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
        (self.instance).keep_asks(&self.info.name, &mut reply);
        self.instance.finish(reply, ctx);
        if let Some(stroke) = stroke {
            let settings = if self.info.selects {
                *ctx.selection()
            } else {
                SelectionSettings::default()
            };
            ctx.select(step(stroke, &settings, asked.preview));
        }
    }

    /// Draws the marks of the last response.
    fn draw_marks(&self, ctx: &ToolContext<'_>) {
        let ppp = ctx.ui().ctx().pixels_per_point();
        let origin = ctx.response().rect.min;
        let pos = |(x, y): (f32, f32)| origin + egui::vec2(x, y) / ppp;
        let painter = ctx.painter();
        for mark in &self.marks {
            match mark {
                Mark::Path(path) => {
                    let points: Vec<Pos2> = path.points.iter().copied().map(pos).collect();
                    let stroke = Stroke::new(path.line_width, color32(path.color));
                    match (path.closed, path.fill) {
                        (true, fill) => painter.add(egui::Shape::convex_polygon(
                            points,
                            fill.map_or(Color32::TRANSPARENT, color32),
                            stroke,
                        )),
                        (false, _) => painter.add(egui::Shape::line(points, stroke)),
                    };
                }
                Mark::Circle(circle) => {
                    let (center, radius) = (pos(circle.center), circle.radius / ppp);
                    if let Some(fill) = circle.fill {
                        painter.circle_filled(center, radius, color32(fill));
                    }
                    let stroke = Stroke::new(circle.line_width, color32(circle.color));
                    painter.circle_stroke(center, radius, stroke);
                }
                Mark::Text((at, text, color)) => {
                    painter.text(
                        pos(*at),
                        egui::Align2::LEFT_TOP,
                        text,
                        egui::FontId::proportional(13.0),
                        color32(*color),
                    );
                }
                Mark::SceneLine(line) => {
                    let stroke = (line.width, color32(line.color));
                    ctx.scene().line(point(line.a), point(line.b), stroke);
                }
                Mark::SceneMarker(marker) => {
                    let center = point(marker.center);
                    ctx.scene()
                        .marker(center, marker.radius, color32(marker.color));
                }
            }
        }
    }
}

impl Tool for WasmTool {
    fn name(&self) -> &str {
        &self.info.name
    }

    fn shortcut(&self) -> Option<egui::Key> {
        self.shortcut
    }

    fn icon(&self) -> &str {
        self.icon
    }

    fn role(&self) -> Role {
        self.role
    }

    fn hint(&self) -> Option<String> {
        match self.instance.broken() {
            Some(why) => Some(format!("The plugin stopped ({why})")),
            None => self.info.hint.clone(),
        }
    }

    fn shared_options(&self) -> SharedOptions {
        if self.info.selects {
            SharedOptions::SELECTION
        } else {
            SharedOptions::NONE
        }
    }

    fn receive_hits(&mut self, hits: &[u32], _faces: &FaceHits, doc: &Document) -> Option<Named> {
        let indices = indices(hits, doc.states().len());
        // Its edit is made by the plugin's frame hook, later in the frame.
        let (name, id) = (&self.info.name, &self.info.id);
        self.instance.ask_hits(name, id, indices, doc);
        None
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        if self.instance.broken().is_some() {
            return;
        }
        let changes = self.instance.changes.get();
        let ask = || self.instance.ask_options(&self.info.id);
        self.asking_options.ask_for(changes, ask);
        if let Some(answer) = self.asking_options.answer() {
            self.options = match answer {
                Ok(widgets) => check(&widgets).map(|()| widgets),
                Err(e) => Err(e.to_string()),
            };
            match &mut self.options {
                Ok(widgets) => self.images.update(ui.ctx(), &self.info.name, widgets),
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
        for event in &events {
            // A trap is logged, and switches the plugin off.
            self.instance.set_option(&self.info.id, event);
        }
    }

    fn save_settings(&self) -> Option<String> {
        let saved = self
            .instance
            .saved_settings(&Owner::Tool(self.info.id.clone()))?;
        kept_settings(saved, &self.info.name)
    }

    /// The keys it asked for, all claimed. The WIT gives them no
    /// descriptions, so they show in the Controls window only.
    fn keys(&self) -> Vec<ToolKey> {
        self.keys
            .iter()
            .map(|&(key, _)| ToolKey::new(key, "").claimed())
            .collect()
    }

    /// Takes the events of the keys it asked for out of egui's input,
    /// before the app's shortcuts see them, but not those with Ctrl (or
    /// Cmd) held: the app's combos stay the app's.
    fn claim_keys(&mut self, ctx: &egui::Context) {
        // Last frame's are stale if `update` wasn't called.
        self.claimed.clear();
        if self.keys.is_empty() || self.instance.broken().is_some() {
            return;
        }
        ctx.input_mut(|i| {
            // `retain` keeps the events the closure returns true for. The
            // closure reads `self.keys` and pushes to `self.claimed`: two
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
                match self.keys.iter().find(|(k, _)| k == key) {
                    Some(&(_, name)) if !ctrl => {
                        self.claimed.push(Claimed {
                            name,
                            pressed: *pressed,
                            repeat: *repeat,
                            modifiers: *modifiers,
                        });
                        false
                    }
                    _ => true,
                }
            });
        });
    }

    fn load_settings(&mut self, saved: &str) {
        // Counts as a change, so the options shown are asked for again. A
        // trap is logged, and switches the plugin off.
        self.instance.load_tool_settings(&self.info.id, saved);
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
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
            if matches!(kind, PointerKind::Hover | PointerKind::Drag) && !self.answers.is_empty() {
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

    fn deactivate(&mut self) {
        self.claimed.clear();
        self.last = None;
        self.pressed = false;
        self.held = None;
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
        self.instance.leave_answers(&self.info.name, answers);
        self.instance.deactivate(&self.info.id);
    }
}

/// The glyph of Phosphor icon `name` ("arrows-out" is `ARROWS_OUT`); a
/// puzzle piece for none, or one that isn't there.
pub(crate) fn icon(name: Option<&str>) -> &'static str {
    let wanted = name.map(|n| n.to_uppercase().replace('-', "_"));
    icons::ICONS
        .iter()
        .find(|(n, _)| Some(*n) == wanted.as_deref())
        .map_or(icons::PUZZLE_PIECE, |&(_, glyph)| glyph)
}

/// The key named `name` in the WIT file (in any case), and its name there;
/// `None` for one a tool can't have.
pub(crate) fn tool_key(name: &str) -> Option<(egui::Key, &'static str)> {
    let name = name.to_ascii_lowercase();
    KEYS.iter()
        .find(|(n, _)| *n == name)
        .map(|&(name, key)| (key, name))
}

/// The keys held, as the plugin is told them.
fn plugin_modifiers(modifiers: egui::Modifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.shift,
        ctrl: modifiers.command,
        alt: modifiers.alt,
    }
}

/// How the viewport sees the scene, as the plugin is told it.
fn camera(ctx: &ToolContext<'_>) -> Camera {
    let ppp = ctx.ui().ctx().pixels_per_point();
    let size = ctx.response().rect.size() * ppp;
    Camera {
        view: ctx.view().view.to_cols_array().to_vec(),
        proj: ctx.view().proj.to_cols_array().to_vec(),
        size: (size.x, size.y),
        pixels_per_point: ppp,
    }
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
/// `preview` says (a `tool` stroke's; the app takes it from the step that
/// begins one).
fn step(
    stroke: PluginStroke,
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
    let purpose = match stroke.purpose {
        tools::StrokeUse::Select => StrokeUse::Select,
        tools::StrokeUse::Tool => StrokeUse::Tool {
            preview,
            faces: false,
        },
    };
    SelectionStep {
        mode: stroke.mode.into(),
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

/// Whether `response` can be used: its stroke's numbers finite, its marks
/// not too many, numbers finite and sizes in range.
pub(crate) fn check_response(response: &Response) -> Result<(), String> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let pixel = |(x, y): (f32, f32)| finite(&[x, y]);
    if let Some(stroke) = &response.stroke {
        let ok = match &stroke.shape {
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
        if !ok {
            return Err("a stroke with a position that isn't a number".into());
        }
    }
    check_marks(&response.marks)
}

/// Whether `marks` can be drawn: not too many, numbers finite and sizes in
/// range.
pub(crate) fn check_marks(marks: &[Mark]) -> Result<(), String> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let pixel = |(x, y): (f32, f32)| finite(&[x, y]);
    if marks.len() > MAX_SHAPES {
        return Err(format!("more than {MAX_SHAPES} marks"));
    }
    let points: usize = marks
        .iter()
        .map(|m| match m {
            Mark::Path(path) => path.points.len(),
            _ => 0,
        })
        .sum();
    if points > MAX_POINTS {
        return Err(format!("paths of more than {MAX_POINTS} points"));
    }
    let width = |w: f32| (0.0..=100.0).contains(&w);
    let color = |(r, g, b, a): (f32, f32, f32, f32)| finite(&[r, g, b, a]);
    let ok = marks.iter().all(|mark| match mark {
        Mark::Path(p) => {
            p.points.iter().all(|q| pixel(*q))
                && width(p.line_width)
                && color(p.color)
                && p.fill.is_none_or(color)
        }
        Mark::Circle(c) => {
            pixel(c.center)
                && c.radius >= 0.0
                && c.radius.is_finite()
                && width(c.line_width)
                && color(c.color)
                && c.fill.is_none_or(color)
        }
        Mark::Text((at, text, c)) => pixel(*at) && text.len() <= 1000 && color(*c),
        Mark::SceneLine(line) => line_ok(line) && color(line.color),
        Mark::SceneMarker(marker) => marker_ok(marker) && color(marker.color),
    });
    if ok {
        Ok(())
    } else {
        Err("a mark with a position that isn't a number, or a size out of range".into())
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
        assert_eq!(icon(Some("eraser")), icons::ERASER);
        assert_eq!(icon(Some("arrows-out")), icons::ARROWS_OUT);
        assert_eq!(icon(Some("no such icon")), icons::PUZZLE_PIECE);
        assert_eq!(icon(None), icons::PUZZLE_PIECE);
        assert_eq!(letter_key("x"), Some(egui::Key::X));
        assert_eq!(letter_key("X"), Some(egui::Key::X));
        assert_eq!(letter_key("XY"), None);
        assert_eq!(letter_key("1"), None);
        assert_eq!(letter_key(""), None);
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
