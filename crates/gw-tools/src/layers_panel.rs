//! The Layers panel: visibility, the active layer, renaming, merging,
//! deleting and per-layer color adjustment.

use gw_core::mesh::Id;
use gw_core::{AddLayer, ColorAdjust, Layer, MergeLayer, RemoveLayer, SelectionChange, SetLayer};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel};

#[derive(Default)]
pub struct LayersPanel {
    /// Color settings being dragged: (layer, current value).
    color_edit: Option<(usize, ColorAdjust)>,
    /// Name being typed for the active layer.
    name_edit: Option<(usize, String)>,
    /// Live splat (or triangle) count per layer, for the document state
    /// (id and revision) it was counted at.
    counts: Option<((Id, u64), Vec<usize>)>,
}

impl LayersPanel {
    fn counts(&mut self, ctx: &EditorContext<'_>) -> Vec<usize> {
        let doc = ctx.document;
        if let Some((key, counts)) = &self.counts
            && *key == (doc.id, doc.revision)
            && counts.len() == doc.layers.len()
        {
            return counts.clone();
        }
        let mut counts = vec![0; doc.layers.len()];
        for (i, &layer) in doc.layer_of.iter().enumerate() {
            if !doc.state[i].is_deleted() {
                counts[layer as usize] += 1;
            }
        }
        // Mesh layers count triangles.
        for (count, layer) in counts.iter_mut().zip(&doc.layers) {
            if let Some(scene) = layer.mesh_scene() {
                *count = scene.stats().triangles;
            }
        }
        self.counts = Some(((doc.id, doc.revision), counts.clone()));
        counts
    }

    fn set_layer(ctx: &mut EditorContext<'_>, index: usize, name: &str, new: Layer) {
        let old = ctx.document.layers[index].clone();
        if old != new {
            ctx.execute(SetLayer {
                name: name.into(),
                index,
                old,
                new,
            });
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let counts = self.counts(ctx);
        let active = ctx.document.active_layer;
        // Newest on top, as in most editors.
        for index in (0..ctx.document.layers.len()).rev() {
            let layer = ctx.document.layers[index].clone();
            if layer.removed {
                continue;
            }
            ui.horizontal(|ui| {
                let mut visible = layer.visible;
                if ui
                    .checkbox(&mut visible, "")
                    .on_hover_text("Show or hide this layer")
                    .changed()
                {
                    let name = if visible { "Show Layer" } else { "Hide Layer" };
                    Self::set_layer(
                        ctx,
                        index,
                        name,
                        Layer {
                            visible,
                            ..layer.clone()
                        },
                    );
                }
                let label = if layer.is_mesh() {
                    format!("⏶ {}  ({} triangles)", layer.name, counts[index])
                } else {
                    format!("{}  ({})", layer.name, counts[index])
                };
                let text = if layer.visible {
                    egui::RichText::new(label)
                } else {
                    egui::RichText::new(label).weak()
                };
                if ui.selectable_label(index == active, text).clicked() {
                    ctx.set_active_layer(index);
                }
            });
        }
    }

    fn actions(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document;
        let active = doc.active_layer;
        let is_mesh = doc.layers[active].is_mesh();
        // The live layer of the same kind created before the active one:
        // splats merge with splats, meshes with meshes.
        let below = (0..active)
            .rev()
            .find(|&l| !doc.layers[l].removed && doc.layers[l].same_kind(&doc.layers[active]));
        let live_layers = doc.layers.iter().filter(|l| !l.removed).count();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!is_mesh, egui::Button::new("Select"))
                .on_hover_text("Select every splat in the active layer")
                .on_disabled_hover_text("Mesh layers have no splats to select.")
                .clicked()
                && let Some(change) = SelectionChange::from_fn("Select Layer", doc, |i, _| {
                    doc.layer_of[i] as usize == active
                })
            {
                ctx.execute(change);
            }
            if is_mesh
                && ui
                    .button("Duplicate")
                    .on_hover_text("Copy the active mesh layer into a new layer")
                    .clicked()
            {
                let mut copy = doc.layers[active].clone();
                copy.name = format!("{} copy", copy.name);
                ctx.execute(AddLayer::mesh("Duplicate Layer", copy));
            }
            if ui
                .add_enabled(below.is_some(), egui::Button::new("Merge down"))
                .on_hover_text(
                    "Move the active layer's content into the nearest layer of the same \
                     kind below it, keeping its look (transform and color are baked in).",
                )
                .on_disabled_hover_text("No layer of the same kind (splats or mesh) below.")
                .clicked()
                && let Some(below) = below
                && let Some(merge) = MergeLayer::new(doc, active, below)
            {
                ctx.execute(merge);
            }
            if ui
                .add_enabled(live_layers > 1, egui::Button::new("Delete"))
                .on_hover_text("Delete the active layer")
                .clicked()
            {
                ctx.execute(RemoveLayer::new(active));
            }
        });
    }

    fn properties(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document.active_layer;
        let layer = ctx.document.layers[index].clone();

        // Name: committed when the field loses focus (or Enter is pressed).
        let mut name = match &self.name_edit {
            Some((i, name)) if *i == index => name.clone(),
            _ => layer.name.clone(),
        };
        let response = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Layer name"));
        if response.changed() {
            self.name_edit = Some((index, name.clone()));
        }
        if response.lost_focus()
            && let Some((i, name)) = self.name_edit.take()
            && i == index
            && !name.trim().is_empty()
        {
            let name = name.trim().to_owned();
            Self::set_layer(
                ctx,
                index,
                "Rename Layer",
                Layer {
                    name,
                    ..layer.clone()
                },
            );
        }

        // Color: previewed while dragging, one undo step per drag. The
        // document keeps the old value until the drag ends.
        let mut adjust = self
            .color_edit
            .filter(|(i, _)| *i == index)
            .map_or(layer.adjust, |(_, current)| current);
        let mut changed = false;
        let mut active = false;
        egui::Grid::new("layer color")
            .num_columns(2)
            .show(ui, |ui| {
                let mut row =
                    |ui: &mut egui::Ui, label: &str, value: &mut f32, range, suffix: &str| {
                        ui.label(label);
                        let r = ui.add(egui::Slider::new(value, range).suffix(suffix));
                        changed |= r.changed();
                        active |= r.dragged() || r.has_focus();
                        ui.end_row();
                    };
                row(ui, "Hue", &mut adjust.hue_deg, -180.0..=180.0, "°");
                row(ui, "Saturation", &mut adjust.saturation, 0.0..=2.0, "");
                row(ui, "Brightness", &mut adjust.brightness, 0.0..=2.0, "");
                row(ui, "Opacity", &mut adjust.opacity, 0.0..=1.0, "");
            });
        // Keep the matrix invertible, so merging layers can be undone.
        adjust.saturation = adjust.saturation.max(0.01);
        adjust.brightness = adjust.brightness.max(0.01);
        adjust.opacity = adjust.opacity.max(0.01);
        if changed {
            self.color_edit = Some((index, adjust));
        }
        if self.color_edit.is_some_and(|(i, _)| i == index) {
            if active {
                ctx.preview_layer(
                    index,
                    Layer {
                        adjust,
                        ..layer.clone()
                    },
                );
            } else {
                self.color_edit = None;
                Self::set_layer(
                    ctx,
                    index,
                    "Adjust Layer Color",
                    Layer {
                        adjust,
                        ..layer.clone()
                    },
                );
            }
        }
        if ui
            .add_enabled(
                layer.adjust != ColorAdjust::IDENTITY,
                egui::Button::new("Reset color"),
            )
            .clicked()
        {
            Self::set_layer(
                ctx,
                index,
                "Reset Layer Color",
                Layer {
                    adjust: ColorAdjust::IDENTITY,
                    ..layer
                },
            );
        }
    }
}

impl Panel for LayersPanel {
    fn title(&self) -> &str {
        "Layers"
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.actions(ui, ctx);
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() * 0.5)
            .auto_shrink([false, true])
            .show(ui, |ui| self.list(ui, ctx));
        ui.separator();
        ui.label(egui::RichText::new("Active layer").strong());
        self.properties(ui, ctx);
        ui.label(
            egui::RichText::new(
                "Copy (Ctrl+C) / Paste (Ctrl+V) / Duplicate (Ctrl+D) put splats in a new layer.",
            )
            .small()
            .weak(),
        );
    }
}
