//! The Layers panel: the layers in the order they're shown, with visibility,
//! the active layer, renaming, reordering and merging by drag and drop,
//! a menu per layer, and the active layer's color adjustment.

use gw_core::mesh::Id;
use gw_core::sh_bands::{self, BandCounts, ReduceShBands};
use gw_core::{
    AddLayer, ColorAdjust, Layer, MergeLayer, RemoveLayer, SelectionChange, SetLayer, SetLayerOrder,
};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, icons, widgets};

#[derive(Default)]
pub struct LayersPanel {
    /// Color settings being dragged: (layer, current value).
    color_edit: Option<(usize, ColorAdjust)>,
    /// The layer being renamed in its row, and the name typed so far.
    renaming: Option<(usize, String)>,
    /// Live splat (or triangle) count per layer, for the document state
    /// (id and revision) it was counted at.
    counts: Option<((Id, u64), Vec<usize>)>,
}

/// What's carried while a layer's row is dragged.
struct DraggedLayer(usize);

/// Something asked for in the panel, done once the list is drawn (the list
/// reads the document while it's drawn).
enum Action {
    Activate(usize),
    SetVisible(usize, bool),
    /// Turn the layer's crop on or off.
    SetCropEnabled(usize, bool),
    /// Edit the name in the layer's row.
    StartRename(usize),
    Rename(usize, String),
    Duplicate(usize),
    Select(usize),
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

    /// The live layers `layer` can be merged into (of the same kind), top
    /// to bottom as shown.
    fn merge_targets(ctx: &EditorContext<'_>, layer: usize) -> Vec<usize> {
        let doc = ctx.document;
        doc.layers_in_order()
            .into_iter()
            .rev()
            .filter(|&l| {
                l != layer && !doc.layers[l].removed && doc.layers[l].same_kind(&doc.layers[layer])
            })
            .collect()
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document;
        match action {
            Action::Activate(index) => ctx.set_active_layer(index),
            Action::SetVisible(index, visible) => {
                let name = if visible { "Show Layer" } else { "Hide Layer" };
                let layer = Layer {
                    visible,
                    ..doc.layers[index].clone()
                };
                Self::set_layer(ctx, index, name, layer);
            }
            Action::SetCropEnabled(index, enabled) => {
                let old = &doc.layers[index];
                let layer = Layer {
                    crop: old.crop.map(|c| gw_core::crop::Crop { enabled, ..c }),
                    ..old.clone()
                };
                let name = if enabled { "Crop On" } else { "Crop Off" };
                Self::set_layer(ctx, index, name, layer);
            }
            Action::StartRename(index) => {
                self.renaming = Some((index, doc.layers[index].name.clone()));
            }
            Action::Rename(index, name) => {
                let name = name.trim();
                if !name.is_empty() {
                    let layer = Layer {
                        name: name.to_owned(),
                        ..doc.layers[index].clone()
                    };
                    Self::set_layer(ctx, index, "Rename Layer", layer);
                }
            }
            Action::Duplicate(index) => {
                let mut copy = doc.layers[index].clone();
                copy.name = format!("{} copy", copy.name);
                if copy.is_mesh() {
                    ctx.execute(AddLayer::mesh("Duplicate Layer", copy));
                } else {
                    // The splats as they are in the layer's own space, so the
                    // copy keeps the same transform and color settings.
                    let members: Vec<u32> = (0..doc.splats.len() as u32)
                        .filter(|&i| {
                            doc.layer_of[i as usize] as usize == index
                                && !doc.state[i as usize].is_deleted()
                        })
                        .collect();
                    let data = doc.splats.subset(&members);
                    ctx.execute(AddLayer::new("Duplicate Layer", data, copy, false));
                }
            }
            Action::Select(index) => {
                if let Some(change) = SelectionChange::from_fn("Select Layer", doc, |i, _| {
                    doc.layer_of[i] as usize == index
                }) {
                    ctx.execute(change);
                }
            }
            Action::Delete(index) => ctx.execute(RemoveLayer::new(index)),
            Action::ReduceSh(index, keep) => ctx.execute(ReduceShBands::new(index, keep)),
            Action::MergeInto { src, dst } => {
                if let Some(merge) = MergeLayer::new(doc, src, dst) {
                    ctx.execute(merge);
                }
            }
            Action::Move {
                layer,
                target,
                above,
            } => {
                if let Some(order) = SetLayerOrder::moving(doc, layer, target, above) {
                    ctx.execute(order);
                }
            }
        }
    }

    /// The commands for layer `index`: in its row's context menu and, for
    /// the active layer, under the list.
    fn layer_menu(
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document;
        let layer = &doc.layers[index];
        let live_layers = doc.layers.iter().filter(|l| !l.removed).count();
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRename(index));
            ui.close();
        }
        if ui
            .button("Duplicate")
            .on_hover_text("Copy the layer into a new layer above it")
            .clicked()
        {
            actions.push(Action::Activate(index));
            actions.push(Action::Duplicate(index));
            ui.close();
        }
        if ui
            .add_enabled(!layer.is_mesh(), egui::Button::new("Select contents"))
            .on_hover_text("Select every splat in the layer")
            .on_disabled_hover_text("Mesh layers have no splats to select.")
            .clicked()
        {
            actions.push(Action::Select(index));
            ui.close();
        }
        Self::merge_menu(ui, ctx, index, actions);
        if !layer.is_mesh() {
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
                        .button(&ctx.document.layers[target].name)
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
        let per = ctx.document.splats.sh_rest_count / 3;
        (0..=sh_bands::MAX_BAND)
            .rev()
            .find(|&b| sh_bands::coefficients(b) <= per)
            .unwrap_or(0)
    }

    /// The SH bands splat layer `index` uses, once counted.
    fn layer_bands(ctx: &EditorContext<'_>, index: usize) -> Option<BandCounts> {
        ctx.sh_usage?.layer(index)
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

    fn list(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>, actions: &mut Vec<Action>) {
        let counts = self.counts(ctx);
        let stored_band = Self::stored_band(ctx);
        let doc = ctx.document;
        let active = doc.active_layer;
        let dragged = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()).map(|d| d.0);
        let mut rows = Vec::new();
        // Top of the list = top of the order.
        for index in doc.layers_in_order().into_iter().rev() {
            let layer = &doc.layers[index];
            if layer.removed {
                continue;
            }
            let row = ui.horizontal(|ui| {
                let mut visible = layer.visible;
                if ui
                    .checkbox(&mut visible, "")
                    .on_hover_text("Show or hide this layer")
                    .changed()
                {
                    actions.push(Action::SetVisible(index, visible));
                }
                if let Some(crop) = layer.crop
                    && widgets::icon_toggle(ui, crop.enabled, icons::CROP, "Crop")
                        .on_hover_text("Turn the layer's crop on or off (Crop tool, C)")
                        .clicked()
                {
                    actions.push(Action::SetCropEnabled(index, !crop.enabled));
                }
                if let Some((_, name)) = self.renaming.as_mut().filter(|(i, _)| *i == index) {
                    let edit = ui.add(
                        egui::TextEdit::singleline(name)
                            .desired_width(f32::INFINITY)
                            .hint_text("Layer name"),
                    );
                    if !edit.has_focus() && !edit.lost_focus() {
                        edit.request_focus();
                    }
                    if edit.lost_focus() {
                        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                        let (_, name) = self.renaming.take().expect("renaming this row");
                        if !cancelled {
                            actions.push(Action::Rename(index, name));
                        }
                    }
                    return;
                }
                let icon = if layer.is_mesh() { "⏶ " } else { "" };
                let unit = match (layer.is_mesh(), counts[index]) {
                    (false, _) => "",
                    (true, 1) => " triangle",
                    (true, _) => " triangles",
                };
                let mut name = egui::RichText::new(format!("{icon}{}", layer.name));
                if !layer.visible {
                    name = name.weak();
                }
                // The SH bands used, when the scene stores any.
                let bands = Self::layer_bands(ctx, index);
                let (sh, sh_hint) = match bands {
                    _ if layer.is_mesh() || stored_band == 0 => (String::new(), String::new()),
                    None => ("SH… · ".to_owned(), String::new()),
                    Some(b) => (
                        format!("SH{} · ", b.highest()),
                        format!(
                            "\n\nSH {}: {} of {} splats ({:.1} %) have view-dependent color \
                             (the scene stores SH {stored_band}).",
                            b.highest(),
                            widgets::format_count(b.view_dependent() as usize),
                            widgets::format_count(b.total() as usize),
                            100.0 * b.view_dependent() as f64 / b.total().max(1) as f64,
                        ),
                    ),
                };
                // In the normal text color, as weak gray is hard to read; weak
                // only along with the name of a hidden layer.
                let mut count = egui::RichText::new(format!(
                    "{sh}{}{unit}",
                    widgets::format_count(counts[index])
                ));
                if !layer.visible {
                    count = count.weak();
                }
                let response = ui
                    .add(
                        egui::Button::selectable(index == active, name)
                            .right_text(count)
                            .min_size(egui::vec2(ui.available_width(), 0.0))
                            .sense(egui::Sense::click_and_drag()),
                    )
                    .on_hover_text(format!(
                        "Double-click to rename, right-click for more. Drag to reorder, or \
                         onto another layer of the same kind to merge into it.{sh_hint}"
                    ));
                response.dnd_set_drag_payload(DraggedLayer(index));
                if response.clicked() || response.drag_started() {
                    actions.push(Action::Activate(index));
                }
                if response.double_clicked() {
                    actions.push(Action::StartRename(index));
                }
                response.context_menu(|ui| Self::layer_menu(ui, ctx, index, actions));
            });
            rows.push((index, row.response.rect));
        }

        if let Some(dragged) = dragged {
            self.drop_target(ui, ctx, dragged, &rows, actions);
        }
    }

    /// Shows where the dragged layer would go, and moves or merges it when
    /// it's let go.
    fn drop_target(
        &self,
        ui: &egui::Ui,
        ctx: &EditorContext<'_>,
        dragged: usize,
        rows: &[(usize, egui::Rect)],
        actions: &mut Vec<Action>,
    ) {
        let Some(pointer) = ui.ctx().pointer_interact_pos() else {
            return;
        };
        let doc = ctx.document;
        let width = ui.min_rect().x_range();
        let Some(&(target, rect)) = rows
            .iter()
            .find(|(_, r)| r.y_range().contains(pointer.y) && width.contains(pointer.x))
        else {
            return;
        };
        let t = (pointer.y - rect.top()) / rect.height().max(1.0);
        let mergeable = target != dragged && doc.layers[target].same_kind(&doc.layers[dragged]);
        let drop = if mergeable && (0.25..=0.75).contains(&t) {
            Drop::Into(target)
        } else {
            Drop::Beside {
                target,
                above: t < 0.5,
            }
        };
        if drop
            == (Drop::Beside {
                target: dragged,
                above: t < 0.5,
            })
        {
            return;
        }

        let rect = egui::Rect::from_x_y_ranges(width, rect.y_range());
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("layer drop"),
        ));
        let stroke = ui.visuals().selection.stroke;
        let hint = match drop {
            Drop::Into(target) => {
                painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                format!("Merge into {}", doc.layers[target].name)
            }
            Drop::Beside { above, .. } => {
                let y = if above { rect.top() } else { rect.bottom() };
                painter.hline(width, y, egui::Stroke::new(2.0, stroke.color));
                "Move here".to_owned()
            }
        };
        // Beside the pointer, on the side with more room (panels are often
        // docked at the window's right edge).
        let (offset, align) = if pointer.x > ui.ctx().content_rect().center().x {
            (-14.0, egui::Align2::RIGHT_CENTER)
        } else {
            (14.0, egui::Align2::LEFT_CENTER)
        };
        let visuals = ui.visuals();
        let color = visuals.strong_text_color();
        let galley = painter.layout_no_wrap(hint, egui::FontId::proportional(12.0), color);
        let margin = egui::vec2(5.0, 3.0);
        let rect = align.anchor_size(
            pointer + egui::vec2(offset, 0.0),
            galley.size() + 2.0 * margin,
        );
        painter.rect(
            rect,
            3.0,
            visuals.window_fill,
            visuals.window_stroke,
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + margin, galley, color);

        if ui.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            actions.push(match drop {
                Drop::Into(dst) => Action::MergeInto { src: dragged, dst },
                Drop::Beside { target, above } => Action::Move {
                    layer: dragged,
                    target,
                    above,
                },
            });
        }
    }

    fn properties(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document.active_layer;
        let layer = ctx.document.layers[index].clone();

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
                    ..layer.clone()
                },
            );
        }

        ui.label(egui::RichText::new("Contact shadows").strong())
            .on_hover_text(
                "Soft shadows from the sky between meshes and splats \
                 (turned on in the Lighting tab).",
            );
        let mut contact = layer.contact_shadows;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut contact.casts, "Casts").on_hover_text(
                "Blocks the sky for the layers around it. Turning this off for big or \
                     far-away layers (like the rest of a neighborhood) also makes contact \
                     shadows faster, and for meshes keeps the shadow maps sharp.",
            );
            ui.checkbox(&mut contact.receives, "Receives")
                .on_hover_text("Gets darker where something blocks its sky.");
            if !layer.is_mesh() {
                ui.checkbox(&mut contact.captured, "Part of the capture")
                    .on_hover_text(
                        "Captured together with what's around it, so how those splats shade \
                         each other is in their colors already and isn't added again. Turn it \
                         off for splats added to the scene (like a model baked to splats): \
                         they then shade the captured splats, and are shaded by everything, \
                         as meshes are.",
                    );
            }
        });
        if contact != layer.contact_shadows {
            Self::set_layer(
                ctx,
                index,
                "Contact Shadow Settings",
                Layer {
                    contact_shadows: contact,
                    ..layer.clone()
                },
            );
        }

        if !layer.is_mesh() {
            let mut relit = layer.relit;
            ui.checkbox(&mut relit, "Relit").on_hover_text(
                "Follows the environment and the sun when splats are relit (Lighting tab). \
                 Turn it off for splats that aren't lit surfaces, like a sky, or that \
                 already have the scene's light (like a mesh baked to splats).",
            );
            if relit != layer.relit {
                Self::set_layer(ctx, index, "Relit", Layer { relit, ..layer });
            }
        }
    }
}

impl Panel for LayersPanel {
    fn title(&self) -> &str {
        "Layers"
    }

    fn hint(&self) -> Option<&str> {
        Some("The scene's splat and mesh layers: visibility, order, merging, SH bands")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "visibility",
            "hide",
            "merge",
            "rename",
            "spherical harmonics",
            "sh",
        ]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Scene
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let mut actions = Vec::new();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() * 0.5)
            .auto_shrink([false, true])
            .show(ui, |ui| self.list(ui, ctx, &mut actions));
        ui.separator();
        let active = ctx.document.active_layer;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(&ctx.document.layers[active].name).strong());
            ui.menu_button("Layer ⏷", |ui| {
                Self::layer_menu(ui, ctx, active, &mut actions);
            });
            Self::merge_menu(ui, ctx, active, &mut actions);
        });
        for action in actions {
            self.run(ctx, action);
        }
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
