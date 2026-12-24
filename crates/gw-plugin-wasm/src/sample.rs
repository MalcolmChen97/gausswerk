//! What's selected, at a few points of it (`document.sample-selection`).

use gw_plugin_api::gw_core::primitive::SelectionSample;

use crate::bindings::gausswerk::plugin::host::HostSelectionSample;
use crate::bindings::gausswerk::plugin::types::Rgb;
use crate::engine::{self, Resource};
use crate::host::State;

/// The most points a sample has.
pub(crate) const MAX_POINTS: u32 = 1 << 16;

impl HostSelectionSample for State {
    fn positions(&mut self, sample: Resource<SelectionSample>) -> engine::Result<Vec<f32>> {
        let points = &self.table.get(&sample)?.positions;
        Ok(points.iter().flat_map(|p| p.to_array()).collect())
    }

    fn colors(&mut self, sample: Resource<SelectionSample>) -> engine::Result<Vec<f32>> {
        let colors = &self.table.get(&sample)?.colors;
        Ok(colors.iter().flat_map(|c| c.to_array()).collect())
    }

    fn mean_color(&mut self, sample: Resource<SelectionSample>) -> engine::Result<Rgb> {
        Ok(self.table.get(&sample)?.mean_color.into())
    }

    fn splat_size(&mut self, sample: Resource<SelectionSample>) -> engine::Result<f32> {
        Ok(self.table.get(&sample)?.median_size)
    }

    fn drop(&mut self, sample: Resource<SelectionSample>) -> engine::Result<()> {
        self.table.delete(sample)?;
        Ok(())
    }
}
