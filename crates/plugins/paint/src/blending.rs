//! A Blend stroke as its hits come in ([`Tool::receive_live_hits`]): the
//! splats new among them feed the averages ([`Blend`]), those the brush
//! reaches are blended, and their blended colors go to the preview; the
//! stroke's edit sets what the preview showed. A frame takes in a share of
//! the new hits ([`SPLATS_PER_THREAD`]), so a big brush over a dense scene
//! makes the preview trail the brush rather than stall the frame.
//!
//! [`Tool::receive_live_hits`]: gw_plugin_api::Tool::receive_live_hits

use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use gw_core::{Document, Edit, Named, SplatValues};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

use crate::PaintStroke;
use crate::blend::{self, Blend, CellMap};
use crate::brush::segment_distance;

/// A splat's index and world position.
type Placed = (u32, Vec3);

/// New hits a frame takes in, and targets whose average it works out, per
/// thread: about a few milliseconds' work each.
const SPLATS_PER_THREAD: usize = 50_000;

/// Threads the frame's share counts at most: the work's serial parts
/// (filing splats in cells) grow with the share, not with the threads.
const MAX_THREADS: usize = 4;

/// A blend stroke's state as its hits come in.
#[derive(Default)]
pub(crate) struct Blending {
    /// Made at the first hits, which set the blend radius.
    blend: Option<Blend>,
    /// The splats taken in so far, a bit each.
    seen: Vec<u32>,
    /// Splats taken in that the brush hasn't reached (only its reach
    /// around it has), with where they are on screen, filed by that in
    /// squares as wide as the brush radius: the stroke going on may reach
    /// them.
    waiting: CellMap<(i32, i32), Vec<(Placed, Vec2)>>,
    /// The stroke's segments the waiting splats were measured against.
    segments: usize,
    /// The stroke's hits as last read back.
    hits: Vec<u32>,
    /// Where taking them in goes on from, in words.
    cursor: usize,
}

impl PaintStroke {
    /// Hands a blend stroke its hits so far, to take in from the next
    /// frame on ([`Self::blend_step`]).
    pub(crate) fn blend_hits(&mut self, hits: &[u32]) {
        if let Some(blending) = &mut self.blending {
            blending.hits = hits.to_vec();
            blending.cursor = 0;
        }
    }

    /// Takes in a frame's share of a blend stroke's new hits (and the
    /// splats its new segments reach), and returns the blended colors of
    /// the splats whose average changed, for the preview.
    pub(crate) fn blend_step(&mut self, doc: &Document) -> (Vec<u32>, Vec<Vec3>) {
        let Some(mut blending) = self.blending.take() else {
            return Default::default();
        };
        let budget = SPLATS_PER_THREAD * rayon::current_num_threads().min(MAX_THREADS);
        let updated = blending.take_in(self, doc, budget);
        let colors = match &blending.blend {
            Some(blend) => self.preview_colors(blend, &updated, doc),
            None => Default::default(),
        };
        self.blending = Some(blending);
        colors
    }

    /// The colors the targets in `slots` of `blend` are blended toward, as
    /// the renderer evaluates SH colors toward the camera.
    fn preview_colors(
        &self,
        blend: &Blend,
        slots: &[u32],
        doc: &Document,
    ) -> (Vec<u32>, Vec<Vec3>) {
        // SH coefficients are in the layer's frame.
        let to_local: Vec<Mat3> = (0..doc.layers().len())
            .map(|l| Mat3::from_mat4(doc.layer_matrix(l)).inverse())
            .collect();
        let camera = self.camera;
        slots
            .par_iter()
            .filter_map(|&slot| {
                let (i, p) = blend.target(slot);
                let value = blend.values(slot)?;
                let toward = camera.forward.unwrap_or(p - camera.eye);
                let local = to_local[doc.layer_of()[i as usize] as usize] * toward;
                let dc = [value[0], value[1], value[2]];
                let d = local.normalize_or_zero();
                Some((i, blend::sh_color(dc, &value[3..], d, camera.sh_degree)))
            })
            .unzip()
    }

    /// The edit a finished blend stroke makes, with its last hits: each
    /// target moves toward its average by its brush weight times the
    /// strength.
    pub(crate) fn blend_edit(&mut self, hits: &[u32], doc: &Document) -> Option<Named> {
        let mut blending = self.blending.take()?;
        blending.hits = hits.to_vec();
        blending.cursor = 0;
        blending.take_in(self, doc, usize::MAX);
        let blend = blending.blend?;
        let brush = self.brush();
        let cloud = doc.splats();
        let n = cloud.sh_rest_count;
        let strength = self.paint.strength;
        let blended: Vec<(u32, [f32; 3], Vec<f32>)> = (0..blend.targets().len() as u32)
            .into_par_iter()
            .filter_map(|slot| {
                let (i, p) = blend.target(slot);
                let t = (brush.weight(p) * strength).clamp(0.0, 1.0);
                let value = blend.values(slot).filter(|_| t > 0.0)?;
                let k = i as usize;
                let own = Vec3::from(cloud.sh_dc[k]);
                let dc = own.lerp(Vec3::new(value[0], value[1], value[2]), t);
                let own_rest = &cloud.sh_rest[k * n..(k + 1) * n];
                let rest = own_rest
                    .iter()
                    .zip(&value[3..])
                    .map(|(a, b)| a + (b - a) * t);
                Some((i, dc.to_array(), rest.collect()))
            })
            .collect();
        if blended.is_empty() {
            return None;
        }
        let mut indices = Vec::with_capacity(blended.len());
        let mut dc = Vec::with_capacity(blended.len());
        let mut rest = Vec::with_capacity(blended.len() * n);
        for (i, d, r) in blended {
            indices.push(i);
            dc.push(d);
            rest.extend(r);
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

    /// The blend radius, world units: the brush radius at the middle pixel
    /// size (the median) of `splats`'.
    fn blend_radius(&self, splats: &[Placed]) -> f32 {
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
}

/// What a chunk of new hits holds: every one (sources), those the brush
/// reaches (targets), and those it may yet reach, with their screen squares
/// (waiting).
#[derive(Default)]
struct NewHits {
    sources: Vec<Placed>,
    targets: Vec<Placed>,
    waiting: Vec<((i32, i32), (Placed, Vec2))>,
}

impl Blending {
    /// Takes in about `budget` of the stroke's new hits: they feed the
    /// averages, and those the brush reaches (now, or as the stroke goes
    /// on) are blended. Returns the slots of the targets whose average was
    /// worked out (again).
    fn take_in(&mut self, stroke: &PaintStroke, doc: &Document, budget: usize) -> Vec<u32> {
        // Words of hits per task: enough splats to be worth a thread.
        const WORDS: usize = 1024;
        if self.seen.len() < self.hits.len() {
            self.seen.resize(self.hits.len(), 0);
        }
        // The words holding the next `budget` new hits.
        let start = self.cursor;
        let mut new = 0;
        while self.cursor < self.hits.len() && new < budget {
            new += (self.hits[self.cursor] & !self.seen[self.cursor]).count_ones() as usize;
            self.cursor += 1;
        }
        let hits = &self.hits[start..self.cursor];
        let matrices: Vec<Mat4> = (0..doc.layers().len())
            .map(|l| doc.layer_matrix(l))
            .collect();
        let brush = stroke.brush();
        let count = doc.states().len();
        let side = stroke.radius_px.max(1.0);
        let square = |px: Vec2| ((px.x / side).floor() as i32, (px.y / side).floor() as i32);
        let parts: Vec<NewHits> = hits
            .par_chunks(WORDS)
            .zip(self.seen[start..self.cursor].par_chunks_mut(WORDS))
            .enumerate()
            .map(|(chunk, (words, seen))| {
                let mut out = NewHits::default();
                for (k, (&word, seen)) in words.iter().zip(seen).enumerate() {
                    let mut bits = word & !*seen;
                    *seen |= word;
                    while bits != 0 {
                        let i = (start + chunk * WORDS + k) * 32 + bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        if i >= count || !doc.is_selectable(i) {
                            continue;
                        }
                        let m = &matrices[doc.layer_of()[i] as usize];
                        let placed = (
                            i as u32,
                            m.transform_point3(doc.splats().positions[i].into()),
                        );
                        out.sources.push(placed);
                        if !stroke.may_change(i, doc) {
                            continue;
                        }
                        if brush.weight(placed.1) > 0.0 {
                            out.targets.push(placed);
                        } else if let Some(px) = stroke.to_px(placed.1) {
                            out.waiting.push((square(px), (placed, px)));
                        }
                    }
                }
                out
            })
            .collect();
        let new = NewHits {
            sources: parts.iter().flat_map(|p| &p.sources).copied().collect(),
            targets: parts.iter().flat_map(|p| &p.targets).copied().collect(),
            waiting: parts.iter().flat_map(|p| &p.waiting).copied().collect(),
        };
        if self.blend.is_none() && !new.sources.is_empty() {
            let around = if new.targets.is_empty() {
                &new.sources
            } else {
                &new.targets
            };
            let radius = stroke.blend_radius(around);
            self.blend = Some(Blend::new(radius, doc.splats().sh_rest_count));
        }
        let Some(blend) = &mut self.blend else {
            return Vec::new();
        };
        blend.add_sources(doc.splats(), &new.sources);
        let mut targets = new.targets;
        for (sq, waiting) in new.waiting {
            self.waiting.entry(sq).or_default().push(waiting);
        }
        // The waiting splats the stroke's new segments reach: no other
        // segment reached them.
        let segments: Vec<(Vec2, Vec2)> = stroke.segments().collect();
        let fresh = segments.get(self.segments..).unwrap_or_default();
        let mut squares = CellMap::<(i32, i32), ()>::default();
        for &(a, b) in fresh {
            let (lo, hi) = (square(a.min(b) - side), square(a.max(b) + side));
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    squares.insert((x, y), ());
                }
            }
        }
        self.segments = segments.len();
        let reached: Vec<Vec<Placed>> = self
            .waiting
            .par_iter_mut()
            .filter(|(sq, _)| squares.contains_key(sq))
            .map(|(_, list)| {
                let mut reached = Vec::new();
                list.retain(|&(placed, px)| {
                    let near = fresh.iter().map(|&(a, b)| segment_distance(px, a, b));
                    let reach = brush.falloff(near.fold(f32::INFINITY, f32::min)) > 0.0;
                    if reach {
                        reached.push(placed);
                    }
                    !reach
                });
                reached
            })
            .collect();
        targets.extend(reached.into_iter().flatten());
        blend.add_targets(&targets);
        blend.update(budget)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gw_core::SplatCloud;
    use gw_core::encoding::rgb_to_sh_dc;
    use gw_core::paint::Paint;

    use super::*;
    use crate::StrokeCamera;

    /// A 60 × 60 grid of splats over NDC -0.9..0.9, red on the left and
    /// blue on the right, and a blend stroke down its middle (a 100 px
    /// viewport and an identity camera).
    fn scene() -> (Document, PaintStroke) {
        let side = 60;
        let mut cloud = SplatCloud::with_capacity(side * side, 9);
        for k in 0..side * side {
            let (u, v) = ((k % side) as f32, (k / side) as f32);
            let p = [
                u / side as f32 * 1.8 - 0.9,
                v / side as f32 * 1.8 - 0.9,
                0.5,
            ];
            cloud.positions.push(p);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(2.0);
            let c = if p[0] < 0.0 { Vec3::X } else { Vec3::Z };
            cloud.sh_dc.push(rgb_to_sh_dc(c));
            cloud.sh_rest.extend([0.05; 9]);
        }
        let stroke = PaintStroke {
            sample: false,
            paint: Paint {
                strength: 1.0,
                ..Default::default()
            },
            hardness: 0.5,
            masked: false,
            radius_px: 12.0,
            view_proj: Mat4::IDENTITY,
            viewport_px: Vec2::splat(100.0),
            points: vec![Vec2::new(50.0, 20.0), Vec2::new(50.0, 80.0)],
            camera: StrokeCamera::new(Mat4::IDENTITY, Mat4::IDENTITY, 3),
            blending: Some(Blending::default()),
        };
        (Document::new(cloud, "blend"), stroke)
    }

    /// The base colors a blend edit sets, by splat.
    fn set_colors(named: Named) -> HashMap<u32, [f32; 3]> {
        let Edit::SetSplats { splats, values } = named.edit else {
            panic!("not a SetSplats edit");
        };
        splats.into_iter().zip(values.sh_dc.unwrap()).collect()
    }

    #[test]
    fn hits_taken_in_a_little_a_frame_blend_as_all_at_once() {
        let (doc, mut at_once) = scene();
        let hits = vec![u32::MAX; doc.splats().len().div_ceil(32)];
        let whole = set_colors(at_once.blend_edit(&hits, &doc).unwrap());
        // The splats on the stroke, and none past its reach.
        assert!(whole.len() > 300 && whole.len() < 1800, "{}", whole.len());

        // Half the hits first, a few splats a frame, then the rest at the
        // end.
        let (_, mut frames) = scene();
        let half: Vec<u32> = (0..hits.len())
            .map(|k| if k % 2 == 0 { !0 } else { 0 })
            .collect();
        frames.blend_hits(&half);
        let mut blending = frames.blending.take().unwrap();
        let mut steps = 0;
        while blending.cursor < blending.hits.len() {
            blending.take_in(&frames, &doc, 37);
            steps += 1;
        }
        assert!(steps > 10, "{steps}");
        frames.blending = Some(blending);
        let in_frames = set_colors(frames.blend_edit(&hits, &doc).unwrap());

        assert_eq!(whole.len(), in_frames.len());
        for (i, dc) in &whole {
            let other = in_frames[i];
            let close = dc.iter().zip(other).all(|(a, b)| (a - b).abs() < 1e-4);
            assert!(close, "splat {i}: {dc:?} vs {other:?}");
        }
    }
}
