//! The Layer section of the Properties panel: the active layer's color
//! adjustment, contact shadows and relighting.

use gw_core::{ColorAdjust, Layer, LayerChange};
use gw_plugin_api::egui;
use gw_plugin_api::{EditorContext, Panel, PanelCategory, gw_core};

use crate::LayersPanel;

#[derive(Default)]
pub struct LayerProperties {
    /// Color settings being dragged: (layer, current value).
    color_edit: Option<(usize, ColorAdjust)>,
}

impl Panel for LayerProperties {
    fn title(&self) -> &str {
        "Layer"
    }

    fn icon(&self) -> &str {
        gw_plugin_api::icons::PAINT_BUCKET
    }

    fn hint(&self) -> Option<&str> {
        Some("The active layer's color, contact shadows and relighting")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "hue",
            "saturation",
            "brightness",
            "opacity",
            "relit",
            "shadows",
        ]
    }

    fn category(&self) -> PanelCategory {
        PanelCategory::Scene
    }

    fn in_properties(&self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document().active_layer();
        let layer = ctx.document().layers()[index].clone();
        let kind = if layer.is_mesh() { "mesh" } else { "splats" };
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(&layer.name).strong());
            ui.label(egui::RichText::new(kind).weak());
        });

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
                let change = LayerChange::Adjust(adjust);
                LayersPanel::change_layer(ctx, index, "Adjust Layer Color", change);
            }
        }
        if ui
            .add_enabled(
                layer.adjust != ColorAdjust::IDENTITY,
                egui::Button::new("Reset color"),
            )
            .on_disabled_hover_text("The color isn't changed.")
            .clicked()
        {
            let change = LayerChange::Adjust(ColorAdjust::IDENTITY);
            LayersPanel::change_layer(ctx, index, "Reset Layer Color", change);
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
            let change = LayerChange::ContactShadows(contact);
            LayersPanel::change_layer(ctx, index, "Contact Shadow Settings", change);
        }

        if !layer.is_mesh() {
            let mut relit = layer.relit;
            ui.checkbox(&mut relit, "Relit").on_hover_text(
                "Follows the environment and the sun when splats are relit (Lighting tab). \
                 Turn it off for splats that aren't lit surfaces, like a sky, or that \
                 already have the scene's light (like a mesh baked to splats).",
            );
            if relit != layer.relit {
                LayersPanel::change_layer(ctx, index, "Relit", LayerChange::Relit(relit));
            }
            let mut baked = layer.light_baked;
            ui.checkbox(&mut baked, "Light baked in").on_hover_text(
                "The scene's light is in the splats' colors already (Mesh to Splats, Bake \
                 Lighting): they're shown as they are, without the exposure and contact \
                 shadows that would light them a second time.",
            );
            if baked != layer.light_baked {
                let change = LayerChange::LightBaked(baked);
                LayersPanel::change_layer(ctx, index, "Light Baked In", change);
            }
        }
    }
}
