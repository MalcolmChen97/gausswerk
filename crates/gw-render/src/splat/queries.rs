//! Reading back what the GPU works out about a cloud: selections, picks,
//! histograms of its attributes and plugins' per-splat values.

use gw_core::ShaderValues;
use gw_core::attributes::{HistogramRequest, Histograms};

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

impl GpuSplats {
    /// The hit bitset of the last finished selection, once it has been read
    /// back (usually a frame or two after it finished). Call every frame.
    pub fn poll_selection(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        self.selection.poll(device)
    }

    /// The hits so far of the live stroke in progress
    /// ([`crate::SelectionRequest::live`]), every few frames while it lasts
    /// (each a frame or two old). Call every frame.
    pub fn poll_live_selection(&mut self, device: &wgpu::Device) -> Option<Vec<u32>> {
        self.selection.poll_live(device)
    }

    /// Gives the splats a paint stroke hit colors of their own, which its
    /// preview mixes toward when it has
    /// [`gw_core::paint::PaintPreview::per_splat_colors`]: `colors[k]` for
    /// splat `splats[k]`, an SH color as the shader evaluates it (toward the
    /// camera, before the layer's color adjustment). Until the stroke's
    /// next one begins; call after its first step was drawn.
    pub fn set_paint_colors(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        splats: &[u32],
        colors: &[[f32; 3]],
    ) {
        self.selection
            .set_paint_colors(device, queue, splats, colors);
        // Shaded again: the projection is kept while nothing it reads changes.
        self.projected_for = None;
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
