//! The Layers panel's tree: the Scene on top, then the layers grouped by
//! kind, splats then meshes (then the measurements, saved views and camera
//! paths: `measurements.rs`, `views.rs`, `paths.rs`), each group in the
//! order the user gave it, a mesh layer of more than one node unfolding to
//! its nodes and a cropped splat layer to its crop volumes. Layer order
//! doesn't matter to the picture, and only layers of the same kind can be merged, so a drag
//! moves or merges a layer within its group.

use std::cell::Cell;

use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::gw_core::crop::{Crop, CropShape};
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::{ActiveObject, EditorContext, egui, icons};
use gw_plugin_kit::widgets;

use crate::rename::Row;
use crate::{Action, DraggedLayer, Drop, LayersPanel, MAX_REVEAL_FRAMES};

/// What every row of a frame's tree reads.
struct Shown {
    /// Live splat (or triangle) count per layer.
    counts: Vec<usize>,
    /// The highest SH band the document stores.
    stored_band: u8,
    object: ActiveObject,
    /// The layer with selected splats (the active one, if any are).
    selected_in: Option<usize>,
    /// A node made active outside the tree (from the selection bar) and not
    /// yet scrolled to: its layer, and the node with the
    /// nodes above it, which unfold so it can be.
    reveal: Option<(usize, Vec<usize>)>,
    /// Its row was drawn in full view.
    revealed: Cell<bool>,
    /// The layer being dragged, if one is.
    dragged: Option<usize>,
}

impl Shown {
    /// Whether node `node` of layer `layer` is the one revealed or above it.
    fn reveals(&self, layer: usize, node: usize) -> bool {
        self.reveal
            .as_ref()
            .is_some_and(|(l, path)| *l == layer && path.contains(&node))
    }
}

impl LayersPanel {
    pub(crate) fn list(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document();
        let object = ctx.active_object();
        let active_node = match object {
            ActiveObject::Node { layer, node } => Some((layer, node)),
            _ => None,
        };
        let reveal = active_node
            .filter(|n| self.revealed != Some(*n) && self.reveal_frames < MAX_REVEAL_FRAMES)
            .and_then(|(layer, node)| {
                let scene = doc.layers()[layer].mesh_scene()?;
                let path = std::iter::successors(Some(node), |&n| scene.nodes[n].parent);
                Some((layer, path.collect()))
            });
        let dragged = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()).map(|d| d.0);
        let shown = Shown {
            counts: self.counts(ctx),
            stored_band: Self::stored_band(ctx),
            object,
            selected_in: (ctx.counts().selected > 0).then(|| ctx.document().active_layer()),
            reveal,
            revealed: Cell::new(false),
            dragged,
        };
        let scene = egui::RichText::new(format!("{}  Scene", icons::GLOBE_HEMISPHERE_WEST));
        let scene_clicked = dimmed(ui, dragged.is_some(), |ui| {
            ui.add(
                egui::Button::selectable(shown.object == ActiveObject::Scene, scene)
                    .min_size(egui::vec2(ui.available_width(), 0.0)),
            )
            .on_hover_text(
                "What every layer shares: the environment, the sun, relighting, exposure",
            )
            .clicked()
        });
        if scene_clicked {
            actions.push(Action::ActivateScene);
        }
        let mut rows = Vec::new();
        for (mesh, title) in [(false, "Splats"), (true, "Meshes")] {
            // Top of the list = top of the order.
            let layers: Vec<usize> = doc
                .layer_order()
                .iter()
                .rev()
                .copied()
                .filter(|&i| !doc.layers()[i].removed && doc.layers()[i].is_mesh() == mesh)
                .collect();
            if layers.is_empty() {
                continue;
            }
            let id = ui.make_persistent_id(("layer group", title));
            let mut group = CollapsingState::load_with_default_open(ui.ctx(), id, true);
            if shown
                .reveal
                .as_ref()
                .is_some_and(|(l, _)| layers.contains(l))
            {
                group.set_open(true);
            }
            // A layer merges with and moves among the layers of its kind only.
            let other_kind = dragged.is_some_and(|d| doc.layers()[d].is_mesh() != mesh);
            dimmed(ui, other_kind, |ui| {
                group
                    .show_header(ui, |ui| ui.label(egui::RichText::new(title).weak()))
                    .body(|ui| {
                        for index in layers {
                            let rect = self.layer_row(ui, ctx, index, &shown, actions);
                            rows.push((index, rect));
                        }
                    });
            });
        }
        dimmed(ui, dragged.is_some(), |ui| {
            self.measurement_group(ui, ctx, actions);
            self.view_group(ui, ctx, actions);
            self.path_group(ui, ctx, actions);
        });
        if let Some(dragged) = dragged {
            self.drop_target(ui, ctx, dragged, &rows, actions);
        }
        // The rows above a revealed node unfold over a few frames, and the
        // list grows with them: it's scrolled to until it's in full view
        // (or for so many frames, if the list is too short to show it).
        if shown.reveal.is_some() && !shown.revealed.get() {
            self.reveal_frames += 1;
            ui.ctx().request_repaint();
        } else {
            self.revealed = active_node;
            self.reveal_frames = 0;
        }
    }

    /// Layer `index`'s row, which unfolds to its nodes if it's a mesh layer
    /// of more than one, or to its crop volumes. Returns the row's
    /// rectangle, to drop layers on.
    fn layer_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        shown: &Shown,
        actions: &mut Vec<Action>,
    ) -> egui::Rect {
        let doc = ctx.document();
        if let Some(crop) = doc.layers()[index]
            .crop
            .as_ref()
            .filter(|c| !c.volumes.is_empty())
        {
            // Unfolded at first, so the volumes are seen to be there.
            let id = ui.make_persistent_id(("layer volumes", index));
            let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, true);
            if matches!(shown.object, ActiveObject::CropVolume { layer, .. } if layer == index) {
                state.set_open(true);
            }
            let mut rect = egui::Rect::NOTHING;
            state
                .show_header(ui, |ui| {
                    self.layer_line(ui, ctx, index, shown, actions);
                    rect = ui.min_rect();
                })
                .body(|ui| {
                    dimmed(ui, shown.dragged.is_some(), |ui| {
                        for volume in 0..crop.volumes.len() {
                            volume_row(ui, crop, index, volume, shown, actions);
                        }
                    });
                });
            return rect;
        }
        let Some(scene) = doc.layers()[index]
            .mesh_scene()
            .filter(|s| s.nodes.len() > 1)
        else {
            return ui
                .horizontal(|ui| {
                    // Lined up with the rows that have an arrow.
                    ui.add_space(ui.spacing().indent);
                    self.layer_line(ui, ctx, index, shown, actions);
                })
                .response
                .rect;
        };
        let id = ui.make_persistent_id(("layer nodes", index));
        let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, false);
        if shown.reveal.as_ref().is_some_and(|(l, _)| *l == index) {
            state.set_open(true);
        }
        let mut rect = egui::Rect::NOTHING;
        state
            .show_header(ui, |ui| {
                self.layer_line(ui, ctx, index, shown, actions);
                rect = ui.min_rect();
            })
            .body(|ui| {
                dimmed(ui, shown.dragged.is_some(), |ui| {
                    for root in scene.children(None) {
                        node_row(ui, scene, root, index, shown, actions);
                    }
                });
            });
        rect
    }

    /// What's on layer `index`'s row: its eye, and its name with its
    /// count, or the field it's being renamed in.
    fn layer_line(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        index: usize,
        shown: &Shown,
        actions: &mut Vec<Action>,
    ) {
        let layer = &ctx.document().layers()[index];
        if eye(ui, layer.visible, "Visible", "Show or hide this layer") {
            actions.push(Action::SetVisible(index, !layer.visible));
        }
        if self.rename_line(ui, Row::Layer, index, actions) {
            return;
        }
        let count = shown.counts[index];
        let unit = match (layer.is_mesh(), count) {
            (false, _) => "",
            (true, 1) => " triangle",
            (true, _) => " triangles",
        };
        let mut name = egui::RichText::new(&layer.name);
        if !layer.visible {
            name = name.weak();
        }
        // The SH bands used, when the scene stores any.
        let stored_band = shown.stored_band;
        let (sh, sh_hint) = match Self::layer_bands(ctx, index) {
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
        // In the normal text color, as weak gray is hard to read; weak only
        // along with the name of a hidden layer.
        let mut count = egui::RichText::new(format!("{sh}{}{unit}", widgets::format_count(count)));
        if !layer.visible {
            count = count.weak();
        }
        let active = shown.object == ActiveObject::Layer(index);
        let response = ui
            .add(
                egui::Button::selectable(active, name)
                    .right_text(count)
                    .min_size(egui::vec2(ui.available_width(), 0.0))
                    .sense(egui::Sense::click_and_drag()),
            )
            .on_hover_text(format!(
                "Double-click to rename, right-click for more. Drag to reorder, or onto \
                 another layer of the same kind to merge into it.{sh_hint}"
            ));
        response.dnd_set_drag_payload(DraggedLayer(index));
        if response.clicked() || response.drag_started() {
            actions.push(Action::Activate(index));
        }
        if response.double_clicked() {
            actions.push(Action::StartRename(Row::Layer, index));
        }
        response.context_menu(|ui| Self::layer_menu(ui, ctx, index, actions));
    }

    /// Shows where the dragged layer would go, and moves or merges it when
    /// it's let go: beside a layer of its kind, or into one.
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
        let Some(&(target, rect)) = rows.iter().find(|(target, r)| {
            r.y_range().contains(pointer.y)
                && width.contains(pointer.x)
                && doc.layers()[*target].same_kind(&doc.layers()[dragged])
        }) else {
            return;
        };
        let t = (pointer.y - rect.top()) / rect.height().max(1.0);
        let drop = if target != dragged && (0.25..=0.75).contains(&t) {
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
        // at the window's right edge).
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

/// How opaque the rows a dragged layer can't be dropped on are drawn.
const UNDROPPABLE_OPACITY: f32 = 0.35;

/// What `add` draws in `ui`, dimmed if `dim`: the rows a dragged layer
/// can't be dropped on, so the ones it can stand out. The opacity is set and
/// put back rather than scoped in a child `Ui`, whose new id would move the
/// ids the groups' folding is kept under.
fn dimmed<R>(ui: &mut egui::Ui, dim: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let opacity = ui.opacity();
    if dim {
        ui.multiply_opacity(UNDROPPABLE_OPACITY);
    }
    let inner = add(ui);
    ui.set_opacity(opacity);
    inner
}

/// Node `node` of layer `layer`'s row, and under it the rows of its
/// children while it's unfolded.
fn node_row(
    ui: &mut egui::Ui,
    scene: &MeshScene,
    node: usize,
    layer: usize,
    shown: &Shown,
    actions: &mut Vec<Action>,
) {
    let n = &scene.nodes[node];
    let line = |ui: &mut egui::Ui, actions: &mut Vec<Action>| {
        if eye(
            ui,
            n.visible,
            "Visible",
            "Show or hide this node and the nodes under it",
        ) {
            actions.push(Action::SetNodeVisible(layer, node, !n.visible));
        }
        let mut text = egui::RichText::new(&n.name);
        if !n.visible {
            text = text.weak();
        }
        let active = shown.object == ActiveObject::Node { layer, node };
        let triangles: usize = n.mesh.as_ref().map_or(0, |mesh| {
            mesh.primitives.iter().map(|p| p.triangle_count()).sum()
        });
        // A right text, if only an empty one, keeps the name at the left.
        let count = match (&n.mesh, triangles) {
            (None, _) => String::new(),
            (Some(_), 1) => "1 triangle".to_owned(),
            (Some(_), t) => format!("{} triangles", widgets::format_count(t)),
        };
        let mut count = egui::RichText::new(count);
        if !n.visible {
            count = count.weak();
        }
        let response = ui.add(
            egui::Button::selectable(active, text)
                .right_text(count)
                .min_size(egui::vec2(ui.available_width(), 0.0)),
        );
        response.context_menu(|ui| {
            LayersPanel::node_menu(ui, scene, layer, node, actions);
        });
        if active && shown.reveals(layer, node) {
            if ui.clip_rect().contains_rect(response.rect) {
                shown.revealed.set(true);
            } else {
                response.scroll_to_me(Some(egui::Align::Center));
            }
        }
        if response.clicked() {
            actions.push(Action::ActivateNode(layer, node));
        }
        if let Some(mesh) = &n.mesh {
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
            response.on_hover_text(hover);
        }
    };
    let children: Vec<usize> = scene.children(Some(node)).collect();
    if children.is_empty() {
        ui.horizontal(|ui| {
            // Lined up with the rows that have an arrow.
            ui.add_space(ui.spacing().indent);
            line(ui, actions);
        });
        return;
    }
    let id = ui.make_persistent_id(("node", layer, node));
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let above_revealed = shown.reveal.as_ref().is_some_and(|(l, path)| {
        *l == layer && path.first() != Some(&node) && path.contains(&node)
    });
    if above_revealed {
        state.set_open(true);
    }
    state.show_header(ui, |ui| line(ui, actions)).body(|ui| {
        for child in children {
            node_row(ui, scene, child, layer, shown, actions);
        }
    });
}

/// The name of volume `k` of `crop`: what it does and its shape ("Crop
/// box", "Cut sphere"), numbered when there are several.
pub(crate) fn volume_name(crop: &Crop, k: usize) -> String {
    let v = &crop.volumes[k];
    let what = if v.cut { "Cut" } else { "Crop" };
    let shape = match v.shape {
        CropShape::Box => "box",
        CropShape::Sphere => "sphere",
    };
    if crop.volumes.len() > 1 {
        format!("{what} {shape} {}", k + 1)
    } else {
        format!("{what} {shape}")
    }
}

/// The icon of a volume that keeps what's inside it, or cuts it away.
pub(crate) fn volume_icon(cut: bool) -> &'static str {
    if cut { icons::SCISSORS } else { icons::CROP }
}

/// Crop volume `volume` of layer `layer`'s row: its eye, which turns it
/// off without losing it, and its name, which makes it the active object.
fn volume_row(
    ui: &mut egui::Ui,
    crop: &Crop,
    layer: usize,
    volume: usize,
    shown: &Shown,
    actions: &mut Vec<Action>,
) {
    let v = &crop.volumes[volume];
    ui.horizontal(|ui| {
        // Lined up with the rows that have an arrow.
        ui.add_space(ui.spacing().indent);
        if eye(
            ui,
            v.enabled,
            "On",
            "Turn the volume on or off: off, it cuts nothing but stays",
        ) {
            actions.push(Action::SetVolumeEnabled(layer, volume, !v.enabled));
        }
        let mut text = egui::RichText::new(format!(
            "{}  {}",
            volume_icon(v.cut),
            volume_name(crop, volume)
        ));
        if !v.enabled {
            text = text.weak();
        }
        let active = shown.object == ActiveObject::CropVolume { layer, volume };
        // A right text, if only an empty one, keeps the name at the left.
        let response = ui
            .add(
                egui::Button::selectable(active, text)
                    .right_text("")
                    .min_size(egui::vec2(ui.available_width(), 0.0)),
            )
            .on_hover_text(if v.cut {
                "Cuts away the layer's splats inside it"
            } else {
                "Keeps the layer's splats inside it (with several, inside any of them)"
            });
        if response.clicked() {
            actions.push(Action::ActivateVolume(layer, volume));
        }
        let fits = shown.selected_in == Some(layer);
        response
            .context_menu(|ui| LayersPanel::volume_menu(ui, crop, (layer, volume), fits, actions));
    });
}

/// An eye that shows or hides what its row is (or turns it on and off);
/// returns whether it was clicked. Named `name` for assistive technology
/// and tests, and checked while shown.
pub(crate) fn eye(ui: &mut egui::Ui, visible: bool, name: &str, hover: &str) -> bool {
    let mut text = egui::RichText::new(if visible {
        icons::EYE
    } else {
        icons::EYE_SLASH
    });
    if !visible {
        text = text.weak();
    }
    let response = ui.add(egui::Button::new(text).frame(false));
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, visible, name)
    });
    response.on_hover_text(hover).clicked()
}
