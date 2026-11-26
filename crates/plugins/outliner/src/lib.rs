//! The Outliner: the node hierarchy of the active mesh layer (as in a glTF
//! file), with each node's visibility.

use gw_core::mesh::MeshScene;
use gw_core::{Layer, LayerContent, SetLayer};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, gw_core};
use gw_plugin_kit::widgets;

/// The Outliner plugin.
pub struct OutlinerPlugin;

impl gw_plugin_api::Plugin for OutlinerPlugin {
    fn name(&self) -> &str {
        "Outliner"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(OutlinerPanel);
    }
}

#[derive(Default)]
pub struct OutlinerPanel;

impl OutlinerPanel {
    /// Runs a [`SetLayer`] that gives layer `index` the node tree `scene`.
    fn set_scene(ctx: &mut EditorContext<'_>, index: usize, name: &str, scene: MeshScene) {
        let old = ctx.document().layers()[index].clone();
        let new = Layer {
            content: LayerContent::Mesh(scene),
            ..old.clone()
        };
        if old != new {
            ctx.execute(SetLayer {
                name: name.into(),
                index,
                old,
                new,
            });
        }
    }

    /// Draws `node` and its children; returns a node whose visibility was
    /// toggled, if any.
    fn node_ui(ui: &mut egui::Ui, scene: &MeshScene, node: usize, layer: usize) -> Option<usize> {
        let n = &scene.nodes[node];
        let mut toggled = None;
        let row = |ui: &mut egui::Ui, toggled: &mut Option<usize>| {
            let mut visible = n.visible;
            if ui
                .checkbox(&mut visible, "")
                .on_hover_text("Show or hide this node and its children")
                .changed()
            {
                *toggled = Some(node);
            }
            let text = egui::RichText::new(&n.name);
            let label = ui.label(if n.visible { text } else { text.weak() });
            if let Some(mesh) = &n.mesh {
                let triangles: usize = mesh.primitives.iter().map(|p| p.triangle_count()).sum();
                let materials: Vec<&str> = mesh
                    .primitives
                    .iter()
                    .map(|p| p.material.name.as_str())
                    .filter(|m| !m.is_empty())
                    .collect();
                let mut hover = format!(
                    "Mesh {:?}: {} triangles",
                    mesh.name,
                    widgets::format_count(triangles)
                );
                if !materials.is_empty() {
                    hover += &format!("\nMaterials: {}", materials.join(", "));
                }
                label.on_hover_text(hover);
                ui.label(egui::RichText::new("⏶").weak().small());
            }
        };
        let children: Vec<usize> = scene.children(Some(node)).collect();
        if children.is_empty() {
            ui.horizontal(|ui| {
                // Line up with the rows that have an expand arrow.
                ui.add_space(ui.spacing().indent);
                row(ui, &mut toggled);
            });
        } else {
            let id = ui.make_persistent_id(("outliner", layer, node));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| row(ui, &mut toggled))
                .body(|ui| {
                    for child in children {
                        toggled = toggled.or(Self::node_ui(ui, scene, child, layer));
                    }
                });
        }
        toggled
    }
}

impl Panel for OutlinerPanel {
    fn title(&self) -> &str {
        "Outliner"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::TREE_STRUCTURE
    }

    fn hint(&self) -> Option<&str> {
        Some("The mesh layers' node trees")
    }

    fn keywords(&self) -> &[&str] {
        &["tree", "hierarchy", "nodes", "meshes"]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Scene
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document().active_layer();
        let layer = &ctx.document().layers()[index];
        let Some(scene) = layer.mesh_scene() else {
            ui.label(egui::RichText::new("Make a mesh layer active to see its parts.").weak());
            return;
        };
        let stats = scene.stats();
        ui.label(format!(
            "{}: {} nodes, {} meshes, {} triangles",
            layer.name,
            widgets::format_count(scene.nodes.len()),
            widgets::format_count(stats.meshes),
            widgets::format_count(stats.triangles)
        ));
        let hidden = scene.nodes.iter().filter(|n| !n.visible).count();
        if ui
            .add_enabled(hidden > 0, egui::Button::new("Show all"))
            .on_disabled_hover_text("No node is hidden.")
            .clicked()
        {
            let mut shown = scene.clone();
            for node in &mut shown.nodes {
                node.visible = true;
            }
            Self::set_scene(ctx, index, "Show All Nodes", shown);
            return;
        }
        ui.separator();
        let mut toggled = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for root in scene.children(None) {
                    toggled = toggled.or(Self::node_ui(ui, scene, root, index));
                }
            });
        if let Some(node) = toggled {
            let mut changed = scene.clone();
            let visible = !changed.nodes[node].visible;
            changed.nodes[node].visible = visible;
            let name = if visible { "Show Node" } else { "Hide Node" };
            Self::set_scene(ctx, index, name, changed);
        }
    }
}
