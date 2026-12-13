//! Color touch-ups with a brush: paint splats toward a color (or tint them),
//! e.g. leaves or roof tiles that picked up the sky's color. Mesh faces get
//! painted too, through their vertex colors. Ctrl + click picks up the
//! average color under the brush.
//!
//! The GPU finds the splats under the stroke, as for brush selection, and
//! the app the faces it touches. The splats' hits so far come back every
//! few frames ([`Tool::receive_live_hits`]), and the tool paints them as the
//! stroke goes ([`live`]), each by the brush falloff; when the stroke ends,
//! the last of them come back to [`Tool::receive_hits`], with the faces,
//! which are painted then. The stroke undoes as one step.

use glam::{Mat4, Vec2, Vec3, Vec4};
use gw_core::faces::{FaceFlag, FaceHits};
use gw_core::paint::{self, FacePaint, Paint, PaintMode, PaintPreview};
use gw_core::{DepthLimit, Document, Edit, Named, SelectionShape, Splats, StateChange};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{
    EditorContext, Role, SelectionStep, SharedOptions, StrokeUse, Tool, ToolContext, ToolKey, glam,
    gw_core, icons, serde_json,
};
use gw_plugin_kit::widgets;
use rayon::prelude::*;

mod brush;
mod live;

use self::brush::SegmentGrid;
use self::live::Painting;

/// The Paint plugin.
pub struct PaintPlugin;

impl gw_plugin_api::Plugin for PaintPlugin {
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

pub struct PaintTool {
    pub paint: Paint,
    /// Brush radius in points.
    pub radius: f32,
    /// Fraction of the radius painted at full strength before fading out.
    pub hardness: f32,
    /// With a selection, paint only inside it.
    pub only_selected: bool,
    stroke: Option<PaintStroke>,
    /// A finished stroke whose hits are being read back.
    finished: Option<PaintStroke>,
    /// "Paint Selection" was clicked.
    paint_selection: bool,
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
    /// The splats it painted so far.
    painting: Painting,
}

impl Default for PaintTool {
    fn default() -> Self {
        Self {
            paint: Paint::default(),
            radius: 25.0,
            hardness: 0.5,
            only_selected: true,
            stroke: None,
            finished: None,
            paint_selection: false,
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
    }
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
        StrokeUse::Tool {
            preview: (!self.sample).then_some(PaintPreview {
                paint: self.paint,
                only_selected: self.masked,
            }),
            faces: true,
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
            live: !self.sample,
            ..SelectionStep::new(SelectionShape::Capsule {
                a: a.to_array(),
                b: b.to_array(),
                radius: self.radius_px,
            })
        }
    }

    /// World position `p` in viewport pixels; `None` behind the camera.
    fn to_px(&self, p: Vec3) -> Option<Vec2> {
        let clip = self.view_proj * Vec4::from((p, 1.0));
        if clip.w <= 0.0 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * self.viewport_px)
    }

    /// The stroke's segments (a click is a stroke of one point).
    fn segments(&self) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
        let first = self.points[0];
        let segments = self.points.windows(2).map(|w| (w[0], w[1]));
        std::iter::once((first, first)).chain(segments)
    }

    /// The stroke so far, ready to weigh what it hit.
    fn brush(&self) -> Brush<'_> {
        self.brush_of(self.segments().collect())
    }

    /// A brush of the stroke's `segments` (some of them).
    fn brush_of(&self, segments: Vec<(Vec2, Vec2)>) -> Brush<'_> {
        Brush {
            stroke: self,
            grid: SegmentGrid::new(segments, self.radius_px),
        }
    }

    /// Paints the splats `hits` marks as far as the stroke reached them;
    /// the edit for those that changed, if any.
    fn paint_hits(&mut self, hits: &[u32], doc: &Document) -> Option<Edit> {
        // `Painting::update` reads the stroke while changing its painting,
        // two borrows of `self` at once (one mutable), which Rust refuses:
        // the painting is taken out for the update and put back.
        let mut painting = std::mem::take(&mut self.painting);
        let changed = painting.update(self, hits, doc);
        self.painting = painting;
        self.painting.edit(&changed, &self.paint, doc)
    }

    /// The undo step's name.
    fn name(&self) -> &'static str {
        match self.paint {
            Paint { recolor: true, .. } => self.paint.mode.label(),
            Paint { opacity, .. } if opacity < paint::MIN_OPACITY => "Fade",
            _ => "Paint Opacity",
        }
    }
}

/// A stroke with its segments filed by where they are on screen, for
/// weighing the splats and faces it hit. (`'a`: it borrows the stroke,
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
        self.stroke.to_px(p).map_or(0.0, |px| self.weight_at(px))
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

impl Tool for PaintTool {
    fn name(&self) -> &str {
        "Paint"
    }

    fn keywords(&self) -> &[&str] {
        &["color", "tint", "brush"]
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(&Settings::from(self)).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(settings) = serde_json::from_str::<Settings>(saved) {
            settings.apply(self);
        }
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::P)
    }

    fn shared_options(&self) -> SharedOptions {
        SharedOptions {
            depth_limit: true,
            ..SharedOptions::NONE
        }
    }

    fn shows_selection(&self) -> bool {
        // The highlight would hide the colors being painted.
        false
    }

    fn icon(&self) -> &str {
        icons::PAINT_BRUSH
    }

    fn role(&self) -> Role {
        Role::Color
    }

    fn description(&self) -> Option<&str> {
        Some("Paints color or opacity onto splats and mesh faces with a brush.")
    }

    fn hint(&self) -> Option<String> {
        Some("Drag: paint · Ctrl+click: pick up the color under the brush".into())
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::new(egui::Key::OpenBracket, "radius").or(egui::Key::CloseBracket)]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        ui.checkbox(&mut self.paint.recolor, "Color")
            .on_hover_text("Change the splats' color.");
        ui.add_enabled_ui(self.paint.recolor, |ui| {
            for mode in PaintMode::ALL {
                ui.selectable_value(&mut self.paint.mode, mode, mode.label())
                    .on_hover_text(match mode {
                        PaintMode::Paint => "Toward the color.",
                        PaintMode::Tint => {
                            "Toward its hue and saturation, keeping each splat's brightness \
                             (shading and texture stay)."
                        }
                    });
            }
            let mut rgb = self.paint.color.to_array();
            ui.color_edit_button_rgb(&mut rgb)
                .on_hover_text("Ctrl + click in the view picks up the color there.");
            self.paint.color = Vec3::from(rgb);
        });
        ui.separator();
        widgets::value_field(ui, &mut self.paint.strength, 0.0..=1.0, "Strength");
        widgets::value_field(ui, &mut self.radius, 2.0..=300.0, "Radius")
            .on_hover_text("In screen points. [ and ] change it.");
        widgets::value_field(ui, &mut self.hardness, 0.0..=1.0, "Hardness")
            .on_hover_text("How much of the brush paints at full strength before fading out.");
        ui.separator();
        if ui
            .add_enabled(self.paint.is_active(), egui::Button::new("Paint Selection"))
            .on_hover_text("Paint every selected splat and mesh face at the set strength.")
            .on_disabled_hover_text(if self.paint.strength > 0.0 {
                "Turn on Color, or Change opacity (more options), first."
            } else {
                "Raise the strength first."
            })
            .clicked()
        {
            self.paint_selection = true;
        }
        widgets::more_options(ui, |ui| {
            ui.checkbox(&mut self.paint.set_opacity, "Change opacity")
                .on_hover_text(
                    "Move splats' opacity toward a target. At 0 the brush is a soft eraser: \
                     splats that fade out completely are deleted. Raising opacity can turn \
                     soft, translucent splats into visible blobs. Splats only: mesh faces keep \
                     their material's opacity.",
                );
            ui.add_enabled(
                self.paint.set_opacity,
                egui::Slider::new(&mut self.paint.opacity, 0.0..=1.0).text("Target opacity"),
            )
            .on_disabled_hover_text("Turn on Change opacity first.");
            ui.separator();
            let mut flatten = self.paint.flatten > 0.0;
            ui.add_enabled(
                self.paint.recolor,
                egui::Checkbox::new(&mut flatten, "Remove view-dependent color"),
            )
            .on_hover_text(
                "Fade the color that changes with the viewing angle (higher SH bands) as \
                 much as the base color is painted. Stray sky reflections often live there.",
            )
            .on_disabled_hover_text("Turn on Color first.");
            self.paint.flatten = if flatten { 1.0 } else { 0.0 };
            ui.checkbox(&mut self.only_selected, "Only inside the selection")
                .on_hover_text("With a selection, paint only selected splats.");
        });
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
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

        // The cursor: the brush in the paint color, with its hard core.
        let sampling = self.stroke.as_ref().map_or(modifiers.command, |s| s.sample);
        if let Some(pos) =
            pointer.filter(|_| ctx.response().contains_pointer() || self.stroke.is_some())
        {
            let color = to_color32(self.paint.color);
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
            if sampling {
                ctx.painter().text(
                    pos + egui::vec2(self.radius * 0.7, -self.radius * 0.7),
                    egui::Align2::LEFT_BOTTOM,
                    "pick",
                    egui::FontId::proportional(13.0),
                    color,
                );
            }
        }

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
            let stroke = PaintStroke {
                sample,
                paint: self.paint,
                hardness: self.hardness,
                masked: self.only_selected && ctx.target().is_selection() && !sample,
                radius_px,
                view_proj: ctx.view().proj * ctx.view().view,
                viewport_px: Vec2::new(rect.width(), rect.height()) * ppp,
                points: vec![p],
                painting: Painting::default(),
            };
            // Picking up looks at the surface, not through it.
            let depth = match ctx.selection().depth {
                DepthLimit::Off if sample => DepthLimit::SURFACE,
                depth => depth,
            };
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
        if finish || p.distance(last) >= STEP * stroke.radius_px {
            let depth = ctx.selection().depth;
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

    fn receive_hits(&mut self, hits: &[u32], faces: &FaceHits, doc: &Document) -> Option<Named> {
        let mut stroke = self.finished.take()?;
        let faces = stroke.brush().face_paints(faces, doc);
        if stroke.sample {
            let (indices, weights) = stroke.brush().weigh_hits(hits, doc);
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
        let paint = stroke.paint;
        let mut edits: Vec<Edit> = stroke.paint_hits(hits, doc).into_iter().collect();
        let faded = stroke.painting.faded(&paint, doc);
        if !faded.is_empty() {
            edits.push(Edit::SetStates {
                splats: Splats::Indices(faded),
                change: StateChange::Delete,
            });
        }
        edits.push(Edit::PaintFaces { faces, paint });
        Some(Named::new(stroke.name(), Edit::Batch(edits), doc))
    }

    fn receive_live_hits(
        &mut self,
        hits: &[u32],
        _faces: &FaceHits,
        doc: &Document,
    ) -> Option<Named> {
        let stroke = self.stroke.as_mut().or(self.finished.as_mut())?;
        let edit = stroke.paint_hits(hits, doc)?;
        Some(Named::new(stroke.name(), edit, doc))
    }

    fn deactivate(&mut self) {
        // A finished stroke still gets its hits: the app hands them over
        // even after switching tools.
        self.stroke = None;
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
            painting: Painting::default(),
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
            painting: Painting::default(),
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
        let (indices, _) = stroke.brush().weigh_hits(&hits, &doc);
        eprintln!(
            "{} segments, {} splats hit, {} painted, on {} threads: {:?}",
            stroke.points.len(),
            side * side,
            indices.len(),
            rayon::current_num_threads(),
            start.elapsed()
        );

        // Painted as it goes: the update that meets every splat, then one
        // after the stroke went a step further.
        let mut stroke = stroke;
        let start = std::time::Instant::now();
        let edit = stroke.paint_hits(&hits, &doc);
        eprintln!("first live update: {:?}", start.elapsed());
        assert!(edit.is_some());
        let last = *stroke.points.last().unwrap();
        stroke.points.push(last + Vec2::new(STEP * r, 0.0));
        let start = std::time::Instant::now();
        stroke.paint_hits(&hits, &doc);
        eprintln!("the next: {:?}", start.elapsed());
    }
}
