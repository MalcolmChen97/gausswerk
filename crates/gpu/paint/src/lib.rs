//! What a paint stroke in progress makes of the splats it hit, drawn before
//! the document changes ([`PaintPreview`]). Painting and tinting are the
//! renderer's own recoloring ([`recolor`]). Blending ([`PaintPreview::blend`],
//! `blend`) and stamping ([`PaintPreview::stamp`], `stamp`) work out a color
//! for each splat, in passes the renderer runs before it shades them
//! ([`gw_render::splat::preview`]).
//!
//! What those colors came from is read back when the stroke ends, with its
//! hits ([`PaintPreviews::poll_finished_stroke`]), so that the tool's edit
//! makes what the preview showed.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod blend;
#[cfg(all(test, windows))]
mod fxc_tests;
mod passes;
mod stamp;
#[cfg(test)]
mod tests;

use glam::Vec2;
use gw_core::paint::{BlendCells, PaintMode, PaintPreview, StampCells};
use gw_render::splat::preview::{ColorGoal, PreviewStage, Recolor, SplatPreview};
use gw_render::{GpuSplats, SplatRenderer};

use self::blend::{BlendGrid, BlendPipelines, CellsReadback};
use self::stamp::{StampGrid, StampPipelines, StampReadback};

/// How the renderer draws the splats a stroke with `preview` hit: the
/// [`gw_render::FrameParams::recolor`] of a frame prepared with
/// [`PaintPreviews::of`].
pub fn recolor(preview: &PaintPreview) -> Recolor {
    let paint = &preview.paint;
    let (color, flatten) = (paint.color, paint.flatten);
    let goal = match paint.mode {
        PaintMode::Paint => ColorGoal::Color { color, flatten },
        PaintMode::Tint => ColorGoal::Tint { color, flatten },
    };
    let color = if preview.blend.is_some() || preview.stamp.is_some() {
        Some(ColorGoal::PerSplat)
    } else {
        paint.recolor.then_some(goal)
    };
    Recolor {
        strength: paint.strength,
        weighted: preview.hardness.is_some(),
        only_selected: preview.only_selected,
        color,
        opacity: paint.set_opacity.then_some(paint.opacity),
    }
}

/// A finished stroke, read back ([`PaintPreviews::poll_finished_stroke`]).
#[derive(Debug, Default)]
pub struct FinishedStroke {
    /// Bit `i % 32` of word `i / 32` is set if splat `i` was hit.
    pub hits: Vec<u32>,
    /// For a stroke whose preview blended ([`PaintPreview::blend`]), the
    /// cells its averages came from: `None` if the table had no room for all
    /// of them.
    pub blend: Option<BlendCells>,
    /// For a stroke whose preview stamped ([`PaintPreview::stamp`]), the
    /// cells it copied from: `None` if there was no room for a cell per pixel.
    pub stamp: Option<StampCells>,
}

/// The passes, and what they keep of the stroke in progress. One for a
/// viewport, held beside its renderer.
pub struct PaintPreviews {
    blend: BlendPipelines,
    stamp: StampPipelines,
    /// The [`GpuSplats::id`] the stroke is on.
    splats: u64,
    stroke: Stroke,
}

/// What's kept of a stroke, all of it for one upload of the splats.
#[derive(Default)]
struct Stroke {
    /// Blend's table while a stroke blends.
    blend: Option<BlendGrid>,
    /// The table of a finished blending stroke being read back, for its hits
    /// to wait for.
    blend_cells: Option<CellsReadback>,
    /// Stamp's cells while a stroke stamps.
    stamp: Option<StampGrid>,
    /// The cells of a finished stamping stroke being read back, as
    /// `blend_cells`.
    stamp_cells: Option<StampReadback>,
    /// A finished stroke's hits, read back while its cells are still being.
    hits: Option<Vec<u32>>,
}

impl PaintPreviews {
    pub fn new(device: &wgpu::Device, renderer: &SplatRenderer) -> Self {
        let layout = renderer.preview_layout();
        Self {
            blend: BlendPipelines::new(device, layout),
            stamp: StampPipelines::new(device, layout),
            splats: 0,
            stroke: Stroke::default(),
        }
    }

    /// The passes for this frame's `paint`, to give to
    /// [`SplatRenderer::prepare_previewed`]: in every frame, with `None`
    /// while no stroke paints, as they also start reading back a finished one.
    pub fn of(&mut self, paint: Option<PaintPreview>) -> impl SplatPreview + '_ {
        FramePreview {
            previews: self,
            paint,
        }
    }

    /// The last finished stroke on `splats`, once its hits
    /// ([`GpuSplats::poll_selection`], which this takes the place of) and what
    /// its preview worked out have been read back. Call every frame.
    pub fn poll_finished_stroke(
        &mut self,
        device: &wgpu::Device,
        splats: &mut GpuSplats,
    ) -> Option<FinishedStroke> {
        self.keep_for(splats.id());
        let stroke = &mut self.stroke;
        if stroke.hits.is_none() {
            stroke.hits = Some(splats.poll_selection(device)?);
        }
        let blend = match &mut stroke.blend_cells {
            Some(readback) => {
                let cells = readback.poll(device)?;
                stroke.blend_cells = None;
                cells
            }
            None => None,
        };
        let stamp = match &mut stroke.stamp_cells {
            Some(readback) => {
                let cells = readback.poll(device)?;
                stroke.stamp_cells = None;
                cells
            }
            None => None,
        };
        Some(FinishedStroke {
            hits: stroke.hits.take()?,
            blend,
            stamp,
        })
    }

    /// Lets go of a stroke on other splats than those `id` stands for.
    fn keep_for(&mut self, id: u64) {
        if self.splats != id {
            self.splats = id;
            self.stroke = Stroke::default();
        }
    }
}

/// [`PaintPreviews::of`].
struct FramePreview<'a> {
    previews: &'a mut PaintPreviews,
    paint: Option<PaintPreview>,
}

impl SplatPreview for FramePreview<'_> {
    fn encode(&mut self, stage: &mut PreviewStage<'_>) -> bool {
        self.previews.keep_for(stage.id());
        let stroke = &mut self.previews.stroke;
        if let Some(grid) = &mut stroke.blend {
            grid.start_readback();
        }
        if let Some(cells) = &mut stroke.blend_cells {
            cells.start();
        }
        if let Some(cells) = &mut stroke.stamp_cells {
            cells.start();
        }
        let radius = self.paint.and_then(|p| p.blend);
        let radius = radius.filter(|r| r.is_finite() && *r > 0.0);
        let offset = self.paint.and_then(|p| p.stamp).filter(|o| o.is_finite());
        let blended = stroke.encode_blend(&self.previews.blend, stage, radius);
        let stamped = stroke.encode_stamp(&self.previews.stamp, stage, offset);
        blended || stamped
    }
}

impl Stroke {
    /// Records Blend's passes if the stroke blends over `radius`, and
    /// returns whether it did. A stroke that doesn't lets go of the table.
    fn encode_blend(
        &mut self,
        passes: &BlendPipelines,
        stage: &mut PreviewStage<'_>,
        radius: Option<f32>,
    ) -> bool {
        let Some(radius) = radius else {
            self.blend = None;
            return false;
        };
        let grid = self
            .blend
            .get_or_insert_with(|| BlendGrid::first(passes, stage));
        let encoded = grid.encode(passes, stage, radius);
        if stage.frame.selection.as_ref().is_some_and(|s| s.finish) {
            self.blend_cells = grid.read_cells(stage);
        }
        encoded
    }

    /// Records Stamp's passes if the stroke stamps from `offset`, and returns
    /// whether it did. A stroke that doesn't lets go of its cells; one whose
    /// cells don't fit ([`StampGrid::new`]) has no preview, and no cells for
    /// its edit.
    fn encode_stamp(
        &mut self,
        passes: &StampPipelines,
        stage: &mut PreviewStage<'_>,
        offset: Option<Vec2>,
    ) -> bool {
        let Some(offset) = offset else {
            self.stamp = None;
            return false;
        };
        let size = stage.size();
        let grid = self.stamp.take().filter(|g| g.fits(size));
        let Some(mut grid) = grid.or_else(|| StampGrid::new(passes, stage)) else {
            return false;
        };
        let encoded = grid.encode(passes, stage, offset);
        if stage.frame.selection.as_ref().is_some_and(|s| s.finish) {
            self.stamp_cells = grid.read_cells(stage);
        }
        self.stamp = Some(grid);
        encoded
    }
}
