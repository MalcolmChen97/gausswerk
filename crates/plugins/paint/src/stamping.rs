//! A Stamp stroke: each splat the brush reaches moves toward the colors of
//! another splat, its source, seen a fixed offset away on screen, as the
//! preview showed it ([`PaintPreview::stamp`]). The renderer finds the
//! sources, in cells across the viewport: when the stroke ends, they come
//! back ([`Tool::receive_stamp_cells`]), and the edit looks each splat's
//! source up in them.
//!
//! [`PaintPreview::stamp`]: gw_core::paint::PaintPreview::stamp
//! [`Tool::receive_stamp_cells`]: gw_plugin_api::Tool::receive_stamp_cells

use glam::{Vec2, Vec3};
use gw_core::paint::StampCells;
use gw_core::{Document, Edit, Named, SplatValues};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

use crate::PaintStroke;
use crate::blending::hit_splats;

/// Why a finished stamp stroke makes no edit.
#[derive(Debug, PartialEq)]
pub(crate) enum NoStamp {
    /// The renderer had no cells for it
    /// ([`gw_plugin_api::Tool::receive_stamp_cells`]).
    NoCells,
    /// Where it copies from was outside the view for every splat the brush
    /// reached: the cells hold only what the view shows.
    OffView,
    /// Nothing to change.
    Nothing,
}

impl NoStamp {
    /// What Paint says about it, if anything.
    pub(crate) fn message(&self) -> Option<&'static str> {
        match self {
            Self::NoCells => {
                Some("Stamp copied nothing: the view is too large for the GPU's cells.")
            }
            Self::OffView => Some("Stamp copied nothing: where it copies from left the view."),
            Self::Nothing => None,
        }
    }
}

/// A stamp stroke's state.
pub(crate) struct Stamping {
    /// From a splat to its source on screen, viewport pixels.
    pub(crate) offset: Vec2,
    /// The cells the preview copied from, once the stroke ended.
    pub(crate) cells: Option<StampCells>,
    /// Where the brush's center copies from is outside the view now
    /// (nothing is copied there): said once each time it leaves.
    pub(crate) off_view: bool,
}

impl PaintStroke {
    /// The edit a finished stamp stroke makes, with all its hits: each
    /// splat the brush reached that has a source moves toward the source's
    /// SH coefficients by its brush weight times the strength.
    pub(crate) fn stamp_edit(mut self, hits: &[u32], doc: &Document) -> Result<Named, NoStamp> {
        let stamping = self.stamping.as_mut().ok_or(NoStamp::Nothing)?;
        let offset = stamping.offset;
        let cells = stamping.cells.take().ok_or(NoStamp::NoCells)?;
        let cloud = doc.splats();
        let n = cloud.sh_rest_count;
        let brush = self.brush();
        let strength = self.paint.strength;
        // Each splat the brush reaches: its index, where it copies from
        // and how far it moves.
        let reached: Vec<(usize, Vec2, f32)> = hit_splats(hits, doc)
            .par_iter()
            .filter(|&&(i, _)| self.may_change(i as usize, doc))
            .filter_map(|&(i, p)| {
                let t = (brush.weight(p) * strength).clamp(0.0, 1.0);
                (t > 0.0).then_some((i as usize, self.to_px(p)? + offset, t))
            })
            .collect();
        if !reached.is_empty() && !reached.par_iter().any(|&(_, at, _)| self.in_view(at)) {
            return Err(NoStamp::OffView);
        }
        // Each splat that moves: its index, its source's and how far.
        let moved: Vec<(usize, usize, f32)> = reached
            .par_iter()
            .filter_map(|&(i, at, t)| {
                let source = cells.source_at(at)? as usize;
                (source < cloud.len()).then_some((i, source, t))
            })
            .collect();
        if moved.is_empty() {
            return Err(NoStamp::Nothing);
        }
        let indices: Vec<u32> = moved.iter().map(|&(i, ..)| i as u32).collect();
        let dc: Vec<[f32; 3]> = moved
            .par_iter()
            .map(|&(i, s, t)| {
                let own = Vec3::from(cloud.sh_dc[i]);
                own.lerp(Vec3::from(cloud.sh_dc[s]), t).to_array()
            })
            .collect();
        let rest: Vec<f32> = moved
            .par_iter()
            .flat_map_iter(|&(i, s, t)| {
                let own = &cloud.sh_rest[i * n..(i + 1) * n];
                let source = &cloud.sh_rest[s * n..(s + 1) * n];
                own.iter().zip(source).map(move |(a, b)| a + (b - a) * t)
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
        Ok(Named::new("Stamp", edit, doc))
    }
}

#[cfg(test)]
mod tests {
    use glam::Mat4;
    use gw_core::SplatCloud;
    use gw_core::encoding::rgb_to_sh_dc;
    use gw_core::paint::Paint;

    use super::*;

    /// A 60 × 60 grid of splats over NDC -0.9..0.9 (a 100 px viewport and
    /// an identity camera), red on the left and blue on the right, with a
    /// stamp stroke down the red side copying from `offset` pixels away.
    fn scene(offset: Vec2) -> (Document, PaintStroke) {
        let side = 60;
        let mut cloud = SplatCloud::with_capacity(side * side, 3);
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
            let (c, rest) = if p[0] < 0.0 {
                (Vec3::X, 0.1)
            } else {
                (Vec3::Z, -0.1)
            };
            cloud.sh_dc.push(rgb_to_sh_dc(c));
            cloud.sh_rest.extend([rest; 3]);
        }
        let stroke = PaintStroke {
            sample: false,
            paint: Paint {
                strength: 1.0,
                ..Default::default()
            },
            hardness: 1.0,
            masked: false,
            radius_px: 6.0,
            view_proj: Mat4::IDENTITY,
            viewport_px: Vec2::splat(100.0),
            points: vec![Vec2::new(25.0, 20.0), Vec2::new(25.0, 80.0)],
            proj_y: 1.0,
            blending: None,
            stamping: Some(Stamping {
                offset,
                cells: None,
                off_view: false,
            }),
        };
        (Document::new(cloud, "stamp"), stroke)
    }

    /// Cells as the renderer would fill them for `doc`, with each splat
    /// seen at its center's pixel alone (all at the same depth: the first).
    fn cells(doc: &Document, stroke: &PaintStroke) -> StampCells {
        let mut splats = vec![u32::MAX; 100 * 100];
        for (i, p) in doc.splats().positions.iter().enumerate() {
            let c = stroke.to_px(Vec3::from(*p)).unwrap().floor();
            let cell = &mut splats[c.y as usize * 100 + c.x as usize];
            *cell = (*cell).min(i as u32);
        }
        StampCells {
            size: [100, 100],
            splats,
            ..Default::default()
        }
    }

    fn edit_values(named: Named) -> (Vec<u32>, SplatValues) {
        let Edit::SetSplats { splats, values } = named.edit else {
            panic!("not a SetSplats edit");
        };
        (splats, values)
    }

    #[test]
    fn a_stamp_copies_the_colors_at_its_offset() {
        let (doc, mut stroke) = scene(Vec2::new(50.0, 0.0));
        let hits = vec![u32::MAX; doc.splats().len().div_ceil(32)];
        let cells = cells(&doc, &stroke);
        stroke.stamping.as_mut().unwrap().cells = Some(cells.clone());
        let (splats, values) = edit_values(stroke.stamp_edit(&hits, &doc).unwrap());
        // The splats along the stroke, red ones, become blue, their
        // view-dependent color too.
        assert!(splats.len() > 100, "{}", splats.len());
        let blue = rgb_to_sh_dc(Vec3::Z);
        for (k, &i) in splats.iter().enumerate() {
            assert!(doc.splats().positions[i as usize][0] < 0.0);
            assert_eq!(values.sh_dc.as_ref().unwrap()[k], blue);
            assert_eq!(
                values.sh_rest.as_ref().unwrap()[3 * k..3 * k + 3],
                [-0.1; 3]
            );
        }

        // From off the viewport: nothing to copy, and Paint says why.
        // Without the cells: nothing to edit.
        let (doc, mut stroke) = scene(Vec2::new(-80.0, 0.0));
        stroke.stamping.as_mut().unwrap().cells = Some(cells);
        assert_eq!(stroke.stamp_edit(&hits, &doc).err(), Some(NoStamp::OffView));
        let (doc, stroke) = scene(Vec2::new(50.0, 0.0));
        assert_eq!(stroke.stamp_edit(&hits, &doc).err(), Some(NoStamp::NoCells));
    }
}
