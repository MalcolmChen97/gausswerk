//! Reading back what the GPU works out about a cloud: selections, picks,
//! histograms of its attributes and plugins' per-splat values.

use gw_core::ShaderValues;
use gw_core::attributes::{HistogramRequest, Histograms};
use gw_core::paint::{BlendCells, StampCells};

use super::{GpuSplats, SplatRenderer};
use crate::filter::{self, FilterInputs};
use crate::values::SplatValues;

impl SplatRenderer {
    /// Records counting histograms of every attribute over the selectable
    /// splats of `layer` (every layer's for `None`; `gw_core::attributes`), to be read back with
    /// [`GpuSplats::poll_histograms`]. Ignored while the last ones are still
    /// being read back. Call after [`SplatRenderer::prepare`], which writes
    /// the layer table this uses.
    pub fn histograms(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        request: &HistogramRequest,
        layer: Option<u16>,
    ) {
        let layout = splats.layout();
        splats.attributes.encode_histograms(
            queue,
            encoder,
            &self.attributes,
            (request, layer),
            layout,
        );
    }

    /// Records working out `shader`'s value for every splat, to be read back
    /// with [`GpuSplats::poll_values`]. Returns `false` (and records
    /// nothing) while the last values are still being read back. Call after
    /// [`SplatRenderer::prepare`], which writes the layer table this uses.
    pub fn values(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        splats: &mut GpuSplats,
        shader: &ShaderValues,
    ) -> bool {
        if splats.values.is_some() {
            return false;
        }
        if splats.count == 0 {
            // Still checked, so a broken shader says so on an empty scene too.
            let answer = filter::check_values(&shader.source).map(|()| Vec::new());
            splats.values = Some(SplatValues::answered(device, answer));
            return true;
        }
        let mut values = SplatValues::new(device, splats.count);
        let inputs = FilterInputs {
            centers: &splats.centers,
            covs: &splats.covs,
            sh: &splats.sh,
            state: &splats.state,
            layers: &splats.layers,
            output: values.output(),
        };
        let layout = splats.layout();
        match self
            .filters
            .encode_values(device, queue, encoder, shader, inputs, layout)
        {
            Ok(()) => values.copy(encoder),
            Err(e) => values = SplatValues::answered(device, Err(e)),
        }
        splats.values = Some(values);
        true
    }
}

/// A finished stroke, read back ([`GpuSplats::poll_finished_stroke`]).
#[derive(Debug, Default)]
pub struct FinishedStroke {
    /// Bit `i % 32` of word `i / 32` is set if splat `i` was hit.
    pub hits: Vec<u32>,
    /// For a stroke whose preview blended
    /// ([`gw_core::paint::PaintPreview::blend`]), the cells its averages
    /// came from: `None` if the table had no room for all of them.
    pub blend: Option<BlendCells>,
    /// For a stroke whose preview stamped
    /// ([`gw_core::paint::PaintPreview::stamp`]), the cells it copied from:
    /// `None` if the renderer had no room for a cell per pixel.
    pub stamp: Option<StampCells>,
}

impl GpuSplats {
    /// The hit bitset of the last finished selection, once it has been read
    /// back (usually a frame or two after it finished). Call every frame.
    pub fn poll_selection(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        self.poll_finished_stroke(device).map(|done| done.hits)
    }

    /// [`Self::poll_selection`], with what a stroke's paint preview
    /// worked out, read back with its hits. Call every frame.
    pub fn poll_finished_stroke(&mut self, device: &wgpu::Device) -> Option<FinishedStroke> {
        if self.finished_hits.is_none() {
            self.finished_hits = Some(self.selection.poll(device)?);
        }
        let blend = match &mut self.blend_cells {
            Some(readback) => {
                let cells = readback.poll(device)?;
                self.blend_cells = None;
                cells
            }
            None => None,
        };
        let stamp = match &mut self.stamp_cells {
            Some(readback) => {
                let cells = readback.poll(device)?;
                self.stamp_cells = None;
                cells
            }
            None => None,
        };
        Some(FinishedStroke {
            hits: self.finished_hits.take()?,
            blend,
            stamp,
        })
    }

    /// The hits so far of the live stroke in progress
    /// ([`crate::SelectionRequest::live`]), every few frames while it lasts
    /// (each a frame or two old). Call every frame.
    pub fn poll_live_selection(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        self.selection.poll_live(device)
    }

    /// Once a pick ([`super::FrameParams::pick`]) has been read back: the view-space
    /// depth of what's seen at that pixel, or `Some(None)` if nothing solid is
    /// there. Call every frame.
    pub fn poll_pick(&mut self, device: &wgpu::Device) -> Option<Option<f32>> {
        self.pick.poll(device)
    }

    /// The histograms asked for with [`SplatRenderer::histograms`], once
    /// they have been read back. Call every frame.
    pub fn poll_histograms(&mut self, device: &wgpu::Device) -> Option<Histograms> {
        self.attributes.poll(device)
    }

    /// Whether histograms are still being counted or read back.
    pub fn histograms_pending(&self) -> bool {
        self.attributes.busy()
    }

    /// The values asked for with [`SplatRenderer::values`], once they have
    /// been read back: one per splat (NaN for those not asked about), or
    /// why the shader didn't compile. Call every frame.
    pub fn poll_values(&mut self, device: &wgpu::Device) -> Option<Result<Vec<f32>, String>> {
        let answer = self.values.as_mut()?.poll(device, self.count)?;
        self.values = None;
        Some(answer)
    }

    /// Whether values are being worked out or read back.
    pub fn values_pending(&self) -> bool {
        self.values.is_some()
    }
}
