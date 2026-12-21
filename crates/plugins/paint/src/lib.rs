//! Color touch-ups with a brush: paint splats toward a color (or tint them),
//! e.g. leaves or roof tiles that picked up the sky's color, or blend each
//! toward the colors around it ([`blend`]). Mesh faces get painted too,
//! through their vertex colors. Ctrl + click picks up the average color
//! under the brush. Stamp copies the colors seen at an offset on screen
//! ([`stamping`]), from a source set with Ctrl + click.
//!
//! The GPU finds the splats under the stroke, as for brush selection, and
//! the app the faces it touches; when the stroke ends their hits come back
//! to [`Tool::receive`], which weighs each splat (and face corner) by
//! the brush falloff and makes one undoable edit. A blend works out each
//! splat's average as the hits come in, during the stroke
//! ([`StrokeResult::LiveHits`]), for the preview to show.

use glam::{Mat4, Vec2, Vec3, Vec4};
use gw_core::faces::{FaceFlag, FaceHits};
use gw_core::paint::{self, BlendCells, FacePaint, Paint, PaintMode, PaintPreview, StampCells};
use gw_core::{DepthLimit, Document, Edit, Named, SelectionShape};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{
    Answer, EditorContext, Request, RequestId, Role, SelectionStep, SharedOptions, StrokeResult,
    StrokeUse, Tool, ToolAbout, ToolContext, ToolKey, glam, gw_core, icons, serde_json,
};
use gw_plugin_kit::widgets;
use rayon::prelude::*;

mod blend;
mod blending;
mod brush;
mod stamping;

use self::blending::Blending;
use self::brush::SegmentGrid;
use self::stamping::Stamping;

/// The Paint plugin.
pub struct PaintPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    PaintPlugin
}

impl gw_plugin_api::Plugin for PaintPlugin {
    fn id(&self) -> &str {
        "gausswerk.paint"
    }

    fn name(&self) -> &str {
        "Paint"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(PaintTool::default());
    }
}

/// A new stroke point is added once the pointer moved this fraction of the
/// brush radius: enough to leave no gaps, few enough to keep the falloff
/// (every hit splat against every segment) cheap.
const STEP: f32 = 0.2;

/// A blend stroke's capsule reaches this many brush radii: the splats just
/// outside the brush feed the averages too, so none of the splats it
/// changes has neighbours left out (and no seam shows at its edge).
const BLEND_REACH: f32 = 2.0;

pub struct PaintTool {
    pub paint: Paint,
    /// Brush radius in points.
    pub radius: f32,
    /// Fraction of the radius painted at full strength before fading out.
    pub hardness: f32,
    /// With a selection, paint only inside it.
    pub only_selected: bool,
    /// What the brush does to the colors.
    pub effect: Effect,
    /// Stamp: each stroke copies from the same offset as the first one
    /// from the source, rather than from the source itself.
    pub aligned: bool,
    /// Where Stamp copies from.
    source: Option<Source>,
    /// A pick asked for and not yet answered, and what it's for.
    asked: Option<(RequestId, Asked)>,
    stroke: Option<PaintStroke>,
    /// A finished stroke whose hits are being read back.
    finished: Option<PaintStroke>,
    /// "Paint Selection" was clicked.
    paint_selection: bool,
    /// The blend stroke in progress has learnt its radius: its next step
    /// hands it to the preview.
    blend_radius_learnt: bool,
    /// Why the last Stamp stroke changed nothing, for the next update to
    /// say ([`stamping::NoStamp::message`]).
    stamp_notice: Option<&'static str>,
}

/// What a brush stroke does to the colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effect {
    /// Paint or tint them ([`Paint::mode`]).
    #[default]
    Paint,
    /// Move each splat's toward the colors around it ([`blend`]).
    Blend,
    /// Copy the colors seen at an offset on screen ([`stamping`]).
    Stamp,
}

impl Effect {
    fn label(self) -> &'static str {
        match self {
            Self::Paint => "Paint",
            Self::Blend => "Blend",
            Self::Stamp => "Stamp",
        }
    }
}

/// Where Stamp copies from: a surface point, kept in the world, so it stays
/// put when the view moves.
#[derive(Clone, Copy, Debug)]
struct Source {
    point: Vec3,
    /// With Aligned: the surface point the first stroke from this source
    /// started at. Strokes after copy from the offset between the two.
    anchor: Option<Vec3>,
}

/// What a pick the tool asked for is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Source,
    Anchor,
}

struct PaintStroke {
    /// Picks up the color instead of painting.
    sample: bool,
    paint: Paint,
    hardness: f32,
    /// Only selected splats (and faces) get paint.
    masked: bool,
    radius_px: f32,
    view_proj: Mat4,
    viewport_px: Vec2,
    /// The stroke's points in viewport pixels.
    points: Vec<Vec2>,
    /// The projection's y scale, for the size of a pixel at a depth.
    proj_y: f32,
    /// A blend's state, for a blend stroke.
    blending: Option<Blending>,
    /// A stamp's state, for a stamp stroke.
    stamping: Option<Stamping>,
}

impl Default for PaintTool {
    fn default() -> Self {
        Self {
            paint: Paint::default(),
            radius: 25.0,
            hardness: 0.5,
            only_selected: true,
            effect: Effect::Paint,
            aligned: true,
            source: None,
            asked: None,
            stroke: None,
            finished: None,
            paint_selection: false,
            blend_radius_learnt: false,
            stamp_notice: None,
        }
    }
}

/// What the tool remembers between sessions: its options, not strokes.
/// `default` lets settings saved by older versions (with fewer fields) load.
/// (The serde derives come through the plugin API, so `crate` tells them
/// where serde is.)
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
struct Settings {
    radius: f32,
    hardness: f32,
    only_selected: bool,
    recolor: bool,
    color: [f32; 3],
    tint: bool,
    strength: f32,
    flatten: f32,
    set_opacity: bool,
    opacity: f32,
    blend: bool,
    stamp: bool,
    aligned: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self::from(&PaintTool::default())
    }
}

impl From<&PaintTool> for Settings {
    fn from(tool: &PaintTool) -> Self {
        let p = &tool.paint;
        Self {
            radius: tool.radius,
            hardness: tool.hardness,
            only_selected: tool.only_selected,
            recolor: p.recolor,
            color: p.color.to_array(),
            tint: p.mode == PaintMode::Tint,
            strength: p.strength,
            flatten: p.flatten,
            set_opacity: p.set_opacity,
            opacity: p.opacity,
            blend: tool.effect == Effect::Blend,
            stamp: tool.effect == Effect::Stamp,
            aligned: tool.aligned,
        }
    }
}

impl Settings {
    /// Gives the tool these settings, clamped to what its widgets allow.
    fn apply(&self, tool: &mut PaintTool) {
        let unit = |v: f32, default: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                default
            }
        };
        let defaults = PaintTool::default();
        if self.radius.is_finite() && self.radius > 0.0 {
            tool.radius = self.radius;
        }
        tool.hardness = unit(self.hardness, defaults.hardness);
        tool.only_selected = self.only_selected;
        let p = &mut tool.paint;
        p.recolor = self.recolor;
        p.color = Vec3::from_array(self.color.map(|c| unit(c, 0.5)));
        p.mode = if self.tint {
            PaintMode::Tint
        } else {
            PaintMode::Paint
        };
        p.strength = unit(self.strength, defaults.paint.strength);
        p.flatten = unit(self.flatten, defaults.paint.flatten);
        p.set_opacity = self.set_opacity;
        p.opacity = unit(self.opacity, defaults.paint.opacity);
        tool.effect = match (self.blend, self.stamp) {
            (_, true) => Effect::Stamp,
            (true, _) => Effect::Blend,
            _ => Effect::Paint,
        };
        tool.aligned = self.aligned;
    }
}

/// World position `p` in pixels of a viewport `viewport_px` big, seen
/// through `view_proj`; `None` behind the camera.
fn project(view_proj: Mat4, viewport_px: Vec2, p: Vec3) -> Option<Vec2> {
    let clip = view_proj * Vec4::from((p, 1.0));
    if clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * viewport_px)
}

/// A crosshair at `at`: where Stamp copies from.
fn crosshair(painter: &egui::Painter, at: egui::Pos2) {
    for (width, color) in [(3.0, Color32::BLACK), (1.5, Color32::WHITE)] {
        let stroke = Stroke::new(width, color);
        for d in [egui::vec2(1.0, 0.0), egui::vec2(0.0, 1.0)] {
            painter.line_segment([at - d * 9.0, at - d * 3.0], stroke);
            painter.line_segment([at + d * 3.0, at + d * 9.0], stroke);
        }
    }
}

/// Where Stamp copies from, `at`, when it's outside `rect`: an arrow at
/// the edge, pointing toward it.
fn off_view_arrow(painter: &egui::Painter, rect: egui::Rect, at: egui::Pos2) {
    let tip = rect.shrink(14.0).clamp(at);
    let dir = (at - tip).normalized();
    let side = dir.rot90();
    let points = vec![
        tip + dir * 8.0,
        tip - dir * 6.0 + side * 7.0,
        tip - dir * 6.0 - side * 7.0,
    ];
    let outline = Stroke::new(1.5, Color32::BLACK);
    painter.add(egui::Shape::convex_polygon(points, Color32::WHITE, outline));
}

fn to_color32(c: Vec3) -> Color32 {
    let [r, g, b] = c
        .clamp(Vec3::ZERO, Vec3::ONE)
        .to_array()
        .map(|v| (v * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

impl PaintStroke {
    fn preview(&self) -> StrokeUse {
        let blends = self.blending.is_some();
        let stamps = self.stamping.is_some();
        StrokeUse::Tool {
            preview: (!self.sample).then_some(PaintPreview {
                only_selected: self.masked,
                hardness: Some(self.hardness),
                falloff_span: 1.0 / self.reach(),
                // 0 until the first hits set the radius.
                blend: self.blending.as_ref().map(|b| b.radius().unwrap_or(0.0)),
                stamp: self.stamping.as_ref().map(|s| s.offset),
                ..PaintPreview::new(self.paint)
            }),
            // Blending and stamping work on splats only.
            faces: !blends && !stamps,
        }
    }

    /// The depth limit the stroke's steps take with `setting` the shared
    /// one: picking up a color, blending and stamping look at the surface,
    /// not through it (a blend through the depth would mix in the colors
    /// of what's hidden behind).
    fn depth(&self, setting: DepthLimit) -> DepthLimit {
        let surface = self.sample || self.blending.is_some() || self.stamping.is_some();
        match setting {
            DepthLimit::Off if surface => DepthLimit::SURFACE,
            depth => depth,
        }
    }

    /// How many brush radii the stroke's capsule reaches.
    fn reach(&self) -> f32 {
        if self.blending.is_some() {
            BLEND_REACH
        } else {
            1.0
        }
    }

    fn step(
        &self,
        a: Vec2,
        b: Vec2,
        begin: bool,
        finish: bool,
        depth: DepthLimit,
    ) -> SelectionStep {
        // Only centers count (as `new` has it), so every hit splat is
        // within the radius and the falloff reaches all the way to the edge.
        SelectionStep {
            depth,
            begin,
            finish,
            purpose: self.preview(),
            live: self.needs_live_hits(),
            ..SelectionStep::new(SelectionShape::Capsule {
                a: a.to_array(),
                b: b.to_array(),
                radius: self.radius_px * self.reach(),
            })
        }
    }

    /// World position `p` in viewport pixels; `None` behind the camera.
    fn to_px(&self, p: Vec3) -> Option<Vec2> {
        project(self.view_proj, self.viewport_px, p)
    }

    /// Whether viewport pixel `px` is in the viewport.
    fn in_view(&self, px: Vec2) -> bool {
        px.cmpge(Vec2::ZERO).all() && px.cmplt(self.viewport_px).all()
    }

    /// The stroke's segments (a click is a stroke of one point).
    fn segments(&self) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
        let first = self.points[0];
        let segments = self.points.windows(2).map(|w| (w[0], w[1]));
        std::iter::once((first, first)).chain(segments)
    }

    /// The finished stroke, ready to weigh what it hit.
    fn brush(&self) -> Brush<'_> {
        Brush {
            stroke: self,
            grid: SegmentGrid::new(self.segments().collect(), self.radius_px),
        }
    }

    /// Whether the stroke may change splat `i`, one it hit: selectable,
    /// and selected if it's masked.
    fn may_change(&self, i: usize, doc: &Document) -> bool {
        doc.is_selectable(i) && (!self.masked || doc.states()[i].is_selected())
    }
}

/// A finished stroke with its segments filed by where they are on screen,
/// for weighing the splats and faces it hit. (`'a`: it borrows the stroke,
/// which outlives it.)
struct Brush<'a> {
    stroke: &'a PaintStroke,
    grid: SegmentGrid,
}

impl Brush<'_> {
    /// The falloff at `distance` pixels from the stroke.
    fn falloff(&self, distance: f32) -> f32 {
        let s = self.stroke;
        paint::falloff(distance / s.radius_px.max(1e-3), s.hardness)
    }

    /// Brush weight of a splat at world position `p`: the falloff at its
    /// distance from the stroke on screen.
    fn weight(&self, p: Vec3) -> f32 {
        match self.stroke.to_px(p) {
            Some(px) => self.falloff(self.grid.distance(px)),
            None => 0.0,
        }
    }

    /// Brush weight of a face with world corners `corners`: the falloff at
    /// its distance from the stroke on screen (0 where the stroke crosses
    /// it), so faces bigger than the brush get paint too.
    fn face_weight(&self, corners: [Vec3; 3]) -> f32 {
        let [Some(a), Some(b), Some(c)] = corners.map(|p| self.stroke.to_px(p)) else {
            // Reaching behind the camera: by its corners.
            return corners
                .map(|p| self.weight(p))
                .into_iter()
                .fold(0.0, f32::max);
        };
        self.falloff(self.grid.triangle_distance([a, b, c]))
    }

    /// The splats `hits` marks (a bit each) that get paint, and how much:
    /// selectable ones (selected ones only, if masked) within the radius.
    fn weigh_hits(&self, hits: &[u32], doc: &Document) -> (Vec<u32>, Vec<f32>) {
        // Words of hits per task: enough splats to be worth a thread.
        const WORDS: usize = 1024;
        let masked = self.stroke.masked;
        let matrices: Vec<Mat4> = (0..doc.layers().len())
            .map(|l| doc.layer_matrix(l))
            .collect();
        let weigh = |(chunk, words): (usize, &[u32])| {
            let (mut indices, mut weights) = (Vec::new(), Vec::new());
            for (k, &word) in words.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = (chunk * WORDS + k) * 32 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if i >= doc.states().len()
                        || !doc.is_selectable(i)
                        || (masked && !doc.states()[i].is_selected())
                    {
                        continue;
                    }
                    let m = &matrices[doc.layer_of()[i] as usize];
                    let weight = self.weight(m.transform_point3(doc.splats().positions[i].into()));
                    if weight > 0.0 {
                        indices.push(i as u32);
                        weights.push(weight);
                    }
                }
            }
            (indices, weights)
        };
        // (`collect` keeps the chunks in order, so the indices stay sorted.)
        let parts: Vec<_> = hits.par_chunks(WORDS).enumerate().map(weigh).collect();
        let (mut indices, mut weights) = (Vec::new(), Vec::new());
        for (i, w) in parts {
            indices.extend(i);
            weights.extend(w);
        }
        (indices, weights)
    }

    /// What the stroke paints of the faces it touched (selected ones only,
    /// if masked): their corners, by the brush falloff.
    fn face_paints(&self, hits: &FaceHits, doc: &Document) -> Vec<FacePaint> {
        let masked = self.stroke.masked;
        let mut out = Vec::new();
        for placed in doc.placed_primitives() {
            let Some(hit) = hits.get(&placed.key) else {
                continue;
            };
            let selected = doc.faces().get(FaceFlag::Selected).get(&placed.key);
            let painted: Vec<u32> = match (masked, selected) {
                (false, _) => hit.clone(),
                (true, Some(s)) => hit.iter().zip(&s.words).map(|(h, s)| h & s).collect(),
                (true, None) => continue,
            };
            let p = placed.primitive;
            let triangles = p.indices.as_chunks::<3>().0;
            let face_weights: Vec<f32> = triangles
                .par_iter()
                .enumerate()
                .map(|(t, tri)| {
                    if painted.get(t / 32).is_none_or(|w| w & (1 << (t % 32)) == 0) {
                        return 0.0;
                    }
                    let corners = tri.map(|v| {
                        placed
                            .matrix
                            .transform_point3(p.positions[v as usize].into())
                    });
                    self.face_weight(corners)
                })
                .collect();
            // Each corner gets the most paint of the faces it's on.
            let mut weights = vec![0.0f32; p.positions.len()];
            for (tri, &w) in triangles.iter().zip(&face_weights) {
                for &v in tri {
                    weights[v as usize] = weights[v as usize].max(w);
                }
            }
            out.push(FacePaint {
                key: placed.key,
                weights,
                // Masked: the paint stops at the selection's edge.
                only: masked.then(|| selected.map(|s| s.words.clone())).flatten(),
            });
        }
        out
    }
}

impl PaintTool {
    /// Draws the cursor: the brush in the paint color (light gray to blend
    /// or stamp), with its hard core, and Stamp's crosshair.
    fn draw_cursor(
        &self,
        ctx: &ToolContext<'_>,
        pointer: Option<egui::Pos2>,
        modifiers: egui::Modifiers,
    ) {
        let sampling = self.stroke.as_ref().map_or(modifiers.command, |s| s.sample);
        let setting_source = sampling && self.effect == Effect::Stamp;
        if let Some(pos) =
            pointer.filter(|_| ctx.response().contains_pointer() || self.stroke.is_some())
        {
            let color = match self.effect != Effect::Paint && !sampling {
                true => Color32::from_gray(220),
                false => to_color32(self.paint.color),
            };
            ctx.painter()
                .circle_stroke(pos, self.radius, Stroke::new(2.5, Color32::BLACK));
            ctx.painter()
                .circle_stroke(pos, self.radius, Stroke::new(1.5, color));
            if self.hardness < 1.0 {
                ctx.painter().circle_stroke(
                    pos,
                    self.radius * self.hardness,
                    Stroke::new(1.0, color.gamma_multiply(0.6)),
                );
            }
            if sampling || setting_source {
                ctx.painter().text(
                    pos + egui::vec2(self.radius * 0.7, -self.radius * 0.7),
                    egui::Align2::LEFT_BOTTOM,
                    if setting_source { "source" } else { "pick" },
                    egui::FontId::proportional(13.0),
                    Color32::from_gray(220),
                );
            }
        }
        let rect = ctx.response().rect;
        let ppp = ctx.ui().ctx().pixels_per_point();
        // Where Stamp copies from: during a stroke, what it copies under the
        // brush's center; else the source. Outside the view, an arrow at
        // its edge points to it.
        if self.effect == Effect::Stamp {
            let view = ctx.view();
            let viewport_px = Vec2::new(rect.width(), rect.height()) * ppp;
            let at = match &self.stroke {
                Some(stroke) => stroke
                    .stamping
                    .as_ref()
                    .zip(pointer)
                    .map(|(s, pos)| pos + egui::Vec2::from((s.offset / ppp).to_array())),
                None => self
                    .source
                    .and_then(|s| project(view.proj * view.view, viewport_px, s.point))
                    .map(|px| rect.min + egui::Vec2::from((px / ppp).to_array())),
            };
            match at {
                Some(at) if rect.contains(at) => crosshair(ctx.painter(), at),
                Some(at) => off_view_arrow(ctx.painter(), rect, at),
                None => {}
            }
        }
    }

    /// A stamp stroke's offset from where it starts, `p`, to its source,
    /// in viewport pixels; asks for the stroke's anchor if it's the first
    /// from an aligned source. Says why there's none: Stamp copies only
    /// what the view shows, so a stroke that would start copying from
    /// outside it is refused rather than left to change nothing.
    fn stamp_offset(
        &mut self,
        stroke: &PaintStroke,
        p: Vec2,
        ctx: &mut ToolContext<'_>,
    ) -> Result<Vec2, &'static str> {
        let source = self
            .source
            .ok_or("Ctrl + click where Stamp copies from first")?;
        let from = stroke
            .to_px(source.point)
            .ok_or("Stamp's source is behind the view")?;
        // An anchor behind the view is kept rather than asked for again,
        // which would lose the offset the aligned strokes share.
        let anchor = source.anchor.filter(|_| self.aligned);
        let offset = match anchor {
            Some(anchor) => {
                from - stroke
                    .to_px(anchor)
                    .ok_or("Where Stamp's aligned strokes started is behind the view")?
            }
            None => from - p,
        };
        if !stroke.in_view(p + offset) {
            return Err("Where Stamp would copy from is outside the view");
        }
        if self.aligned && anchor.is_none() {
            let id = RequestId::new();
            ctx.ask(id, Request::Pick { at: p.to_array() });
            self.asked = Some((id, Asked::Anchor));
        }
        Ok(offset)
    }
}

impl Tool for PaintTool {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            shortcut: Some(egui::Key::P),
            icon: icons::PAINT_BRUSH,
            role: Role::Color,
            description: "Paints color or opacity onto splats and mesh faces with a brush.",
            help: "Paints or tints splats and mesh faces, or changes how opaque splats are. \
                  Blend smooths blotches and seams, and Stamp copies colors from elsewhere \
                  in the scene. Ctrl+click picks up the color under the brush, or sets \
                  where Stamp copies from.",
            keywords: &["color", "tint", "brush"],
            shared_options: SharedOptions {
                depth_limit: true,
                ..SharedOptions::NONE
            },
            // The highlight would hide the colors being painted.
            shows_selection: false,
            order: 0,
            ..ToolAbout::new("paint", "Paint")
        }
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(&Settings::from(self)).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(settings) = serde_json::from_str::<Settings>(saved) {
            settings.apply(self);
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(match self.effect {
            Effect::Stamp => "Drag: stamp · Ctrl+click: set where it copies from".into(),
            _ => "Drag: paint · Ctrl+click: pick up the color under the brush".into(),
        })
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::new(egui::Key::OpenBracket, "radius").or(egui::Key::CloseBracket)]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        ui.checkbox(&mut self.paint.recolor, "Color")
            .on_hover_text("Change the splats' color.");
        ui.add_enabled_ui(self.paint.recolor, |ui| {
            widgets::choice(ui, |ui| {
                for mode in PaintMode::ALL {
                    let on = self.effect == Effect::Paint && self.paint.mode == mode;
                    let hover = match mode {
                        PaintMode::Paint => "Toward the color.",
                        PaintMode::Tint => {
                            "Toward its hue and saturation, keeping each splat's brightness \
                         (shading and texture stay)."
                        }
                    };
                    if ui
                        .selectable_label(on, mode.label())
                        .on_hover_text(hover)
                        .clicked()
                    {
                        self.paint.mode = mode;
                        self.effect = Effect::Paint;
                    }
                }
                let others = [
                    (
                        Effect::Blend,
                        "Toward the colors around each splat (in 3D, within the brush radius): \
                     smooths blotches and seams.",
                    ),
                    (
                        Effect::Stamp,
                        "Copies the colors seen at the source (Ctrl + click), as far from the \
                     brush as the source was from the first stroke: covers blemishes with \
                     texture from elsewhere.",
                    ),
                ];
                for (effect, hover) in others {
                    if ui
                        .selectable_label(self.effect == effect, effect.label())
                        .on_hover_text(hover)
                        .clicked()
                    {
                        self.effect = effect;
                    }
                }
            });
            ui.add_enabled_ui(self.effect == Effect::Paint, |ui| {
                let mut rgb = self.paint.color.to_array();
                ui.color_edit_button_rgb(&mut rgb)
                    .on_hover_text("Ctrl + click in the view picks up the color there.")
                    .on_disabled_hover_text(match self.effect {
                        Effect::Stamp => "Stamp copies the colors at its source.",
                        _ => "Blend takes the colors around each splat.",
                    });
                self.paint.color = Vec3::from(rgb);
            });
            ui.add_enabled(
                self.effect == Effect::Stamp,
                egui::Checkbox::new(&mut self.aligned, "Aligned"),
            )
            .on_hover_text(
                "Every stroke copies from as far away as the first one from the source did. \
                 Off: each stroke starts copying at the source.",
            )
            .on_disabled_hover_text("Stamp's: where its strokes copy from.");
        });
        ui.separator();
        widgets::value_field(ui, &mut self.paint.strength, 0.0..=1.0, "Strength");
        widgets::value_field(ui, &mut self.radius, 2.0..=300.0, "Radius")
            .on_hover_text("In screen points. [ and ] change it.");
        widgets::value_field(ui, &mut self.hardness, 0.0..=1.0, "Hardness")
            .on_hover_text("How much of the brush paints at full strength before fading out.");
        ui.separator();
        if ui
            .add_enabled(
                self.paint.is_active() && self.effect == Effect::Paint,
                egui::Button::new("Paint Selection"),
            )
            .on_hover_text("Paint every selected splat and mesh face at the set strength.")
            .on_disabled_hover_text(if self.effect != Effect::Paint {
                format!(
                    "{} works with the brush: drag over the splats.",
                    self.effect.label()
                )
            } else if self.paint.strength > 0.0 {
                "Turn on Color, or Change opacity (more options), first.".into()
            } else {
                "Raise the strength first.".into()
            })
            .clicked()
        {
            self.paint_selection = true;
        }
        widgets::more_options(ui, |ui| {
            let effect = self.effect;
            let paints = effect == Effect::Paint;
            ui.add_enabled(
                paints,
                egui::Checkbox::new(&mut self.paint.set_opacity, "Change opacity"),
            )
            .on_disabled_hover_text(format!("{} changes color only.", effect.label()))
            .on_hover_text(
                "Move splats' opacity toward a target. At 0 the brush is a soft eraser: \
                     splats that fade out completely are deleted. Raising opacity can turn \
                     soft, translucent splats into visible blobs. Splats only: mesh faces keep \
                     their material's opacity.",
            );
            ui.add_enabled(
                self.paint.set_opacity && paints,
                egui::Slider::new(&mut self.paint.opacity, 0.0..=1.0).text("Target opacity"),
            )
            .on_disabled_hover_text("Turn on Change opacity first.");
            ui.separator();
            let mut flatten = self.paint.flatten > 0.0;
            ui.add_enabled(
                self.paint.recolor && paints,
                egui::Checkbox::new(&mut flatten, "Remove view-dependent color"),
            )
            .on_hover_text(
                "Fade the color that changes with the viewing angle (higher SH bands) as \
                 much as the base color is painted. Stray sky reflections often live there.",
            )
            .on_disabled_hover_text(match effect {
                Effect::Blend => "Blend blends the view-dependent color too.",
                Effect::Stamp => "Stamp copies the view-dependent color too.",
                Effect::Paint => "Turn on Color first.",
            });
            self.paint.flatten = if flatten { 1.0 } else { 0.0 };
            ui.checkbox(&mut self.only_selected, "Only inside the selection")
                .on_hover_text("With a selection, paint only selected splats.");
        });
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some(message) = self.stamp_notice.take() {
            ctx.say(message);
        }
        let (pointer, primary_pressed, primary_down, modifiers, smaller, larger) =
            ctx.ui().input(|i| {
                (
                    i.pointer.latest_pos(),
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.modifiers,
                    i.key_pressed(egui::Key::OpenBracket),
                    i.key_pressed(egui::Key::CloseBracket),
                )
            });
        if smaller {
            self.radius = (self.radius / 1.25).max(2.0);
        }
        if larger {
            self.radius = (self.radius * 1.25).min(300.0);
        }
        let can_edit = ctx.can_edit();

        if std::mem::take(&mut self.paint_selection) && can_edit && ctx.target().is_selection() {
            let doc = ctx.document();
            let indices = doc.selected_indices();
            let weights = vec![1.0; indices.len()];
            let faces: Vec<FacePaint> = doc
                .selected_faces()
                .into_iter()
                .map(|(placed, bits)| FacePaint {
                    key: placed.key,
                    weights: vec![1.0; placed.primitive.positions.len()],
                    only: Some(bits.words.clone()),
                })
                .collect();
            let paint = self.paint;
            let edit = Edit::Batch(vec![
                Edit::Paint {
                    splats: indices,
                    weights,
                    paint,
                },
                Edit::PaintFaces { faces, paint },
            ]);
            ctx.edit("Paint Selection", edit);
        }

        self.draw_cursor(ctx, pointer, modifiers);

        let radius_px = ctx.points_to_px(self.radius);
        // (A new stroke can only start once the last one's hits were handed
        // over, `can_edit`; one still in `finished` then was dropped.)
        if self.stroke.is_none()
            && can_edit
            && ctx.response().hovered()
            && primary_pressed
            && !modifiers.alt
            && let Some(pos) = pointer
        {
            let rect = ctx.response().rect;
            let ppp = ctx.ui().ctx().pixels_per_point();
            let p = Vec2::from(ctx.to_viewport_px(pos));
            let sample = modifiers.command;
            if sample && self.effect == Effect::Stamp {
                let id = RequestId::new();
                ctx.ask(id, Request::Pick { at: p.to_array() });
                self.asked = Some((id, Asked::Source));
                return;
            }
            let effect = if sample { Effect::Paint } else { self.effect };
            let paint = match effect {
                // Color only; the averages and the sources hold the
                // view-dependent color.
                Effect::Blend | Effect::Stamp => Paint {
                    recolor: true,
                    set_opacity: false,
                    flatten: 0.0,
                    ..self.paint
                },
                Effect::Paint => self.paint,
            };
            let view = ctx.view();
            let mut stroke = PaintStroke {
                sample,
                paint,
                hardness: self.hardness,
                masked: self.only_selected && ctx.target().is_selection() && !sample,
                radius_px,
                view_proj: view.proj * view.view,
                viewport_px: Vec2::new(rect.width(), rect.height()) * ppp,
                points: vec![p],
                proj_y: view.proj.y_axis.y,
                blending: (effect == Effect::Blend).then(Blending::default),
                stamping: None,
            };
            if effect == Effect::Stamp {
                match self.stamp_offset(&stroke, p, ctx) {
                    Ok(offset) => {
                        stroke.stamping = Some(Stamping {
                            offset,
                            cells: None,
                            off_view: false,
                        });
                    }
                    Err(why) => {
                        ctx.say(why);
                        return;
                    }
                }
            }
            let depth = stroke.depth(ctx.selection().depth);
            ctx.select(stroke.step(p, p, true, sample, depth));
            if sample {
                self.finished = Some(stroke);
            } else {
                self.stroke = Some(stroke);
            }
            return;
        }

        let Some(stroke) = &mut self.stroke else {
            return;
        };
        let last = *stroke.points.last().expect("a stroke has a point");
        let p = pointer.map_or(last, |pos| Vec2::from(ctx.to_viewport_px(pos)));
        let finish = !primary_down;
        let off_view = stroke
            .stamping
            .as_ref()
            .is_some_and(|s| !stroke.in_view(p + s.offset));
        if let Some(stamping) = &mut stroke.stamping {
            if off_view && !stamping.off_view && !finish {
                ctx.say("Stamp's source left the view: nothing is copied there.");
            }
            stamping.off_view = off_view;
        }
        // (A step where the pointer is, once a blend's radius came, so the
        // preview blends without waiting for the pointer to move.)
        let learnt = std::mem::take(&mut self.blend_radius_learnt);
        if finish || learnt || p.distance(last) >= STEP * stroke.radius_px {
            let depth = stroke.depth(ctx.selection().depth);
            let step = stroke.step(last, p, false, finish, depth);
            if p != last {
                stroke.points.push(p);
            }
            ctx.select(step);
        }
        if finish {
            self.finished = self.stroke.take();
        }
    }

    fn answered(&mut self, id: RequestId, answer: Answer, ctx: &mut EditorContext<'_>) {
        let Some((_, what)) = self.asked.filter(|(asked, _)| *asked == id) else {
            return;
        };
        self.asked = None;
        let Answer::Pick(point) = answer else {
            return;
        };
        match (what, point) {
            (Asked::Source, Some(point)) => {
                self.source = Some(Source {
                    point,
                    anchor: None,
                });
            }
            (Asked::Source, None) => ctx.say("Nothing there to copy from"),
            (Asked::Anchor, Some(point)) => {
                if let Some(source) = &mut self.source {
                    source.anchor = Some(point);
                }
            }
            (Asked::Anchor, None) => {}
        }
    }

    fn receive(&mut self, result: StrokeResult<'_>, doc: &Document) -> Option<Named> {
        match result {
            StrokeResult::Hits { hits, faces } => return self.finished_hits(hits, faces, doc),
            StrokeResult::LiveHits { hits, .. } => self.live_hits(hits, doc),
            StrokeResult::BlendCells(cells) => self.blend_cells(cells),
            StrokeResult::StampCells(cells) => self.stamp_cells(cells),
            _ => {}
        }
        None
    }

    fn deactivate(&mut self) {
        // A finished stroke still gets its hits: the app hands them over
        // even after switching tools.
        self.stroke = None;
    }
}

impl PaintTool {
    /// Learns the Blend radius from a live stroke's first hits.
    fn live_hits(&mut self, hits: &[u32], doc: &Document) {
        if let Some(stroke) = &mut self.stroke
            && stroke.learn_blend_radius(hits, doc)
        {
            self.blend_radius_learnt = true;
        }
    }

    /// Keeps the cells the finished stroke's Blend preview averaged.
    fn blend_cells(&mut self, cells: BlendCells) {
        if let Some(blending) = self.finished.as_mut().and_then(|s| s.blending.as_mut()) {
            blending.cells = Some(cells);
        }
    }

    /// Keeps the cells the finished stroke's Stamp preview copied from.
    fn stamp_cells(&mut self, cells: StampCells) {
        if let Some(stamping) = self.finished.as_mut().and_then(|s| s.stamping.as_mut()) {
            stamping.cells = Some(cells);
        }
    }

    /// The edit a finished stroke makes, from its hits.
    fn finished_hits(&mut self, hits: &[u32], faces: &FaceHits, doc: &Document) -> Option<Named> {
        let stroke = self.finished.take()?;
        if stroke.blending.is_some() {
            return stroke.blend_edit(hits, doc);
        }
        if stroke.stamping.is_some() {
            return match stroke.stamp_edit(hits, doc) {
                Ok(named) => Some(named),
                Err(why) => {
                    self.stamp_notice = why.message();
                    None
                }
            };
        }
        let brush = stroke.brush();
        let faces = brush.face_paints(faces, doc);
        let (indices, weights) = brush.weigh_hits(hits, doc);
        if stroke.sample {
            // Splats and face corners, by their total weights.
            let total: f32 = weights.iter().sum();
            let splats = paint::average_color(doc, &indices, &weights).map(|c| (c, total));
            let colors = [splats, paint::average_face_color(doc, &faces)];
            let (sum, weight) = colors
                .iter()
                .flatten()
                .fold((Vec3::ZERO, 0.0), |(s, t), (c, w)| (s + *c * *w, t + w));
            if weight > 0.0 {
                self.paint.color = sum / weight;
            }
            return None;
        }
        let name = match stroke.paint {
            Paint { recolor: true, .. } => stroke.paint.mode.label(),
            Paint { opacity, .. } if opacity < paint::MIN_OPACITY => "Fade",
            _ => "Paint Opacity",
        };
        let paint = stroke.paint;
        let edit = Edit::Batch(vec![
            Edit::Paint {
                splats: indices,
                weights,
                paint,
            },
            Edit::PaintFaces { faces, paint },
        ]);
        Some(Named::new(name, edit, doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_save_and_bad_values_are_clamped() {
        let mut tool = PaintTool {
            radius: 60.0,
            ..Default::default()
        };
        tool.paint.color = Vec3::new(0.1, 0.2, 0.3);
        tool.paint.mode = PaintMode::Tint;
        let saved = tool.save_settings().unwrap();
        let mut back = PaintTool::default();
        back.load_settings(&saved);
        assert_eq!(back.radius, 60.0);
        assert_eq!(back.paint.color, Vec3::new(0.1, 0.2, 0.3));
        assert_eq!(back.paint.mode, PaintMode::Tint);

        // Missing fields keep their defaults; out-of-range ones are clamped.
        let mut odd = PaintTool::default();
        odd.load_settings(r#"{"strength": 7.0}"#);
        assert_eq!(odd.paint.strength, 1.0);
        assert_eq!(odd.radius, PaintTool::default().radius);
        // Garbage is ignored.
        odd.load_settings("not json");
    }

    #[test]
    fn weight_falls_off_with_distance_from_the_stroke() {
        let stroke = PaintStroke {
            sample: false,
            paint: Paint::default(),
            hardness: 0.5,
            masked: false,
            radius_px: 10.0,
            view_proj: Mat4::IDENTITY,
            viewport_px: Vec2::new(100.0, 100.0),
            points: vec![Vec2::new(20.0, 50.0), Vec2::new(80.0, 50.0)],
            proj_y: 1.0,
            blending: None,
            stamping: None,
        };
        // NDC (0, 0) is pixel (50, 50): on the stroke.
        let brush = stroke.brush();
        assert_eq!(brush.weight(Vec3::ZERO), 1.0);
        // 7.5 px off the stroke: halfway through the soft edge.
        let w = brush.weight(Vec3::new(0.0, 0.15, 0.0));
        assert!((w - 0.5).abs() < 1e-4, "{w}");
        // Past the radius, and past the stroke's end.
        assert_eq!(brush.weight(Vec3::new(0.0, 0.3, 0.0)), 0.0);
        assert_eq!(brush.weight(Vec3::new(0.9, 0.0, 0.0)), 0.0);
    }

    /// Weighing the hits of a stroke zigzagging over a whole 2000 × 1200
    /// viewport (radius 25 px, so some 12,000 segments) on 4M splats
    /// covering it, every one of them hit. `RAYON_NUM_THREADS=1` times it
    /// as the single-threaded web build runs it.
    #[test]
    #[ignore]
    fn long_stroke_timing() {
        let (w, h, r) = (2000.0f32, 1200.0f32, 25.0f32);
        let mut points = Vec::new();
        let mut y = r;
        while y < h {
            let row = points.len();
            let mut x = 0.0;
            while x <= w {
                points.push(Vec2::new(x, y));
                x += STEP * r;
            }
            if (y / (1.6 * r)) as usize % 2 == 1 {
                points[row..].reverse();
            }
            y += 1.6 * r;
        }
        let stroke = PaintStroke {
            sample: false,
            paint: Paint::default(),
            hardness: 0.5,
            masked: false,
            radius_px: r,
            view_proj: Mat4::IDENTITY,
            viewport_px: Vec2::new(w, h),
            points,
            proj_y: 1.0,
            blending: None,
            stamping: None,
        };
        let side = 2000;
        let mut cloud = gw_core::SplatCloud::with_capacity(side * side, 0);
        for i in 0..side * side {
            let (u, v) = ((i % side) as f32, (i / side) as f32);
            let p = [
                u / side as f32 * 2.0 - 1.0,
                v / side as f32 * 2.0 - 1.0,
                0.0,
            ];
            cloud.positions.push(p);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let doc = Document::new(cloud, "timing");
        let hits = vec![u32::MAX; (side * side).div_ceil(32)];
        let start = std::time::Instant::now();
        let brush = stroke.brush();
        let (indices, _) = brush.weigh_hits(&hits, &doc);
        eprintln!(
            "{} segments, {} splats hit, {} painted, on {} threads: {:?}",
            stroke.points.len(),
            side * side,
            indices.len(),
            rayon::current_num_threads(),
            start.elapsed()
        );
    }
}
