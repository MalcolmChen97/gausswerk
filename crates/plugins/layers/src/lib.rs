//! The Layers panel: the outliner, one tree of the layers by kind and the
//! nodes of mesh layers and the crop volumes of splat layers (`tree.rs`),
//! then the kept measurements (`measurements.rs`), the saved views
//! (`views.rs`) and the camera paths (`paths.rs`),
//! with visibility, renaming in place (`rename.rs`), reordering and merging
//! by drag and drop and a menu per layer (a crop volume's in `volumes.rs`); and under it the active object's header. Picking a
//! layer, a node or a volume there makes it the active object, whose
//! sections Properties shows: a layer's Look and Light are here
//! (`layer_properties.rs`).

mod layer_properties;
mod measurements;
mod paths;
mod rename;
mod tree;
mod views;
mod volumes;

use gw_core::faces::FaceHits;
use gw_core::sh_bands::{self, BandCounts};
use gw_core::{Edit, Faces, LayerChange, SelectionMode, Splats};
use gw_plugin_api::{
    ActiveObject, EditorContext, Panel, PanelAbout, PanelKind, egui, gw_core, icons, modifier_mode,
};
use gw_plugin_kit::{PerEdit, widgets};

use self::rename::{Renaming, Row};

/// The Layers plugin.
pub struct LayersPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    LayersPlugin
}

impl gw_plugin_api::Plugin for LayersPlugin {
    fn id(&self) -> &str {
        "gausswerk.layers"
    }

    fn name(&self) -> &str {
        "Layers"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(LayersPanel::default());
        registry.register_panel(layer_properties::LookSection::default());
        registry.register_panel(layer_properties::LightSection::default());
    }
}

#[derive(Default)]
pub struct LayersPanel {
    /// The row being renamed in its place, and the name typed so far.
    renaming: Option<Renaming>,
    /// Live splat (or triangle) count per layer.
    counts: PerEdit<Vec<usize>>,
    /// Hidden, locked and deleted splats per layer.
    states: PerEdit<Vec<[usize; 3]>>,
    /// How many splats a layer's crop volume cuts by itself.
    cuts: PerEdit<usize, (usize, usize)>,
    /// The active node when the tree was last drawn: one made active
    /// since, outside the tree, is unfolded to and scrolled to.
    revealed: Option<(usize, usize)>,
    /// The frames spent scrolling to a node made active outside the tree.
    reveal_frames: u32,
}

/// The most frames a node made active outside the tree is scrolled to.
const MAX_REVEAL_FRAMES: u32 = 30;

/// The height the header under the tree takes, at most.
const HEADER_HEIGHT: f32 = 64.0;

/// What's carried while a layer's row is dragged.
struct DraggedLayer(usize);

/// Something asked for in the panel, done once the list is drawn (the list
/// reads the document while it's drawn).
enum Action {
    /// Make the Scene the active object.
    ActivateScene,
    Activate(usize),
    /// Make node `.1` of layer `.0` the active object.
    ActivateNode(usize, usize),
    SetVisible(usize, bool),
    /// Show or hide node `.1` of layer `.0` (and the nodes under it).
    SetNodeVisible(usize, usize, bool),
    /// Show every node of the layer.
    ShowAllNodes(usize),
    /// Make crop volume `.1` of layer `.0` the active object.
    ActivateVolume(usize, usize),
    /// Turn crop volume `.1` of layer `.0` on or off.
    SetVolumeEnabled(usize, usize, bool),
    /// Delete what the layer's crop volumes that are on cut, and remove
    /// them.
    ApplyCrop(usize),
    /// Delete what crop volume `.1` of layer `.0` cuts, and remove it.
    ApplyVolume(usize, usize),
    /// Remove crop volume `.1` of layer `.0`.
    RemoveVolume(usize, usize),
    /// Size and place crop volume `.1` of layer `.0` around the selected
    /// splats.
    FitVolume(usize, usize),
    /// Make measurement `.0` the active object.
    ActivateMeasurement(usize),
    SetMeasurementVisible(usize, bool),
    RemoveMeasurement(usize),
    /// Make saved view `.0` the active object.
    ActivateView(usize),
    /// Move the camera to saved view `.0`.
    GoToView(usize),
    SetViewVisible(usize, bool),
    /// Make saved view `.0` the viewport's camera as it is now.
    SetViewFromViewport(usize),
    RemoveView(usize),
    /// Make camera path `.0` the active object.
    ActivatePath(usize),
    SetPathVisible(usize, bool),
    RemovePath(usize),
    /// Edit the name in the row of a layer, measurement, view or path.
    StartRename(Row, usize),
    Rename(Row, usize, String),
    Duplicate(usize),
    /// Make the layer active and select its contents.
    Select(usize),
    /// Select the faces of node `.1` of layer `.0` and the nodes under
    /// it (making the layer active): replace the selection, or combine them
    /// with it as the modifier keys held on the click ask.
    SelectNode(usize, usize, SelectionMode),
    Delete(usize),
    /// Clear the layer's SH bands above the given one.
    ReduceSh(usize, u8),
    MergeInto {
        src: usize,
        dst: usize,
    },
    Move {
        layer: usize,
        target: usize,
        above: bool,
    },
}

/// Where a dragged layer would go.
#[derive(Clone, Copy, PartialEq)]
enum Drop {
    /// Next to `target`, above or below it.
    Beside { target: usize, above: bool },
    /// Merged into `target`.
    Into(usize),
}

impl LayersPanel {
    fn counts(&mut self, ctx: &EditorContext<'_>) -> Vec<usize> {
        let doc = ctx.document();
        let counts = self.counts.get(doc, (), || {
            let mut counts = doc.layer_counts();
            // Mesh layers count triangles.
            for (count, layer) in counts.iter_mut().zip(doc.layers()) {
                if let Some(scene) = layer.mesh_scene() {
                    *count = scene.stats().triangles;
                }
            }
            counts
        });
        counts.clone()
    }

    pub(crate) fn change_layer(
        ctx: &mut EditorContext<'_>,
        layer: usize,
        name: &str,
        change: LayerChange,
    ) {
        ctx.edit(name, Edit::ChangeLayer { layer, change });
    }

    /// Changes measurement `index` by `change`, as one edit.
    fn change_measurement(
        ctx: &mut EditorContext<'_>,
        index: usize,
        name: &str,
        change: impl FnOnce(&mut gw_core::measure::Measurement),
    ) {
        let Some(mut measurement) = ctx.document().measurements().get(index).cloned() else {
            return;
        };
        change(&mut measurement);
        ctx.edit(name, Edit::ChangeMeasurement { index, measurement });
    }

    /// Shows or hides nodes of layer `layer`, as one edit.
    fn set_nodes_visible(
        ctx: &mut EditorContext<'_>,
        layer: usize,
        name: &str,
        nodes: impl IntoIterator<Item = usize>,
        visible: bool,
    ) {
        let parts = nodes
            .into_iter()
            .map(|node| Edit::ChangeLayer {
                layer,
                change: LayerChange::NodeVisible { node, visible },
            })
            .collect();
        ctx.edit(name, Edit::Batch(parts));
    }

    /// The live layers `layer` can be merged into (of the same kind), top
    /// to bottom as shown.
    fn merge_targets(ctx: &EditorContext<'_>, layer: usize) -> Vec<usize> {
        let doc = ctx.document();
        doc.layer_order()
            .iter()
            .rev()
            .copied()
            .filter(|&l| {
                l != layer
                    && !doc.layers()[l].removed
                    && doc.layers()[l].same_kind(&doc.layers()[layer])
            })
            .collect()
    }

    /// Does an action on a measurement.
    fn run_measurement(ctx: &mut EditorContext<'_>, action: Action) {
        match action {
            Action::ActivateMeasurement(k) => ctx.set_active_object(ActiveObject::Measurement(k)),
            Action::SetMeasurementVisible(k, visible) => {
                let name = if visible {
                    "Show Measurement"
                } else {
                    "Hide Measurement"
                };
                Self::change_measurement(ctx, k, name, |m| m.visible = visible);
            }
            Action::RemoveMeasurement(index) => {
                ctx.edit("Delete Measurement", Edit::RemoveMeasurement { index });
            }
            _ => {}
        }
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document();
        match action {
            Action::Activate(index) => ctx.set_active_layer(index),
            Action::ActivateScene => ctx.set_active_object(ActiveObject::Scene),
            Action::ActivateNode(layer, node) => {
                ctx.set_active_object(ActiveObject::Node { layer, node });
            }
            Action::SetVisible(index, visible) => {
                let name = if visible { "Show Layer" } else { "Hide Layer" };
                Self::change_layer(ctx, index, name, LayerChange::Visible(visible));
            }
            Action::SetNodeVisible(layer, node, visible) => {
                let name = if visible { "Show Node" } else { "Hide Node" };
                Self::set_nodes_visible(ctx, layer, name, [node], visible);
            }
            Action::ShowAllNodes(layer) => {
                let hidden: Vec<usize> = doc.layers()[layer]
                    .mesh_scene()
                    .map(|scene| (0..scene.nodes.len()).filter(|&n| !scene.nodes[n].visible))
                    .into_iter()
                    .flatten()
                    .collect();
                Self::set_nodes_visible(ctx, layer, "Show All Nodes", hidden, true);
            }
            Action::ActivateVolume(..)
            | Action::SetVolumeEnabled(..)
            | Action::ApplyCrop(_)
            | Action::ApplyVolume(..)
            | Action::FitVolume(..)
            | Action::RemoveVolume(..) => Self::run_volume(ctx, action),
            Action::ActivateMeasurement(_)
            | Action::SetMeasurementVisible(..)
            | Action::RemoveMeasurement(_) => Self::run_measurement(ctx, action),
            Action::ActivateView(_)
            | Action::GoToView(_)
            | Action::SetViewVisible(..)
            | Action::SetViewFromViewport(_)
            | Action::RemoveView(_) => Self::run_view(ctx, action),
            Action::ActivatePath(_) | Action::SetPathVisible(..) | Action::RemovePath(_) => {
                Self::run_path(ctx, action)
            }
            Action::StartRename(row, index) => self.start_rename(doc, row, index),
            Action::Rename(row, index, name) => Self::rename(ctx, row, index, &name),
            Action::Duplicate(layer) => ctx.edit("Duplicate Layer", Edit::DuplicateLayer { layer }),
            Action::Select(layer) => {
                // The selection lies in the active layer.
                ctx.set_active_layer(layer);
                let mode = SelectionMode::Set;
                // A layer holds splats or faces; the other edit changes nothing.
                let splats = Edit::Select {
                    splats: Splats::Layer(layer),
                    mode,
                };
                let faces = Edit::SelectFaces {
                    faces: Faces::Layer(layer),
                    mode,
                };
                ctx.edit("Select Layer", Edit::Batch(vec![splats, faces]));
            }
            Action::SelectNode(layer, node, mode) => {
                let name = match mode {
                    SelectionMode::Set => "Select Node",
                    SelectionMode::Add => "Add Node to Selection",
                    SelectionMode::Subtract => "Deselect Node",
                    SelectionMode::Intersect => "Intersect Selection with Node",
                };
                // The selection lies in the active layer.
                ctx.set_active_layer(layer);
                let faces = Edit::SelectFaces {
                    faces: Faces::Hits(node_faces(doc, layer, node)),
                    mode,
                };
                ctx.edit(name, faces);
            }
            Action::Delete(layer) => ctx.edit("Delete Layer", Edit::RemoveLayer { layer }),
            Action::ReduceSh(layer, keep) => ctx.edit(
                format!("Reduce Layer to SH {keep}"),
                Edit::ReduceSh { layer, keep },
            ),
            Action::MergeInto { src, dst } => {
                ctx.edit("Merge Layers", Edit::MergeLayer { src, dst })
            }
            Action::Move {
                layer,
                target,
                above,
            } => ctx.edit(
                "Move Layer",
                Edit::MoveLayer {
                    layer,
                    target,
                    above,
                },
            ),
        }
    }

    /// How many of each layer's splats are hidden, locked and deleted
    /// (hidden and locked ones not counting deleted ones).
    fn state_counts(&mut self, ctx: &EditorContext<'_>) -> Vec<[usize; 3]> {
        let doc = ctx.document();
        let counts = self.states.get(doc, (), || {
            let mut counts = vec![[0; 3]; doc.layers().len()];
            for (state, &layer) in doc.states().iter().zip(doc.layer_of()) {
                let count = &mut counts[usize::from(layer)];
                if state.is_deleted() {
                    count[2] += 1;
                } else {
                    count[0] += usize::from(state.is_hidden());
                    count[1] += usize::from(state.is_locked());
                }
            }
            counts
        });
        counts.clone()
    }

    /// The active layer `active`'s header under the list: its name, which a
    /// double-click renames, with its commands in ⋯ at the right; under it
    /// one line of counts, and how many of its splats are hidden, locked and
    /// deleted only when any are.
    fn header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        active: usize,
        actions: &mut Vec<Action>,
    ) {
        let counts = self.counts(ctx);
        let states = self.state_counts(ctx);
        let doc = ctx.document();
        let layer = &doc.layers()[active];
        ui.horizontal(|ui| {
            let name = ui
                .add(
                    egui::Label::new(egui::RichText::new(&layer.name).strong().size(15.0))
                        .truncate()
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Double-click to rename.");
            if name.double_clicked() {
                actions.push(Action::StartRename(Row::Layer, active));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(icons::DOTS_THREE, |ui| {
                    Self::layer_menu(ui, ctx, active, actions);
                })
                .response
                .on_hover_text(
                    "Rename, duplicate, merge, delete… Copy (Ctrl+C) / Paste (Ctrl+V) / \
                     Duplicate (Ctrl+D) put splats in a new layer.",
                );
            });
        });
        let count = counts.get(active).copied().unwrap_or(0);
        let mut line = if layer.is_mesh() {
            match count {
                1 => "1 triangle".to_owned(),
                n => format!("{} triangles", widgets::format_count(n)),
            }
        } else {
            format!("{} splats", widgets::format_count(count))
        };
        if !layer.is_mesh()
            && Self::stored_band(ctx) > 0
            && let Some(bands) = Self::layer_bands(ctx, active)
        {
            line += &format!(" · SH {}", bands.highest());
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(line));
        let [hidden, locked, deleted] = states.get(active).copied().unwrap_or_default();
        let parts: Vec<String> = [(hidden, "hidden"), (locked, "locked"), (deleted, "deleted")]
            .into_iter()
            .filter(|&(n, _)| n > 0)
            .map(|(n, what)| format!("{} {what}", widgets::format_count(n)))
            .collect();
        if !parts.is_empty() {
            ui.add(count_line(parts.join(" · ")));
        }
    }

    /// The Scene's header: what it holds.
    fn scene_header(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>) {
        ui.add(egui::Label::new(egui::RichText::new("Scene").strong().size(15.0)).truncate());
        let doc = ctx.document();
        let counts = self.counts(ctx);
        let (mut layers, mut splats, mut triangles) = (0, 0, 0);
        for (layer, count) in doc.layers().iter().zip(counts) {
            if layer.removed {
                continue;
            }
            layers += 1;
            if layer.is_mesh() {
                triangles += count;
            } else {
                splats += count;
            }
        }
        let mut parts = vec![match layers {
            1 => "1 layer".to_owned(),
            n => format!("{n} layers"),
        }];
        if splats > 0 {
            parts.push(format!("{} splats", widgets::format_count(splats)));
        }
        if triangles > 0 {
            parts.push(format!("{} triangles", widgets::format_count(triangles)));
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(parts.join(" · ")));
    }

    /// The active node's header: its name, with its commands in ⋯ at the
    /// right, and a line with its triangles and how many nodes are right
    /// under it.
    fn node_header(
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        layer: usize,
        node: usize,
        actions: &mut Vec<Action>,
    ) {
        let Some(scene) = ctx.document().layers()[layer].mesh_scene() else {
            return;
        };
        let n = &scene.nodes[node];
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(&n.name).strong().size(15.0)).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(icons::DOTS_THREE, |ui| {
                    Self::node_menu(ui, scene, layer, node, actions);
                })
                .response
                .on_hover_text("Select its faces.");
            });
        });
        let mut parts = Vec::new();
        if let Some(mesh) = &n.mesh {
            let triangles: usize = mesh.primitives.iter().map(|p| p.triangle_count()).sum();
            parts.push(match triangles {
                1 => "1 triangle".to_owned(),
                t => format!("{} triangles", widgets::format_count(t)),
            });
        }
        match scene.children(Some(node)).count() {
            0 => {}
            1 => parts.push("1 child node".to_owned()),
            c => parts.push(format!("{c} child nodes")),
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(parts.join(" · ")));
    }

    /// The commands for node `node` of mesh layer `layer` (in `scene`):
    /// in its row's context menu and in its header's ⋯.
    pub(crate) fn node_menu(
        ui: &mut egui::Ui,
        scene: &gw_core::mesh::MeshScene,
        layer: usize,
        node: usize,
        actions: &mut Vec<Action>,
    ) {
        let shown = scene.resolve().get(node).is_some_and(|r| r.visible);
        if ui
            .add_enabled(shown, egui::Button::new("Select contents"))
            .on_hover_text(
                "Select every face of the node and the nodes under it, instead of what was \
                 selected · Shift: add · Ctrl: subtract · Shift+Ctrl: intersect",
            )
            .on_disabled_hover_text("The node is hidden: show it first.")
            .clicked()
        {
            let mode = modifier_mode(ui.input(|i| i.modifiers)).unwrap_or(SelectionMode::Set);
            actions.push(Action::SelectNode(layer, node, mode));
            ui.close();
        }
    }

    /// The commands for layer `index`: in its row's context menu and in
    /// the active layer's ⋯ under the list.
    fn layer_menu(
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document();
        let layer = &doc.layers()[index];
        let live_layers = doc.layers().iter().filter(|l| !l.removed).count();
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRename(Row::Layer, index));
            ui.close();
        }
        if ui
            .button("Duplicate")
            .on_hover_text("Copy the layer into a new layer above it.")
            .clicked()
        {
            actions.push(Action::Activate(index));
            actions.push(Action::Duplicate(index));
            ui.close();
        }
        let what = if layer.is_mesh() { "face" } else { "splat" };
        if ui
            .add_enabled(layer.is_shown(), egui::Button::new("Select contents"))
            .on_hover_text(format!(
                "Make the layer active and select every {what} in it"
            ))
            .on_disabled_hover_text("The layer is hidden: show it first.")
            .clicked()
        {
            actions.push(Action::Select(index));
            ui.close();
        }
        if let Some(crop) = &layer.crop {
            Self::apply_all_button(ui, crop, index, actions);
        }
        Self::merge_menu(ui, ctx, index, actions);
        if let Some(scene) = layer.mesh_scene() {
            let hidden = scene.nodes.iter().any(|n| !n.visible);
            if ui
                .add_enabled(hidden, egui::Button::new("Show all nodes"))
                .on_disabled_hover_text("No node is hidden.")
                .clicked()
            {
                actions.push(Action::ShowAllNodes(index));
                ui.close();
            }
        } else {
            Self::sh_menu(ui, ctx, index, actions);
        }
        ui.separator();
        if ui
            .add_enabled(live_layers > 1, egui::Button::new("Delete"))
            .on_disabled_hover_text("The last layer can't be deleted.")
            .clicked()
        {
            actions.push(Action::Delete(index));
            ui.close();
        }
    }

    /// "Merge into" with the layers `index` can be merged into.
    fn merge_menu(
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        actions: &mut Vec<Action>,
    ) {
        let targets = Self::merge_targets(ctx, index);
        let enabled = !targets.is_empty();
        ui.add_enabled_ui(enabled, |ui| {
            ui.menu_button("Merge into", |ui| {
                for target in targets {
                    if ui
                        .button(&ctx.document().layers()[target].name)
                        .on_hover_text(
                            "Move this layer's content into that layer, keeping its look \
                             (transform and color are baked in)",
                        )
                        .clicked()
                    {
                        actions.push(Action::MergeInto {
                            src: index,
                            dst: target,
                        });
                        ui.close();
                    }
                }
            })
            .response
            .on_disabled_hover_text("No other layer of the same kind (splats or meshes).");
        });
    }

    /// The highest SH band the document stores, for every splat.
    fn stored_band(ctx: &EditorContext<'_>) -> u8 {
        let per = ctx.document().splats().sh_rest_count / 3;
        (0..=sh_bands::MAX_BAND)
            .rev()
            .find(|&b| sh_bands::coefficients(b) <= per)
            .unwrap_or(0)
    }

    /// The SH bands splat layer `index` uses, once counted.
    fn layer_bands(ctx: &EditorContext<'_>, index: usize) -> Option<BandCounts> {
        ctx.sh_usage()?.layer(index)
    }

    /// "Reduce SH": clear the layer's view-dependent color above a band.
    fn sh_menu(
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        actions: &mut Vec<Action>,
    ) {
        let stored = Self::stored_band(ctx);
        let uses = match Self::layer_bands(ctx, index) {
            Some(bands) => format!("This layer uses SH {}", bands.highest()),
            None => "This layer's SH bands are still being counted".to_owned(),
        };
        ui.add_enabled_ui(stored > 0, |ui| {
            ui.menu_button("Reduce SH", |ui| {
                for keep in (0..stored).rev() {
                    let label = match keep {
                        0 => "Keep SH 0 (no view-dependent color)".to_owned(),
                        k => format!("Keep up to SH {k}"),
                    };
                    if ui.button(label).clicked() {
                        actions.push(Action::ReduceSh(index, keep));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(format!(
                "{uses}; the scene stores SH {stored} for every splat. Clearing the higher \
                 bands (view-dependent color) of the layers that use them lets the scene \
                 store fewer: less memory and smaller files."
            ))
            .on_disabled_hover_text("The scene has no view-dependent color (SH 0).");
        });
    }
}

impl Panel for LayersPanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Outliner,
            icon: icons::STACK,
            description: "The scene's splat and mesh layers and the meshes' nodes: visibility, \
                          order, merging, SH bands.",
            help: "Lists the scene's layers and what belongs to them: mesh nodes, crop \
                  volumes, measurements, saved views and camera paths. Show, hide, rename, \
                  reorder and merge layers here, or reduce how much a splat layer's color \
                  depends on the view (its SH bands).",
            keywords: &[
                "visibility",
                "hide",
                "merge",
                "rename",
                "spherical harmonics",
                "sh",
                "outliner",
                "nodes",
                "tree",
            ],
            ..PanelAbout::new("layers", "Layers")
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let mut actions = Vec::new();
        // The header under it keeps the room it needs.
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - HEADER_HEIGHT).max(HEADER_HEIGHT))
            .auto_shrink([false, true])
            .show(ui, |ui| self.list(ui, ctx, &mut actions));
        ui.separator();
        match ctx.active_object() {
            ActiveObject::Scene => self.scene_header(ui, ctx),
            ActiveObject::Node { layer, node } => {
                Self::node_header(ui, ctx, layer, node, &mut actions);
            }
            ActiveObject::CropVolume { layer, volume } => {
                self.volume_header(ui, ctx, layer, volume, &mut actions);
            }
            ActiveObject::Measurement(k) => self.measurement_header(ui, ctx, k, &mut actions),
            ActiveObject::View(k) => self.view_header(ui, ctx, k, &mut actions),
            ActiveObject::Path(k) => self.path_header(ui, ctx, k, &mut actions),
            object => {
                if let Some(layer) = object.layer() {
                    self.header(ui, ctx, layer, &mut actions);
                }
            }
        }
        for action in actions {
            self.run(ctx, action);
        }
    }
}

/// Every face of node `node` of layer `layer` and the nodes under it that
/// can be selected (shown), as selection hits.
fn node_faces(doc: &gw_core::Document, layer: usize, node: usize) -> FaceHits {
    let Some(scene) = doc.layers()[layer].mesh_scene() else {
        return FaceHits::new();
    };
    let mut under = vec![false; scene.nodes.len()];
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        under[n] = true;
        stack.extend(scene.children(Some(n)));
    }
    doc.placed_primitives()
        .into_iter()
        .filter(|p| p.key.layer == layer && under[p.key.node])
        .map(|p| (p.key, vec![!0; p.primitive.triangle_count().div_ceil(32)]))
        .collect()
}

/// A line of counts under the header's name, in the monospace face.
pub(crate) fn count_line(text: String) -> egui::Label {
    egui::Label::new(
        egui::RichText::new(text)
            .font(egui::FontId::monospace(10.5))
            .weak(),
    )
    .truncate()
}
