//! Color touch-ups with a brush: paint splats toward a color (or tint them),
//! e.g. leaves or roof tiles that picked up the sky's color, or blend each
//! toward the colors around it ([`blend`]). Mesh faces get painted too,
//! through their vertex colors. Ctrl + click picks up the average color
//! under the brush.
//!
//! The GPU finds the splats under the stroke, as for brush selection, and
//! the app the faces it touches; when the stroke ends their hits come back
//! to [`Tool::receive_hits`], which weighs each splat (and face corner) by
//! the brush falloff and makes one undoable edit. A blend works out each
//! splat's average as the hits come in, during the stroke
//! ([`Tool::receive_live_hits`]), for the preview to show.

use std::collections::{HashMap, HashSet};

use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use gw_core::faces::{FaceFlag, FaceHits};
use gw_core::paint::{self, FacePaint, Paint, PaintMode, PaintPreview};
use gw_core::{DepthLimit, Document, Edit, Named, SelectionShape, SplatValues};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{
    EditorContext, Role, SelectionStep, SharedOptions, StrokeUse, Tool, ToolContext, ToolKey, glam,
    gw_core, icons, serde_json,
};
use gw_plugin_kit::widgets;
use rayon::prelude::*;

mod blend;
mod brush;

use self::blend::Blend;
use self::brush::SegmentGrid;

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
    /// Blend each splat toward the colors around it, instead of painting.
    pub blend: bool,
    stroke: Option<PaintStroke>,
    /// A finished stroke whose hits are being read back.
    finished: Option<PaintStroke>,
    /// "Paint Selection" was clicked.
    paint_selection: bool,
    /// Blended colors worked out for the preview, to hand to the app
    /// ([`ToolContext::preview_colors`]).
    colors: (Vec<u32>, Vec<Vec3>),
}

/// The camera a stroke was made with, for what blending works out.
#[derive(Clone, Copy)]
struct StrokeCamera {
    /// `proj`'s y scale, for the size of a pixel at a depth.
    proj_y: f32,
    eye: Vec3,
    /// An orthographic camera's view direction: every splat is seen along it.
    forward: Option<Vec3>,
    /// The SH degree the view draws.
    sh_degree: u32,
}

impl StrokeCamera {
    fn new(view: Mat4, proj: Mat4, sh_degree: u32) -> Self {
        // The view matrix's third row is the camera's Z axis in the world.
        let back = Vec3::new(view.x_axis.z, view.y_axis.z, view.z_axis.z);
        Self {
            proj_y: proj.y_axis.y,
            eye: view.inverse().w_axis.truncate(),
            forward: (proj.z_axis.w == 0.0).then_some(-back),
            sh_degree,
        }
    }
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
    camera: StrokeCamera,
    /// A blend's state, for a blend stroke.
    blending: Option<Blending>,
}

/// A blend stroke's state as its hits come in.
#[derive(Default)]
struct Blending {
    /// Made at the first hits, which set the blend radius.
    blend: Option<Blend>,
    /// The splats taken in so far, a bit each.
    seen: Vec<u32>,
    /// Splats taken in that the brush hasn't reached (only its reach
    /// around it has), filed by where they are on screen, in squares as
    /// wide as the brush radius: the stroke going on may reach them.
    waiting: HashMap<(i32, i32), Vec<(u32, Vec3)>>,
    /// The stroke's segments the waiting splats were measured against.
    segments: usize,
}

impl Default for PaintTool {
    fn default() -> Self {
        Self {
            paint: Paint::default(),
            radius: 25.0,
            hardness: 0.5,
            only_selected: true,
            blend: false,
            stroke: None,
            finished: None,
            paint_selection: false,
            colors: (Vec::new(), Vec::new()),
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
            blend: tool.blend,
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
        tool.blend = self.blend;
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
        let blends = self.blending.is_some();
        StrokeUse::Tool {
            preview: (!self.sample).then_some(PaintPreview {
                only_selected: self.masked,
                hardness: Some(self.hardness),
                falloff_span: 1.0 / self.reach(),
                per_splat_colors: blends,
                ..PaintPreview::new(self.paint)
            }),
            // Blending works on splats only.
            faces: !blends,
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
            // A blend works its averages out as the hits come in.
            live: self.blending.is_some(),
            ..SelectionStep::new(SelectionShape::Capsule {
                a: a.to_array(),
                b: b.to_array(),
                radius: self.radius_px * self.reach(),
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

    /// The blend radius, world units: the brush radius at the middle pixel
    /// size (the median) of `splats`'.
    fn blend_radius(&self, splats: &[(u32, Vec3)]) -> f32 {
        let mut sizes: Vec<f32> = splats
            .iter()
            .map(|&(_, p)| self.pixel_size(p))
            .filter(|s| s.is_finite() && *s > 0.0)
            .collect();
        let middle = sizes.len() / 2;
        let size = match sizes.is_empty() {
            true => 1.0,
            false => *sizes.select_nth_unstable_by(middle, f32::total_cmp).1,
        };
        (size * self.radius_px).max(1e-6)
    }

    /// World units a pixel spans at world position `p`.
    fn pixel_size(&self, p: Vec3) -> f32 {
        // Clip-space w is the depth for a perspective camera, 1 for an
        // orthographic one.
        let w = (self.view_proj * Vec4::from((p, 1.0))).w;
        2.0 * w / (self.viewport_px.y * self.camera.proj_y).max(1e-6)
    }

    /// Takes in a blend stroke's hits so far, and returns the blended
    /// colors of the splats whose average changed, for the preview.
    fn blend_hits(&mut self, hits: &[u32], doc: &Document) -> (Vec<u32>, Vec<Vec3>) {
        let Some(mut blending) = self.blending.take() else {
            return Default::default();
        };
        let changed = blending.take_in(self, hits, doc);
        let colors = match &mut blending.blend {
            Some(blend) => self.preview_colors(blend, &changed, doc),
            None => Default::default(),
        };
        self.blending = Some(blending);
        colors
    }

    /// The colors `splats` (targets of `blend`) are blended toward, as
    /// the renderer evaluates SH colors toward the camera.
    fn preview_colors(
        &self,
        blend: &mut Blend,
        splats: &[(u32, Vec3)],
        doc: &Document,
    ) -> (Vec<u32>, Vec<Vec3>) {
        let values = blend.values(splats);
        // SH coefficients are in the layer's frame.
        let to_local: Vec<Mat3> = (0..doc.layers().len())
            .map(|l| Mat3::from_mat4(doc.layer_matrix(l)).inverse())
            .collect();
        let camera = self.camera;
        let (mut indices, mut colors) = (Vec::new(), Vec::new());
        for (&(i, p), value) in splats.iter().zip(&values) {
            let Some(value) = value else {
                continue;
            };
            let toward = camera.forward.unwrap_or_else(|| p - camera.eye);
            let local = to_local[doc.layer_of()[i as usize] as usize] * toward;
            let dc = [value[0], value[1], value[2]];
            let color =
                blend::sh_color(dc, &value[3..], local.normalize_or_zero(), camera.sh_degree);
            indices.push(i);
            colors.push(color);
        }
        (indices, colors)
    }

    /// The edit a finished blend stroke makes, with its last hits.
    fn blend_edit(&mut self, hits: &[u32], doc: &Document) -> Option<Named> {
        let mut blending = self.blending.take()?;
        blending.take_in(self, hits, doc);
        let mut blend = blending.blend?;
        let targets = blend.targets();
        let values = blend.values(&targets);
        let brush = self.brush();
        let cloud = doc.splats();
        let n = cloud.sh_rest_count;
        let stride = blend.stride();
        let (mut indices, mut dc, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for (&(i, p), value) in targets.iter().zip(&values) {
            let t = (brush.weight(p) * self.paint.strength).clamp(0.0, 1.0);
            let Some(value) = value.as_ref().filter(|_| t > 0.0) else {
                continue;
            };
            debug_assert_eq!(value.len(), stride);
            let i = i as usize;
            let own = Vec3::from(cloud.sh_dc[i]);
            dc.push(
                own.lerp(Vec3::new(value[0], value[1], value[2]), t)
                    .to_array(),
            );
            let own_rest = &cloud.sh_rest[i * n..(i + 1) * n];
            rest.extend(
                own_rest
                    .iter()
                    .zip(&value[3..])
                    .map(|(a, b)| a + (b - a) * t),
            );
            indices.push(i as u32);
        }
        if indices.is_empty() {
            return None;
        }
        let edit = Edit::SetSplats {
            splats: indices,
            values: SplatValues {
                sh_dc: Some(dc),
                sh_rest: (n > 0).then_some(rest),
                sh_rest_count: n,
                ..Default::default()
            },
        };
        Some(Named::new("Blend", edit, doc))
    }
}

impl Blending {
    /// Takes in a blend stroke's hits so far: the splats new among them
    /// feed the averages, and those the brush reaches (now, or as the
    /// stroke goes on) are blended. Returns the splats to blend whose
    /// average changed.
    fn take_in(&mut self, stroke: &PaintStroke, hits: &[u32], doc: &Document) -> Vec<(u32, Vec3)> {
        let matrices: Vec<Mat4> = (0..doc.layers().len())
            .map(|l| doc.layer_matrix(l))
            .collect();
        let count = doc.states().len();
        if self.seen.len() < hits.len() {
            self.seen.resize(hits.len(), 0);
        }
        let mut new = Vec::new();
        for (k, (&word, seen)) in hits.iter().zip(&mut self.seen).enumerate() {
            let mut bits = word & !*seen;
            *seen |= word;
            while bits != 0 {
                let i = k * 32 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if i < count && doc.is_selectable(i) {
                    let m = &matrices[doc.layer_of()[i] as usize];
                    let p = m.transform_point3(doc.splats().positions[i].into());
                    new.push((i as u32, p));
                }
            }
        }
        let brush = stroke.brush();
        let mut targets = Vec::new();
        let mut waiting = Vec::new();
        for &(i, p) in &new {
            if !stroke.may_change(i as usize, doc) {
                continue;
            }
            if brush.weight(p) > 0.0 {
                targets.push((i, p));
            } else {
                waiting.push((i, p));
            }
        }
        if self.blend.is_none() && !new.is_empty() {
            let radius = stroke.blend_radius(if targets.is_empty() { &new } else { &targets });
            self.blend = Some(Blend::new(radius, doc.splats().sh_rest_count));
        }
        let Some(blend) = &mut self.blend else {
            return Vec::new();
        };
        blend.add_sources(doc.splats(), &new);
        let side = stroke.radius_px.max(1.0);
        let cell = |px: Vec2| ((px.x / side).floor() as i32, (px.y / side).floor() as i32);
        for (i, p) in waiting {
            if let Some(px) = stroke.to_px(p) {
                self.waiting.entry(cell(px)).or_default().push((i, p));
            }
        }
        // The waiting splats the stroke's new segments may reach.
        let segments: Vec<(Vec2, Vec2)> = stroke.segments().collect();
        let mut cells = HashSet::new();
        for &(a, b) in segments.get(self.segments..).unwrap_or_default() {
            let (lo, hi) = (cell(a.min(b) - side), cell(a.max(b) + side));
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    cells.insert((x, y));
                }
            }
        }
        self.segments = segments.len();
        for cell in cells {
            if let Some(list) = self.waiting.get_mut(&cell) {
                list.retain(|&(i, p)| {
                    let reached = brush.weight(p) > 0.0;
                    if reached {
                        targets.push((i, p));
                    }
                    !reached
                });
            }
        }
        blend.add_targets(&targets);
        blend.take_changed()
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
                let on = !self.blend && self.paint.mode == mode;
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
                    self.blend = false;
                }
            }
            if ui
                .selectable_label(self.blend, "Blend")
                .on_hover_text(
                    "Toward the colors around each splat (in 3D, within the brush radius): \
                     smooths blotches and seams.",
                )
                .clicked()
            {
                self.blend = true;
            }
            ui.add_enabled_ui(!self.blend, |ui| {
                let mut rgb = self.paint.color.to_array();
                ui.color_edit_button_rgb(&mut rgb)
                    .on_hover_text("Ctrl + click in the view picks up the color there.")
                    .on_disabled_hover_text("Blend takes the colors around each splat.");
                self.paint.color = Vec3::from(rgb);
            });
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
                self.paint.is_active() && !self.blend,
                egui::Button::new("Paint Selection"),
            )
            .on_hover_text("Paint every selected splat and mesh face at the set strength.")
            .on_disabled_hover_text(if self.blend {
                "Blend works with the brush: drag over the splats."
            } else if self.paint.strength > 0.0 {
                "Turn on Color, or Change opacity (more options), first."
            } else {
                "Raise the strength first."
            })
            .clicked()
        {
            self.paint_selection = true;
        }
        widgets::more_options(ui, |ui| {
            let blend = self.blend;
            ui.add_enabled(
                !blend,
                egui::Checkbox::new(&mut self.paint.set_opacity, "Change opacity"),
            )
            .on_disabled_hover_text("Blend changes color only.")
            .on_hover_text(
                "Move splats' opacity toward a target. At 0 the brush is a soft eraser: \
                     splats that fade out completely are deleted. Raising opacity can turn \
                     soft, translucent splats into visible blobs. Splats only: mesh faces keep \
                     their material's opacity.",
            );
            ui.add_enabled(
                self.paint.set_opacity && !blend,
                egui::Slider::new(&mut self.paint.opacity, 0.0..=1.0).text("Target opacity"),
            )
            .on_disabled_hover_text("Turn on Change opacity first.");
            ui.separator();
            let mut flatten = self.paint.flatten > 0.0;
            ui.add_enabled(
                self.paint.recolor && !blend,
                egui::Checkbox::new(&mut flatten, "Remove view-dependent color"),
            )
            .on_hover_text(
                "Fade the color that changes with the viewing angle (higher SH bands) as \
                 much as the base color is painted. Stray sky reflections often live there.",
            )
            .on_disabled_hover_text(if blend {
                "Blend blends the view-dependent color too."
            } else {
                "Turn on Color first."
            });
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
        let (splats, colors) = std::mem::take(&mut self.colors);
        if !splats.is_empty() {
            ctx.preview_colors(splats, colors);
        }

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

        // The cursor: the brush in the paint color (light gray to blend),
        // with its hard core.
        let sampling = self.stroke.as_ref().map_or(modifiers.command, |s| s.sample);
        if let Some(pos) =
            pointer.filter(|_| ctx.response().contains_pointer() || self.stroke.is_some())
        {
            let color = match self.blend && !sampling {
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
            let blends = self.blend && !sample;
            let paint = match blends {
                // Color only; the averages hold the view-dependent color.
                true => Paint {
                    recolor: true,
                    set_opacity: false,
                    flatten: 0.0,
                    ..self.paint
                },
                false => self.paint,
            };
            let view = ctx.view();
            let stroke = PaintStroke {
                sample,
                paint,
                hardness: self.hardness,
                masked: self.only_selected && ctx.target().is_selection() && !sample,
                radius_px,
                view_proj: view.proj * view.view,
                viewport_px: Vec2::new(rect.width(), rect.height()) * ppp,
                points: vec![p],
                camera: StrokeCamera::new(view.view, view.proj, ctx.view_settings().max_sh_degree),
                blending: blends.then(Blending::default),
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

    fn receive_live_hits(
        &mut self,
        hits: &[u32],
        _faces: &FaceHits,
        doc: &Document,
    ) -> Option<Named> {
        let (splats, colors) = self.stroke.as_mut()?.blend_hits(hits, doc);
        self.colors.0.extend(splats);
        self.colors.1.extend(colors);
        None
    }

    fn receive_hits(&mut self, hits: &[u32], faces: &FaceHits, doc: &Document) -> Option<Named> {
        let mut stroke = self.finished.take()?;
        self.colors = Default::default();
        if stroke.blending.is_some() {
            return stroke.blend_edit(hits, doc);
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

    fn deactivate(&mut self) {
        // A finished stroke still gets its hits: the app hands them over
        // even after switching tools.
        self.stroke = None;
        self.colors = Default::default();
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
            camera: StrokeCamera::new(Mat4::IDENTITY, Mat4::IDENTITY, 0),
            blending: None,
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
            camera: StrokeCamera::new(Mat4::IDENTITY, Mat4::IDENTITY, 0),
            blending: None,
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
