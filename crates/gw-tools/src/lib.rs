//! Built-in Gausswerk tools.

mod lattice_tool;
mod layers_panel;
mod selection_tools;
mod transform_tools;

use gw_plugin_api::Registry;

pub use lattice_tool::LatticeTool;
pub use layers_panel::LayersPanel;
pub use selection_tools::{BoxSelect, BrushSelect};
pub use transform_tools::{TransformKind, TransformPanel, TransformTool};

pub fn register_all(registry: &mut Registry) {
    registry.register_tool(BoxSelect::default());
    registry.register_tool(BrushSelect::default());
    registry.register_tool(TransformTool::new(TransformKind::Move));
    registry.register_tool(TransformTool::new(TransformKind::Rotate));
    registry.register_tool(TransformTool::new(TransformKind::Scale));
    registry.register_tool(LatticeTool::default());
    registry.register_panel(TransformPanel::default());
    registry.register_panel(LayersPanel::default());
}
