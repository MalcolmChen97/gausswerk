//! Built-in Gausswerk tools.

mod align_tool;
mod attribute_panel;
mod axes_editor;
mod bake_panel;
mod capture_panel;
mod clipboard_menu;
mod crop_tool;
mod decimate_panel;
mod edit_menu;
mod fill_panel;
mod formats;
mod lattice_tool;
mod layer_properties;
mod layers_panel;
mod level_tool;
mod lighting_panel;
mod measure_tool;
mod mesh_panel;
mod outliner_panel;
mod paint_tool;
mod primitives_panel;
mod selection_tools;
mod shell_panel;
mod similar_tool;
mod transform_tools;
pub mod view_menu;

use gw_plugin_api::{Plugin, Registry};

pub use align_tool::AlignTool;
pub use attribute_panel::AttributePanel;
pub use axes_editor::AxesEditor;
pub use bake_panel::BakePanel;
pub use capture_panel::CapturePanel;
pub use crop_tool::CropTool;
pub use decimate_panel::DecimatePanel;
pub use fill_panel::FillPanel;
pub use formats::GwProject;
pub use lattice_tool::LatticeTool;
pub use layers_panel::LayersPanel;
pub use level_tool::LevelTool;
pub use lighting_panel::LightingPanel;
pub use measure_tool::MeasureTool;
pub use mesh_panel::MeshPanel;
pub use outliner_panel::OutlinerPanel;
pub use paint_tool::PaintTool;
pub use primitives_panel::PrimitivesPanel;
pub use selection_tools::{BoxSelect, BrushSelect, LassoSelect};
pub use shell_panel::ShellPanel;
pub use similar_tool::SimilarSelect;
pub use transform_tools::{TransformKind, TransformPanel, TransformTool, orientation_row};

/// The built-in tools and panels, as one plugin.
pub struct BuiltIn;

impl Plugin for BuiltIn {
    fn name(&self) -> &str {
        "Built-in tools"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_tool(BoxSelect::default());
        registry.register_tool(BrushSelect::default());
        registry.register_tool(LassoSelect::default());
        registry.register_tool(SimilarSelect::default());
        registry.register_tool(TransformTool::new(TransformKind::Move));
        registry.register_tool(TransformTool::new(TransformKind::Rotate));
        registry.register_tool(TransformTool::new(TransformKind::Scale));
        registry.register_tool(AlignTool::default());
        registry.register_tool(CropTool::default());
        registry.register_tool(LatticeTool::default());
        registry.register_tool(PaintTool::default());
        registry.register_tool(MeasureTool::default());
        registry.register_tool(LevelTool::default());
        registry.register_panel(TransformPanel::default());
        registry.register_panel(LayersPanel::default());
        registry.register_panel(layer_properties::LayerProperties::default());
        registry.register_panel(AttributePanel::default());
        registry.register_panel(OutlinerPanel);
        registry.register_panel(PrimitivesPanel::default());
        registry.register_panel(FillPanel::default());
        registry.register_panel(DecimatePanel::default());
        registry.register_panel(BakePanel::default());
        registry.register_panel(MeshPanel::default());
        registry.register_panel(ShellPanel::default());
        registry.register_panel(LightingPanel::default());
        capture_panel::register(registry);
        formats::register(registry);
        // Listed first in the Edit menu, as registered first there.
        clipboard_menu::register(registry);
        edit_menu::register(registry);
        view_menu::register(registry);
    }
}
