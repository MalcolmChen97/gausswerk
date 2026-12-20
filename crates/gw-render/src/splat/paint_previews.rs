//! Recording the paint previews' passes (`crate::blend`, `crate::stamp`)
//! for a frame's paint stroke.

use super::{FrameParams, GpuSplats, SplatRenderer};
use crate::blend::{BlendFrame, BlendGrid, PreviewInputs};
use crate::selection::{SelectFrame, SurfaceKey};
use crate::stamp::{StampFrame, StampGrid};

impl SplatRenderer {
    /// Records Blend's preview passes (`crate::blend`) if a paint stroke
    /// blends, and returns whether it did. A stroke that doesn't blend
    /// lets go of the table.
    pub(super) fn encode_blend(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
    ) -> bool {
        let preview = frame.paint_preview;
        let radius = preview.and_then(|p| p.blend);
        let Some(radius) = radius.filter(|r| r.is_finite() && *r > 0.0) else {
            splats.blend = None;
            return false;
        };
        let blend = BlendFrame {
            radius,
            view: frame.view,
            proj: frame.proj,
            degree: frame.max_sh_degree,
            only_selected: preview.is_some_and(|p| p.only_selected),
        };
        // (Taken out while `inputs` borrows the splats' buffers.)
        let grid = splats.blend.take();
        let inputs = preview_inputs(splats);
        let mut grid = grid.unwrap_or_else(|| BlendGrid::first(device, &self.blend, &inputs));
        let step = frame.selection.as_ref();
        let encoded = grid.encode(
            device,
            queue,
            encoder,
            &self.blend,
            &inputs,
            blend,
            step.is_some(),
            step.is_some_and(|s| s.begin),
        );
        let cells = step
            .is_some_and(|s| s.finish)
            .then(|| grid.read_cells(device, encoder, &inputs));
        splats.blend = Some(grid);
        if let Some(cells) = cells {
            splats.blend_cells = cells;
        }
        encoded
    }

    /// Records Stamp's preview passes (`crate::stamp`) if a paint stroke
    /// stamps, and returns whether it did. A stroke that doesn't stamp lets go
    /// of its cells; one whose cells don't fit ([`StampGrid::new`]) has no
    /// preview, and no cells for its edit. Stamp copies from the splats the
    /// selection's surface image shows, drawn here for `surface`'s key if it
    /// isn't yet (made only then: it copies the layer table).
    pub(super) fn encode_stamp(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        frame: &FrameParams,
        (select_frame, surface): (&SelectFrame<'_>, impl FnOnce() -> SurfaceKey),
    ) -> bool {
        let preview = frame.paint_preview;
        let Some(offset) = preview.and_then(|p| p.stamp).filter(|o| o.is_finite()) else {
            splats.stamp = None;
            return false;
        };
        let size = select_frame.size();
        self.draw_surface(device, encoder, splats, select_frame, surface());
        let ids = splats
            .selection
            .targets(device, &self.select, size)
            .ids
            .clone();
        let grid = splats.stamp.take().filter(|g| g.fits(size));
        let inputs = preview_inputs(splats);
        let made = || StampGrid::new(device, &self.blend.layout, &inputs, size);
        let Some(mut grid) = grid.or_else(made) else {
            return false;
        };
        let step = frame.selection.as_ref();
        let stamp = StampFrame {
            offset,
            view: frame.view,
            proj: frame.proj,
            viewport_px: frame.viewport_px,
            size,
            degree: frame.max_sh_degree,
            only_selected: preview.is_some_and(|p| p.only_selected),
            // A step says which layer the stroke hits; between steps, the
            // last one's.
            layer: step.map(|s| s.layer).or_else(|| grid.layer()).flatten(),
        };
        let encoded = grid.encode(
            queue,
            encoder,
            &self.stamp,
            &inputs,
            stamp,
            &ids,
            step.is_some(),
            step.is_some_and(|s| s.begin),
        );
        let cells = step
            .is_some_and(|s| s.finish)
            .then(|| grid.read_cells(device, encoder));
        splats.stamp = Some(grid);
        if let Some(cells) = cells {
            splats.stamp_cells = cells;
        }
        encoded
    }
}

/// The buffers the paint previews' passes read and write (`crate::blend`,
/// `crate::stamp`).
fn preview_inputs(splats: &GpuSplats) -> PreviewInputs<'_> {
    let selection = &splats.selection;
    PreviewInputs {
        layers: &splats.layers,
        centers: &splats.centers,
        sh: &splats.sh,
        state: &splats.state,
        hits: &selection.hits,
        count: splats.count,
        capacity: splats.capacity,
        sh_words: splats.sh_words,
        sh_degree: splats.sh_degree,
        hits_at: [
            selection.weights_at,
            selection.colors_at,
            selection.bases_at,
        ],
    }
}
