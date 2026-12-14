//! A Blend stroke: its blend radius, worked out from its first hits read
//! back while it goes on ([`Tool::receive_live_hits`]), which the preview
//! blends over ([`PaintPreview::blend`]), and its edit once it ends: every
//! splat it hit feeds the averages ([`Blend`]), and those the brush reached
//! move toward theirs, as the preview showed.
//!
//! [`Tool::receive_live_hits`]: gw_plugin_api::Tool::receive_live_hits
//! [`PaintPreview::blend`]: gw_core::paint::PaintPreview::blend

use glam::{Mat4, Vec3, Vec4};
use gw_core::paint::BlendCells;
use gw_core::{Document, Edit, Named, SplatValues};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

use crate::PaintStroke;
use crate::blend::{Blend, Blurred, cell_width};

/// A splat's index and world position.
pub(crate) type Placed = (u32, Vec3);

/// A blend stroke's state.
#[derive(Default)]
pub(crate) struct Blending {
    /// The blend radius, world units, once the first hits set it.
    radius: Option<f32>,
    /// The cells the preview's averages came from, once the stroke ended.
    pub(crate) cells: Option<BlendCells>,
}

impl Blending {
    pub(crate) fn radius(&self) -> Option<f32> {
        self.radius
    }
}

impl PaintStroke {
    /// Whether the stroke wants its hits so far: a blend's first ones set
    /// its radius, and it needs no more after.
    pub(crate) fn needs_live_hits(&self) -> bool {
        self.blending.as_ref().is_some_and(|b| b.radius.is_none())
    }

    /// Sets a blend stroke's radius from its hits so far, if it has none
    /// yet and they hold a splat. Returns whether it set it.
    pub(crate) fn learn_blend_radius(&mut self, hits: &[u32], doc: &Document) -> bool {
        if self.blending.as_ref().is_none_or(|b| b.radius.is_some()) {
            return false;
        }
        let radius = self.blend_radius_from(hits, doc);
        if let Some(blending) = &mut self.blending {
            blending.radius = radius;
        }
        radius.is_some()
    }

    /// The blend radius for hits `hits`: the brush radius at the middle
    /// pixel size (the median) of the splats the brush reaches among them
    /// (of all of them if it reaches none); `None` without any.
    fn blend_radius_from(&self, hits: &[u32], doc: &Document) -> Option<f32> {
        // A median needs a sample, not millions of splats: every few words
        // of hits, which (in Morton order) spreads it over the stroke.
        const SAMPLE: usize = 65_536;
        let count: usize = hits.par_iter().map(|w| w.count_ones() as usize).sum();
        let stride = count.div_ceil(SAMPLE).max(1);
        let sampled: Vec<u32> = hits
            .iter()
            .enumerate()
            .map(|(k, &w)| if k % stride == 0 { w } else { 0 })
            .collect();
        let splats = hit_splats(&sampled, doc);
        let brush = self.brush();
        let targets: Vec<Placed> = splats
            .par_iter()
            .filter(|&&(i, p)| self.may_change(i as usize, doc) && brush.weight(p) > 0.0)
            .copied()
            .collect();
        let around = if targets.is_empty() {
            &splats
        } else {
            &targets
        };
        let mut sizes: Vec<f32> = around
            .iter()
            .map(|&(_, p)| self.pixel_size(p))
            .filter(|s| s.is_finite() && *s > 0.0)
            .collect();
        if sizes.is_empty() {
            return None;
        }
        let middle = sizes.len() / 2;
        let size = *sizes.select_nth_unstable_by(middle, f32::total_cmp).1;
        Some((size * self.radius_px).max(1e-6))
    }

    /// The edit a finished blend stroke makes, with all its hits: each
    /// splat the brush reached moves toward its average by its brush
    /// weight times the strength.
    pub(crate) fn blend_edit(mut self, hits: &[u32], doc: &Document) -> Option<Named> {
        let blending = self.blending.as_mut()?;
        let (radius, cells) = (blending.radius, blending.cells.take());
        // A stroke that ended before its radius came takes it from all its hits.
        let radius = radius.or_else(|| self.blend_radius_from(hits, doc))?;
        let cloud = doc.splats();
        let n = cloud.sh_rest_count;
        let sources = hit_splats(hits, doc);
        let brush = self.brush();
        let strength = self.paint.strength;
        // The splats the brush reaches, and how far each moves.
        let (targets, amounts): (Vec<Placed>, Vec<f32>) = sources
            .par_iter()
            .filter(|&&(i, _)| self.may_change(i as usize, doc))
            .filter_map(|&(i, p)| {
                let t = (brush.weight(p) * strength).clamp(0.0, 1.0);
                (t > 0.0).then_some(((i, p), t))
            })
            .unzip();
        let points: Vec<Vec3> = targets.par_iter().map(|&(_, p)| p).collect();
        // The preview's cells if they're for these averages, which spares
        // summing every splat again (they differ from the CPU's by rounding:
        // the GPU holds SH coefficients as halves).
        let cells = cells.filter(|c| c.cell == cell_width(radius) && c.sh_rest_count == n);
        let blurred = match cells {
            Some(c) => Blurred::new(c.cell, 4 + n, &c.cells, c.sums),
            None => {
                let mut blend = Blend::new(radius, n);
                blend.add_sources(cloud, &sources);
                blend.blurred_for(&points)
            }
        };
        let averages = blurred.averages(&points);
        let stride = blurred.stride();
        // Those with an average (all but splats with nothing around).
        let moved: Vec<usize> = (0..targets.len())
            .into_par_iter()
            .filter(|&k| !averages[k * stride].is_nan())
            .collect();
        if moved.is_empty() {
            return None;
        }
        let indices: Vec<u32> = moved.par_iter().map(|&k| targets[k].0).collect();
        let dc: Vec<[f32; 3]> = moved
            .par_iter()
            .map(|&k| {
                let own = Vec3::from(cloud.sh_dc[targets[k].0 as usize]);
                let average = Vec3::from_slice(&averages[k * stride..]);
                own.lerp(average, amounts[k]).to_array()
            })
            .collect();
        let rest: Vec<f32> = moved
            .par_iter()
            .flat_map_iter(|&k| {
                let i = targets[k].0 as usize;
                let own = &cloud.sh_rest[i * n..(i + 1) * n];
                let average = &averages[k * stride + 3..(k + 1) * stride];
                let t = amounts[k];
                own.iter().zip(average).map(move |(a, b)| a + (b - a) * t)
            })
            .collect();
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

    /// World units a pixel spans at world position `p`.
    fn pixel_size(&self, p: Vec3) -> f32 {
        // Clip-space w is the depth for a perspective camera, 1 for an
        // orthographic one.
        let w = (self.view_proj * Vec4::from((p, 1.0))).w;
        2.0 * w / (self.viewport_px.y * self.proj_y).max(1e-6)
    }
}

/// The selectable splats among `hits` (a bit each), with their world
/// positions, in index order.
pub(crate) fn hit_splats(hits: &[u32], doc: &Document) -> Vec<Placed> {
    // Words of hits per task: enough splats to be worth a thread.
    const WORDS: usize = 1024;
    let matrices: Vec<Mat4> = (0..doc.layers().len())
        .map(|l| doc.layer_matrix(l))
        .collect();
    let count = doc.states().len();
    hits.par_chunks(WORDS)
        .enumerate()
        .flat_map_iter(|(chunk, words)| {
            let mut out = Vec::new();
            for (k, &word) in words.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = (chunk * WORDS + k) * 32 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if i >= count || !doc.is_selectable(i) {
                        continue;
                    }
                    let m = &matrices[doc.layer_of()[i] as usize];
                    out.push((
                        i as u32,
                        m.transform_point3(doc.splats().positions[i].into()),
                    ));
                }
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use glam::Vec2;
    use gw_core::SplatCloud;
    use gw_core::encoding::rgb_to_sh_dc;
    use gw_core::paint::Paint;

    use super::*;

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
            proj_y: 1.0,
            blending: Some(Blending::default()),
            stamping: None,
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
    fn the_first_hits_set_the_radius_the_edit_blends_over() {
        let (doc, mut stroke) = scene();
        let hits = vec![u32::MAX; doc.splats().len().div_ceil(32)];
        // No hits yet: no radius.
        assert!(!stroke.learn_blend_radius(&[0; 113], &doc));
        // A pixel spans 0.02 at any depth here: 12 px is 0.24.
        assert!(stroke.learn_blend_radius(&hits[..20], &doc));
        let radius = stroke.blending.as_ref().unwrap().radius().unwrap();
        assert!((radius - 0.24).abs() < 1e-4, "{radius}");
        // Set once.
        assert!(!stroke.learn_blend_radius(&hits, &doc));

        // The splats on the stroke, and none past its reach.
        let blended = set_colors(stroke.blend_edit(&hits, &doc).unwrap());
        assert!(
            blended.len() > 300 && blended.len() < 1800,
            "{}",
            blended.len()
        );
        // A stroke that ended before its radius came blends all the same.
        let (_, quick) = scene();
        let same = set_colors(quick.blend_edit(&hits, &doc).unwrap());
        assert_eq!(same.len(), blended.len());
    }
}
