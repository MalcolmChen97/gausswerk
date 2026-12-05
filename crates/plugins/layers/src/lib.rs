//! The Layers panel: the layers in the order they're shown, with visibility,
//! the active layer, renaming, reordering and merging by drag and drop,
//! and a menu per layer, and the active layer's header under them. The
//! active layer's settings are the Look and Light sections of the
//! Properties panel (`layer_properties.rs`).

mod layer_properties;

use gw_core::sh_bands::{self, BandCounts};
use gw_core::{Edit, Faces, LayerChange, SelectionMode, Splats};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, gw_core, icons, modifier_mode};
use gw_plugin_kit::PerEdit;
use gw_plugin_kit::widgets;

/// The Layers plugin.
pub struct LayersPlugin;

impl gw_plugin_api::Plugin for LayersPlugin {
    fn name(&self) -> &str {
        "Layers"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(LayersPanel::default());
        registry.register_panel(layer_properties::LookSection::default());
        registry.register_panel(layer_properties::LightSection);
    }
}

#[derive(Default)]
pub struct LayersPanel {
    /// The layer being renamed in its row, and the name typed so far.
    renaming: Option<(usize, String)>,
    /// Live splat (or triangle) count per layer.
    counts: PerEdit<Vec<usize>>,
    /// Hidden, locked and deleted splats per layer.
    states: PerEdit<Vec<[usize; 3]>>,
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
    /// Select the layer's contents: replace the selection, or combine them
    /// with it as the modifier keys held on the click ask.
    Select(usize, SelectionMode),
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

    fn run(&mut self, ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document();
        match action {
            Action::Activate(index) => ctx.set_active_layer(index),
            Action::SetVisible(index, visible) => {
                let name = if visible { "Show Layer" } else { "Hide Layer" };
                Self::change_layer(ctx, index, name, LayerChange::Visible(visible));
            }
            Action::SetCropEnabled(index, enabled) => {
                let crop = doc.layers()[index]
                    .crop
                    .clone()
                    .map(|c| gw_core::crop::Crop { enabled, ..c });
                let name = if enabled { "Crop On" } else { "Crop Off" };
                Self::change_layer(ctx, index, name, LayerChange::Crop(crop));
            }
            Action::StartRename(index) => {
                self.renaming = Some((index, doc.layers()[index].name.clone()));
            }
            Action::Rename(index, name) => {
                let name = name.trim();
                if !name.is_empty() {
                    let change = LayerChange::Name(name.to_owned());
                    Self::change_layer(ctx, index, "Rename Layer", change);
                }
            }
            Action::Duplicate(layer) => ctx.edit("Duplicate Layer", Edit::DuplicateLayer { layer }),
            Action::Select(layer, mode) => {
                let name = match mode {
                    SelectionMode::Set => "Select Layer",
                    SelectionMode::Add => "Add Layer to Selection",
                    SelectionMode::Subtract => "Deselect Layer",
                    SelectionMode::Intersect => "Intersect Selection with Layer",
                };
                // A layer holds splats or faces; the other edit changes nothing,
                // or with `Set` clears what's selected elsewhere.
                let splats = Edit::Select {
                    splats: Splats::Layer(layer),
                    mode,
                };
                let faces = Edit::SelectFaces {
                    faces: Faces::Layer(layer),
                    mode,
                };
                ctx.edit(name, Edit::Batch(vec![splats, faces]));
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
                .on_hover_text("Double-click to rename");
            if name.double_clicked() {
                actions.push(Action::StartRename(active));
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
        let small = |text: String| {
            egui::Label::new(
                egui::RichText::new(text)
                    .font(egui::FontId::monospace(10.5))
                    .weak(),
            )
            .truncate()
        };
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(small(line));
        let [hidden, locked, deleted] = states.get(active).copied().unwrap_or_default();
        let parts: Vec<String> = [(hidden, "hidden"), (locked, "locked"), (deleted, "deleted")]
            .into_iter()
            .filter(|&(n, _)| n > 0)
            .map(|(n, what)| format!("{} {what}", widgets::format_count(n)))
            .collect();
        if !parts.is_empty() {
            ui.add(small(parts.join(" · ")));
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
        let what = if layer.is_mesh() { "face" } else { "splat" };
        if ui
            .add_enabled(layer.is_shown(), egui::Button::new("Select contents"))
            .on_hover_text(format!(
                "Select every {what} in the layer, instead of what was selected · \
                 Shift: add · Ctrl: subtract · Shift+Ctrl: intersect"
            ))
            .on_disabled_hover_text("The layer is hidden: show it first.")
            .clicked()
        {
            let mode = modifier_mode(ui.input(|i| i.modifiers)).unwrap_or(SelectionMode::Set);
            actions.push(Action::Select(index, mode));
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

    fn list(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>, actions: &mut Vec<Action>) {
        let counts = self.counts(ctx);
        let stored_band = Self::stored_band(ctx);
        let doc = ctx.document();
        let active = doc.active_layer();
        let dragged = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()).map(|d| d.0);
        let mut rows = Vec::new();
        // Top of the list = top of the order.
        for &index in doc.layer_order().iter().rev() {
            let layer = &doc.layers()[index];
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
                if let Some(crop) = &layer.crop
                    && widgets::icon_toggle(ui, crop.enabled, icons::CROP, "Crop")
                        .on_hover_text("Turn the layer's crop on or off")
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
        let doc = ctx.document();
        let width = ui.min_rect().x_range();
        let Some(&(target, rect)) = rows
            .iter()
            .find(|(_, r)| r.y_range().contains(pointer.y) && width.contains(pointer.x))
        else {
            return;
        };
        let t = (pointer.y - rect.top()) / rect.height().max(1.0);
        let mergeable = target != dragged && doc.layers()[target].same_kind(&doc.layers()[dragged]);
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
                format!("Merge into {}", doc.layers()[target].name)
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
}

impl Panel for LayersPanel {
    fn title(&self) -> &str {
        "Layers"
    }

    fn icon(&self) -> &str {
        icons::STACK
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
        let active = ctx.document().active_layer();
        self.header(ui, ctx, active, &mut actions);
        for action in actions {
            self.run(ctx, action);
        }
    }
}
