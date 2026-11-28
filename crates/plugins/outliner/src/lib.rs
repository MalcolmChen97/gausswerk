//! The Outliner: the node hierarchy of the active mesh layer (as in a glTF
//! file), with each node's visibility, and the transform of the node picked
//! there or in the viewport (with the Transform Nodes tool, `tool.rs`).

mod node;
mod tool;

use gw_core::mesh::MeshScene;
use gw_core::{Layer, LayerContent, SetLayer, Trs};
use gw_plugin_api::egui;
use gw_plugin_api::glam::Mat4;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, gw_core};
use gw_plugin_kit::trs::{TrsFields, gizmo_fields, trs_fields};
use gw_plugin_kit::widgets;

use node::{NodeRef, Shared};

/// The Outliner plugin.
pub struct OutlinerPlugin;

impl gw_plugin_api::Plugin for OutlinerPlugin {
    fn name(&self) -> &str {
        "Outliner"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        let picked = Shared::default();
        registry.register_panel(OutlinerPanel {
            picked: Shared::clone(&picked),
            edit: None,
            fields_height: 0.0,
        });
        registry.register_tool(tool::NodeTool::new(picked));
    }
}

/// The tree, and under it the transform of the node picked there or in the
/// viewport. The fields are here rather than in Properties: Properties is
/// about what's selected in the viewport, which a picked node isn't, and
/// the tree shows its pick (for the active layer only, as the fields).
pub struct OutlinerPanel {
    picked: Shared,
    /// The picked node's transform being edited in the fields: previewed
    /// until the edit ends, then one undo step.
    edit: Option<(NodeRef, TrsFields)>,
    /// The fields' height in the last frame, which the tree leaves them.
    fields_height: f32,
}

/// The least height the tree keeps for itself when the card is too short
/// for it and the fields.
const MIN_TREE_HEIGHT: f32 = 60.0;

/// What a row asks for when it's clicked.
#[derive(Clone, Copy)]
enum RowAction {
    Toggle(usize),
    Pick(usize),
}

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

    /// Draws `node` and its children; returns what a click on one asked
    /// for, if any. `picked`: the picked node of this layer, and with
    /// `reveal`, the rows above it are unfolded and it's scrolled to.
    fn node_ui(
        ui: &mut egui::Ui,
        scene: &MeshScene,
        node: usize,
        layer: usize,
        picked: Option<usize>,
        reveal: &[usize],
    ) -> Option<RowAction> {
        let n = &scene.nodes[node];
        let mut action = None;
        let row = |ui: &mut egui::Ui, action: &mut Option<RowAction>| {
            let mut visible = n.visible;
            if ui
                .checkbox(&mut visible, "")
                .on_hover_text("Show or hide this node and its children")
                .changed()
            {
                *action = Some(RowAction::Toggle(node));
            }
            let text = egui::RichText::new(&n.name);
            let is_picked = picked == Some(node);
            let label = ui.selectable_label(is_picked, if n.visible { text } else { text.weak() });
            if is_picked && reveal.contains(&node) {
                label.scroll_to_me(Some(egui::Align::Center));
            }
            if label.clicked() {
                *action = Some(RowAction::Pick(node));
            }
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
                row(ui, &mut action);
            });
        } else {
            let id = ui.make_persistent_id(("outliner", layer, node));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                false,
            );
            if reveal.contains(&node) && picked != Some(node) {
                state.set_open(true);
            }
            state.show_header(ui, |ui| row(ui, &mut action)).body(|ui| {
                for child in children {
                    let a = Self::node_ui(ui, scene, child, layer, picked, reveal);
                    action = action.or(a);
                }
            });
        }
        action
    }

    /// The picked node's transform relative to its parent: fields that the
    /// Transform Nodes tool's gizmo drives while it drags.
    fn node_fields(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, picked: NodeRef) {
        let layer = ctx.document().layers()[picked.layer].clone();
        let Some(scene) = layer.mesh_scene() else {
            return;
        };
        let local = scene.nodes[picked.node].local;
        let gizmo = ui
            .horizontal(|ui| {
                ui.label(egui::RichText::new(&scene.nodes[picked.node].name).strong())
                    .on_hover_text("Its transform, relative to its parent node");
                ui.button("Gizmo")
                    .on_hover_text(
                        "Move, rotate or scale it in the viewport (Transform Nodes tool)",
                    )
                    .clicked()
            })
            .inner;
        if gizmo {
            ctx.set_tool(Some("Transform Nodes"));
        }
        let dragged = self.picked.borrow().dragged;
        if let Some(local) = dragged {
            self.edit = None;
            let uniform = ctx.transform().uniform_scale;
            gizmo_fields(ui, TrsFields::from_trs(Trs::from_matrix(local)), uniform);
        } else {
            self.edited_fields(ui, ctx, picked, &layer, local);
        }
        // No Reset: an imported node's transform is where its file put it
        // (a wheel on its axle), not the identity, and undo puts it back.
    }

    /// The fields of node `picked` of `layer`, whose transform is `local`:
    /// its edits are previewed while a field is dragged or typed in, then
    /// made one undo step.
    fn edited_fields(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        picked: NodeRef,
        layer: &Layer,
        local: Mat4,
    ) {
        let mut fields = self
            .edit
            .filter(|(n, _)| *n == picked)
            .map_or_else(|| TrsFields::from_trs(Trs::from_matrix(local)), |(_, f)| f);
        let (changed, active) = trs_fields(ui, &mut fields, &mut ctx.transform_mut().uniform_scale);
        if changed {
            self.edit = Some((picked, fields));
        }
        if let Some((n, fields)) = self.edit.filter(|(n, _)| *n == picked) {
            let new = node::with_local(layer, n.node, fields.to_trs().matrix());
            if active {
                ctx.preview_layer(n.layer, new);
            } else {
                self.edit = None;
                if new != *layer {
                    ctx.execute(SetLayer {
                        name: "Transform Node".into(),
                        index: n.layer,
                        old: layer.clone(),
                        new,
                    });
                }
            }
        }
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
        Some("The mesh layers' node trees, and the transform of the node picked there")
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
        let hidden = scene.nodes.iter().filter(|n| !n.visible).count();
        // One row, wrapped when the card is narrow, to leave the tree and
        // the fields the height.
        let show_all = ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{}: {} nodes, {} meshes, {} triangles",
                layer.name,
                widgets::format_count(scene.nodes.len()),
                widgets::format_count(stats.meshes),
                widgets::format_count(stats.triangles)
            ));
            ui.add_enabled(hidden > 0, egui::Button::new("Show all"))
                .on_disabled_hover_text("No node is hidden.")
                .clicked()
        });
        if show_all.inner {
            let mut shown = scene.clone();
            for node in &mut shown.nodes {
                node.visible = true;
            }
            Self::set_scene(ctx, index, "Show All Nodes", shown);
            return;
        }
        // The picked node, if it's this layer's.
        let picked = self
            .picked
            .borrow()
            .node
            .filter(|n| n.layer == index && n.layer(ctx.document()).is_some());
        // The picked node and the nodes above it, to unfold and scroll to.
        let reveal: Vec<usize> = match picked {
            Some(p) if std::mem::take(&mut self.picked.borrow_mut().reveal) => {
                std::iter::successors(Some(p.node), |&n| scene.nodes[n].parent).collect()
            }
            _ => Vec::new(),
        };
        let scene = scene.clone();
        ui.separator();
        // The tree scrolls on its own in what the card shows, above the
        // fields, so they stay in view (the tab would scroll them away).
        let mut shown = ui.clip_rect().bottom() - ui.cursor().top();
        if picked.is_some() {
            shown -= self.fields_height;
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(shown.max(MIN_TREE_HEIGHT))
            .show(ui, |ui| {
                for root in scene.children(None) {
                    let picked = picked.map(|p| p.node);
                    let a = Self::node_ui(ui, &scene, root, index, picked, &reveal);
                    action = action.or(a);
                }
            });
        match action {
            Some(RowAction::Toggle(node)) => {
                let mut changed = scene;
                let visible = !changed.nodes[node].visible;
                changed.nodes[node].visible = visible;
                let name = if visible { "Show Node" } else { "Hide Node" };
                Self::set_scene(ctx, index, name, changed);
            }
            Some(RowAction::Pick(node)) => {
                self.picked.borrow_mut().node = Some(NodeRef { layer: index, node });
            }
            None => {}
        }
        if let Some(picked) = picked {
            let top = ui.cursor().top();
            ui.separator();
            self.node_fields(ui, ctx, picked);
            let height = ui.cursor().top() - top;
            if (height - self.fields_height).abs() > 0.5 {
                self.fields_height = height;
                ui.ctx().request_repaint();
            }
        }
    }
}
