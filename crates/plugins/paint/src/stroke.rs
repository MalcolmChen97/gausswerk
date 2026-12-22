//! A stroke being painted: the way the brush went, what it reaches and how
//! strongly.

use glam::{Mat4, Vec2, Vec3, Vec4};
use gw_core::faces::{FaceFlag, FaceHits};
use gw_core::paint::{self, FacePaint, Paint, PaintPreview};
use gw_core::{DepthLimit, Document, SelectionShape};
use gw_plugin_api::{SelectionStep, StrokeUse, glam, gw_core};

use super::blending::Blending;
use super::brush::SegmentGrid;
use super::stamping::Stamping;
use super::{
    BLEND_REACH, IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator, ParallelSlice,
};

pub(super) struct PaintStroke {
    /// Picks up the color instead of painting.
    pub(super) sample: bool,
    pub(super) paint: Paint,
    pub(super) hardness: f32,
    /// Only selected splats (and faces) get paint.
    pub(super) masked: bool,
    pub(super) radius_px: f32,
    pub(super) view_proj: Mat4,
    pub(super) viewport_px: Vec2,
    /// The stroke's points in viewport pixels.
    pub(super) points: Vec<Vec2>,
    /// The projection's y scale, for the size of a pixel at a depth.
    pub(super) proj_y: f32,
    /// A blend's state, for a blend stroke.
    pub(super) blending: Option<Blending>,
    /// A stamp's state, for a stamp stroke.
    pub(super) stamping: Option<Stamping>,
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
    pub(super) fn depth(&self, setting: DepthLimit) -> DepthLimit {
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

    pub(super) fn step(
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
    pub(super) fn to_px(&self, p: Vec3) -> Option<Vec2> {
        project(self.view_proj, self.viewport_px, p)
    }

    /// Whether viewport pixel `px` is in the viewport.
    pub(super) fn in_view(&self, px: Vec2) -> bool {
        px.cmpge(Vec2::ZERO).all() && px.cmplt(self.viewport_px).all()
    }

    /// The stroke's segments (a click is a stroke of one point).
    fn segments(&self) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
        let first = self.points[0];
        let segments = self.points.windows(2).map(|w| (w[0], w[1]));
        std::iter::once((first, first)).chain(segments)
    }

    /// The finished stroke, ready to weigh what it hit.
    pub(super) fn brush(&self) -> Brush<'_> {
        Brush {
            stroke: self,
            grid: SegmentGrid::new(self.segments().collect(), self.radius_px),
        }
    }

    /// Whether the stroke may change splat `i`, one it hit: selectable,
    /// and selected if it's masked.
    pub(super) fn may_change(&self, i: usize, doc: &Document) -> bool {
        doc.is_selectable(i) && (!self.masked || doc.states()[i].is_selected())
    }
}

/// A finished stroke with its segments filed by where they are on screen,
/// for weighing the splats and faces it hit. (`'a`: it borrows the stroke,
/// which outlives it.)
pub(super) struct Brush<'a> {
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
    pub(super) fn weight(&self, p: Vec3) -> f32 {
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
    pub(super) fn weigh_hits(&self, hits: &[u32], doc: &Document) -> (Vec<u32>, Vec<f32>) {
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
    pub(super) fn face_paints(&self, hits: &FaceHits, doc: &Document) -> Vec<FacePaint> {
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

/// World position `p` in pixels of a viewport `viewport_px` big, seen
/// through `view_proj`; `None` behind the camera.
pub(super) fn project(view_proj: Mat4, viewport_px: Vec2, p: Vec3) -> Option<Vec2> {
    let clip = view_proj * Vec4::from((p, 1.0));
    if clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * 0.5 * viewport_px)
}
