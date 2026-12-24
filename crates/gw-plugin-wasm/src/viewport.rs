//! What tools and panels are lent about the viewport (the `viewport`
//! interface): the camera, what the pointer or a key did, and a painter
//! whose marks the host keeps ([`Painting`]) and draws.

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::SelectionMode;
use gw_plugin_api::{ScenePainter, ViewInfo};
use gw_plugin_kit::overlay::to_screen;

use crate::bindings::gausswerk::plugin::types::SelectionMode as WitMode;
use crate::bindings::gausswerk::plugin::viewport::{
    Host, HostCamera, HostHandleDrag, HostInputEvent, HostMark, HostPainter, InputKind,
};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;

/// A position in the viewport, in pixels from its top-left corner.
pub type Pixel = (f32, f32);
/// A point in the scene.
pub type Point = (f32, f32, f32);
/// sRGB-encoded red, green, blue and alpha, 0 to 1.
pub type Rgba = (f32, f32, f32, f32);

/// The most marks one call may draw.
pub(crate) const MAX_MARKS: usize = 10_000;
/// The most points the paths of one call may have together.
pub(crate) const MAX_POINTS: usize = 10_000;

/// How the scene is seen, as a tool or overlay is lent it.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    /// World to view space, column by column.
    pub view: [f32; 16],
    /// View to clip space (wgpu's), column by column.
    pub proj: [f32; 16],
    /// The viewport's size in pixels.
    pub size: Pixel,
    pub pixels_per_point: f32,
    /// What's selected shows in this color: a painter's to tell
    /// (`painter.selection-color`), kept here as each painter is lent with
    /// the camera it draws for.
    pub selection_color: Rgba,
}

/// What the pointer or one of a tool's keys did, lent to `tools.input`.
#[derive(Clone, Debug, PartialEq)]
pub struct InputEvent {
    pub kind: InputKind,
    pub position: Option<Pixel>,
    /// For `key-down` and `key-up`: the key's name as the tool gave it.
    pub key: Option<String>,
    pub repeat: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub command: bool,
    pub mode: SelectionMode,
    /// How hard a pen or finger presses, 0 to 1.
    pub pressure: Option<f32>,
    pub camera: Camera,
}

/// A line in a mark's look: its width in points and color.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub points: Vec<Pixel>,
    pub closed: bool,
    pub line_width: f32,
    pub color: Rgba,
    pub fill: Option<Rgba>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Circle {
    pub center: Pixel,
    pub radius: f32,
    pub line_width: f32,
    pub color: Rgba,
    pub fill: Option<Rgba>,
}

/// A line in the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub a: Point,
    pub b: Point,
    pub width: f32,
    pub color: Rgba,
}

/// A round dot in the scene, `radius` in points.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub center: Point,
    pub radius: f32,
    pub color: Rgba,
}

/// Text labelling a point in the scene, `offset` points from it on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneText {
    pub at: Point,
    pub offset: (f32, f32),
    pub text: String,
    pub color: Rgba,
}

/// A handle in the scene, drawn as a dot over it, `radius` in points,
/// which a section's handles drag (see `panel.rs`).
#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub id: u64,
    pub at: Point,
    pub radius: f32,
    pub color: Rgba,
}

/// One mark a painter drew.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Path(Path),
    Circle(Circle),
    Text((Pixel, String, Rgba)),
    SceneLine(Line),
    SceneMarker(Marker),
    SceneText(SceneText),
    Handle(Handle),
}

/// A drag of a section's handle, lent to `sections.handle-moved`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HandleDrag {
    pub id: u64,
    pub at: Vec3,
    pub started: bool,
    pub done: bool,
}

const WHITE: Rgba = (1.0, 1.0, 1.0, 1.0);
/// A mark's line width until set, in points.
const WIDTH: f32 = 1.5;

/// The host's side of a `camera` handle: the one lent to the call that is
/// running ([`Lent::camera`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentCamera;

/// The host's side of an `input-event` handle ([`Lent::input`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentInput;

/// The host's side of a `painter` handle ([`Lent::painting`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentPainter;

/// The host's side of a `handle-drag` handle ([`Lent::handle_drag`]).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentHandleDrag;

/// The host's side of a `mark` handle: the index of the mark it changes.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct MarkHandle;

/// A store's part in the viewport: what the running call is lent.
#[derive(Default)]
pub(crate) struct Lent {
    pub camera: Option<Camera>,
    pub input: Option<InputEvent>,
    pub painting: Painting,
    pub handle_drag: Option<HandleDrag>,
}

/// The marks a call draws.
#[derive(Default)]
pub(crate) struct Painting {
    open: bool,
    marks: Vec<Mark>,
    /// `keep` was called: the last call's marks stay.
    keep: bool,
    too_many: bool,
}

impl Painting {
    /// Starts a call's marks.
    pub(crate) fn begin(&mut self) {
        self.open = true;
        self.marks.clear();
        self.keep = false;
        self.too_many = false;
    }

    /// Ends the call's marks and takes them (none: keep the last call's),
    /// or why they can't be drawn.
    pub(crate) fn end(&mut self) -> Result<Option<Vec<Mark>>, String> {
        self.open = false;
        let marks = std::mem::take(&mut self.marks);
        if std::mem::take(&mut self.keep) {
            return Ok(None);
        }
        if std::mem::take(&mut self.too_many) {
            return Err(format!("more than {MAX_MARKS} marks"));
        }
        check_marks(&marks)?;
        Ok(Some(marks))
    }

    fn add(&mut self, mark: Mark) -> engine::Result<Resource<MarkHandle>> {
        if !self.open {
            return Err(format_err!("a `painter` is only lent during its call"));
        }
        if self.marks.len() >= MAX_MARKS {
            self.too_many = true;
        } else {
            self.marks.push(mark);
        }
        Ok(Resource::new_own(self.marks.len().saturating_sub(1) as u32))
    }

    fn mark(&mut self, handle: &Resource<MarkHandle>) -> engine::Result<Option<&mut Mark>> {
        if !self.open {
            return Err(format_err!(
                "a `mark` is only valid during the call that made it"
            ));
        }
        if self.too_many {
            return Ok(None);
        }
        Ok(self.marks.get_mut(handle.rep() as usize))
    }
}

impl Lent {
    fn camera(&self) -> engine::Result<&Camera> {
        self.camera
            .as_ref()
            .ok_or_else(|| format_err!("a `camera` is only lent during its call"))
    }

    fn input(&self) -> engine::Result<&InputEvent> {
        self.input
            .as_ref()
            .ok_or_else(|| format_err!("an `input-event` is only lent during its call"))
    }

    fn handle_drag(&self) -> engine::Result<&HandleDrag> {
        self.handle_drag
            .as_ref()
            .ok_or_else(|| format_err!("a `handle-drag` is only lent during `handle-moved`"))
    }
}

/// How `view` sees the scene in a viewport of `rect` (points), as a
/// plugin is told it, with what's selected in `selection_color`.
pub(crate) fn camera_of(
    view: ViewInfo,
    rect: egui::Rect,
    pixels_per_point: f32,
    selection_color: Color32,
) -> Camera {
    let size = rect.size() * pixels_per_point;
    Camera {
        view: view.view.to_cols_array(),
        proj: view.proj.to_cols_array(),
        size: (size.x, size.y),
        pixels_per_point,
        selection_color: rgba(selection_color),
    }
}

/// An sRGB-encoded color from a plugin, 0 to 1.
pub(crate) fn color32((r, g, b, a): Rgba) -> Color32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(byte(r), byte(g), byte(b), byte(a))
}

/// `color` as a plugin is told it.
fn rgba(color: Color32) -> Rgba {
    let [r, g, b, a] = color.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
    (r, g, b, a)
}

pub(crate) fn point((x, y, z): Point) -> Vec3 {
    Vec3::new(x, y, z)
}

/// Draws `marks` (checked) over the viewport at `rect`, which `view`
/// sees the scene in: 2D ones and handles with `painter`, those in the
/// scene with `scene`.
pub(crate) fn draw_marks(
    marks: &[Mark],
    painter: &egui::Painter,
    scene: &ScenePainter,
    (view, rect): (&ViewInfo, egui::Rect),
) {
    let ppp = painter.ctx().pixels_per_point();
    let pos = |(x, y): Pixel| rect.min + egui::vec2(x, y) / ppp;
    for mark in marks {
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
                scene.line(point(line.a), point(line.b), stroke);
            }
            Mark::SceneMarker(marker) => {
                scene.marker(point(marker.center), marker.radius, color32(marker.color));
            }
            Mark::SceneText(text) => {
                if let Some(at) = to_screen(view, rect, point(text.at)) {
                    let at = at + egui::vec2(text.offset.0, text.offset.1);
                    scene_label(painter, at, &text.text, color32(text.color));
                }
            }
            Mark::Handle(handle) => {
                if let Some(at) = to_screen(view, rect, point(handle.at)) {
                    painter.circle_filled(at, handle.radius, color32(handle.color));
                }
            }
        }
    }
}

/// `text` in `color` centred at `at`, on a dark box, as the built-in
/// tools label points (`gw_plugin_kit::overlay::label`).
fn scene_label(painter: &egui::Painter, at: Pos2, text: &str, color: Color32) {
    let font = egui::FontId::proportional(13.0);
    let galley = painter.layout_no_wrap(text.to_owned(), font, color);
    let rect = egui::Align2::CENTER_CENTER.anchor_size(at, galley.size());
    painter.rect_filled(rect.expand(3.0), 3.0, Color32::from_black_alpha(170));
    painter.galley(rect.min, galley, color);
}

/// Whether `marks` can be drawn: not too many, numbers finite and sizes in
/// range.
pub(crate) fn check_marks(marks: &[Mark]) -> Result<(), String> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let pixel = |(x, y): Pixel| finite(&[x, y]);
    let point = |(x, y, z): Point| finite(&[x, y, z]);
    if marks.len() > MAX_MARKS {
        return Err(format!("more than {MAX_MARKS} marks"));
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
    let size = |s: f32| (0.0..=100.0).contains(&s);
    let color = |(r, g, b, a): Rgba| finite(&[r, g, b, a]);
    let ok = marks.iter().all(|mark| match mark {
        Mark::Path(p) => {
            p.points.iter().all(|q| pixel(*q))
                && size(p.line_width)
                && color(p.color)
                && p.fill.is_none_or(color)
        }
        Mark::Circle(c) => {
            pixel(c.center)
                && c.radius >= 0.0
                && c.radius.is_finite()
                && size(c.line_width)
                && color(c.color)
                && c.fill.is_none_or(color)
        }
        Mark::Text((at, text, c)) => pixel(*at) && text.len() <= 1000 && color(*c),
        Mark::SceneLine(l) => point(l.a) && point(l.b) && size(l.width) && color(l.color),
        Mark::SceneMarker(m) => point(m.center) && size(m.radius) && color(m.color),
        Mark::SceneText(t) => {
            let (x, y) = t.offset;
            point(t.at)
                && finite(&[x, y])
                && x.abs().max(y.abs()) <= 1000.0
                && t.text.len() <= 1000
                && color(t.color)
        }
        Mark::Handle(h) => point(h.at) && size(h.radius) && color(h.color),
    });
    if ok {
        Ok(())
    } else {
        Err("a mark with a position that isn't a number, or a size out of range".into())
    }
}

impl HostCamera for State {
    fn view(&mut self, _: Resource<LentCamera>) -> engine::Result<Vec<f32>> {
        Ok(self.view.camera()?.view.to_vec())
    }

    fn projection(&mut self, _: Resource<LentCamera>) -> engine::Result<Vec<f32>> {
        Ok(self.view.camera()?.proj.to_vec())
    }

    fn size(&mut self, _: Resource<LentCamera>) -> engine::Result<Pixel> {
        Ok(self.view.camera()?.size)
    }

    fn pixels_per_point(&mut self, _: Resource<LentCamera>) -> engine::Result<f32> {
        Ok(self.view.camera()?.pixels_per_point)
    }

    // A camera handle names whichever camera is lent: nothing to free.
    fn drop(&mut self, _: Resource<LentCamera>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostInputEvent for State {
    fn kind(&mut self, _: Resource<LentInput>) -> engine::Result<InputKind> {
        Ok(self.view.input()?.kind)
    }

    fn kind_name(&mut self, _: Resource<LentInput>) -> engine::Result<String> {
        Ok(input_kind_name(self.view.input()?.kind).into())
    }

    fn position(&mut self, _: Resource<LentInput>) -> engine::Result<Option<Pixel>> {
        Ok(self.view.input()?.position)
    }

    fn key(&mut self, _: Resource<LentInput>) -> engine::Result<Option<String>> {
        Ok(self.view.input()?.key.clone())
    }

    fn repeat(&mut self, _: Resource<LentInput>) -> engine::Result<bool> {
        Ok(self.view.input()?.repeat)
    }

    fn shift(&mut self, _: Resource<LentInput>) -> engine::Result<bool> {
        Ok(self.view.input()?.shift)
    }

    fn alt(&mut self, _: Resource<LentInput>) -> engine::Result<bool> {
        Ok(self.view.input()?.alt)
    }

    fn ctrl(&mut self, _: Resource<LentInput>) -> engine::Result<bool> {
        Ok(self.view.input()?.ctrl)
    }

    fn command(&mut self, _: Resource<LentInput>) -> engine::Result<bool> {
        Ok(self.view.input()?.command)
    }

    fn mode(&mut self, _: Resource<LentInput>) -> engine::Result<WitMode> {
        Ok(self.view.input()?.mode.into())
    }

    fn pressure(&mut self, _: Resource<LentInput>) -> engine::Result<Option<f32>> {
        Ok(self.view.input()?.pressure)
    }

    fn camera(&mut self, _: Resource<LentInput>) -> engine::Result<Resource<LentCamera>> {
        let camera = self.view.input()?.camera.clone();
        self.view.camera = Some(camera);
        Ok(Resource::new_own(0))
    }

    fn drop(&mut self, _: Resource<LentInput>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostPainter for State {
    fn path(
        &mut self,
        _: Resource<LentPainter>,
        points: Vec<Pixel>,
        closed: bool,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::Path(Path {
            points,
            closed,
            line_width: WIDTH,
            color: WHITE,
            fill: None,
        }))
    }

    fn circle(
        &mut self,
        _: Resource<LentPainter>,
        center: Pixel,
        radius: f32,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::Circle(Circle {
            center,
            radius,
            line_width: WIDTH,
            color: WHITE,
            fill: None,
        }))
    }

    fn text(
        &mut self,
        _: Resource<LentPainter>,
        at: Pixel,
        text: String,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::Text((at, text, WHITE)))
    }

    fn scene_line(
        &mut self,
        _: Resource<LentPainter>,
        a: Point,
        b: Point,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::SceneLine(Line {
            a,
            b,
            width: WIDTH,
            color: WHITE,
        }))
    }

    fn scene_marker(
        &mut self,
        _: Resource<LentPainter>,
        center: Point,
        radius: f32,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::SceneMarker(Marker {
            center,
            radius,
            color: WHITE,
        }))
    }

    fn scene_text(
        &mut self,
        _: Resource<LentPainter>,
        at: Point,
        offset: (f32, f32),
        text: String,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::SceneText(SceneText {
            at,
            offset,
            text,
            color: WHITE,
        }))
    }

    fn scene_handle(
        &mut self,
        _: Resource<LentPainter>,
        id: u64,
        at: Point,
        radius: f32,
    ) -> engine::Result<Resource<MarkHandle>> {
        self.view.painting.add(Mark::Handle(Handle {
            id,
            at,
            radius,
            color: WHITE,
        }))
    }

    fn keep(&mut self, _: Resource<LentPainter>) -> engine::Result<()> {
        if !self.view.painting.open {
            return Err(format_err!("a `painter` is only lent during its call"));
        }
        self.view.painting.keep = true;
        Ok(())
    }

    fn selection_color(&mut self, _: Resource<LentPainter>) -> engine::Result<Rgba> {
        if !self.view.painting.open {
            return Err(format_err!("a `painter` is only lent during its call"));
        }
        Ok(self.view.camera()?.selection_color)
    }

    fn drop(&mut self, _: Resource<LentPainter>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostMark for State {
    fn set_color(&mut self, mark: Resource<MarkHandle>, color: Rgba) -> engine::Result<()> {
        if let Some(mark) = self.view.painting.mark(&mark)? {
            match mark {
                Mark::Path(Path { color: c, .. })
                | Mark::Circle(Circle { color: c, .. })
                | Mark::Text((_, _, c))
                | Mark::SceneLine(Line { color: c, .. })
                | Mark::SceneMarker(Marker { color: c, .. })
                | Mark::SceneText(SceneText { color: c, .. })
                | Mark::Handle(Handle { color: c, .. }) => *c = color,
            }
        }
        Ok(())
    }

    fn set_fill(&mut self, mark: Resource<MarkHandle>, color: Rgba) -> HostResult {
        let Some(mark) = self.view.painting.mark(&mark)? else {
            return Ok(Ok(()));
        };
        Ok(match mark {
            Mark::Path(Path {
                fill, closed: true, ..
            })
            | Mark::Circle(Circle { fill, .. }) => {
                *fill = Some(color);
                Ok(())
            }
            _ => Err("only circles and closed paths fill".into()),
        })
    }

    fn set_width(&mut self, mark: Resource<MarkHandle>, width: f32) -> HostResult {
        if !(0.0..=100.0).contains(&width) {
            return Ok(Err(format!("a width of {width} (0 to 100 expected)")));
        }
        let Some(mark) = self.view.painting.mark(&mark)? else {
            return Ok(Ok(()));
        };
        Ok(match mark {
            Mark::Path(Path { line_width: w, .. })
            | Mark::Circle(Circle { line_width: w, .. })
            | Mark::SceneLine(Line { width: w, .. }) => {
                *w = width;
                Ok(())
            }
            _ => Err("only paths, circles and scene lines have a width".into()),
        })
    }

    fn drop(&mut self, _: Resource<MarkHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostHandleDrag for State {
    fn id(&mut self, _: Resource<LentHandleDrag>) -> engine::Result<u64> {
        Ok(self.view.handle_drag()?.id)
    }

    fn at(&mut self, _: Resource<LentHandleDrag>) -> engine::Result<Point> {
        let at = self.view.handle_drag()?.at;
        Ok((at.x, at.y, at.z))
    }

    fn started(&mut self, _: Resource<LentHandleDrag>) -> engine::Result<bool> {
        Ok(self.view.handle_drag()?.started)
    }

    fn done(&mut self, _: Resource<LentHandleDrag>) -> engine::Result<bool> {
        Ok(self.view.handle_drag()?.done)
    }

    fn drop(&mut self, _: Resource<LentHandleDrag>) -> engine::Result<()> {
        Ok(())
    }
}

// `viewport` has only resources, but every imported interface gets a trait.
impl Host for State {}

/// The name of input kind `kind` (`input-event.kind-name`).
fn input_kind_name(kind: InputKind) -> &'static str {
    match kind {
        InputKind::Hover => "hover",
        InputKind::Press => "press",
        InputKind::Drag => "drag",
        InputKind::Release => "release",
        InputKind::Leave => "leave",
        InputKind::KeyDown => "key-down",
        InputKind::KeyUp => "key-up",
        // Never sent: a kind newer than the enum's cases is `other` with
        // its own name.
        InputKind::Other => "other",
    }
}

/// The kinds a tool hears, by name, for `wit/names.txt`'s `[input]` set.
#[cfg(test)]
pub(crate) fn input_kind_names() -> Vec<&'static str> {
    use InputKind::*;
    [Hover, Press, Drag, Release, Leave, KeyDown, KeyUp]
        .map(input_kind_name)
        .to_vec()
}
