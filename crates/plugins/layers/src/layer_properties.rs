//! The active layer's sections: Look (its color and opacity) and Light
//! (how it takes part in the Scene's lighting).

use gw_core::{ColorAdjust, ContactShadowSettings, Edit, Layer, LayerChange};
use gw_plugin_api::egui;
use gw_plugin_api::{
    ActiveObject, EditorContext, Panel, PanelKind, Section, SectionGroup, gw_core, icons,
};
use gw_plugin_kit::widgets::{icon_toggle_default, value_line};

use crate::LayersPanel;

/// The Look section: the active layer's hue, saturation, brightness and
/// opacity.
#[derive(Default)]
pub struct LookSection {
    /// Color settings being dragged: (layer, current value).
    color_edit: Option<(usize, ColorAdjust)>,
}

impl LookSection {
    /// The active layer's color adjustment, as being dragged if it is.
    fn adjust(&self, ctx: &EditorContext<'_>) -> Option<ColorAdjust> {
        let doc = ctx.document();
        let layer = doc.layers().get(doc.active_layer())?;
        Some(
            self.color_edit
                .filter(|(i, _)| *i == doc.active_layer())
                .map_or(layer.adjust, |(_, current)| current),
        )
    }
}

impl Panel for LookSection {
    fn title(&self) -> &str {
        "Look"
    }

    fn icon(&self) -> &str {
        icons::PAINT_BUCKET
    }

    fn hint(&self) -> Option<&str> {
        Some("The active layer's hue, saturation, brightness and opacity.")
    }

    fn keywords(&self) -> &[&str] {
        &["color", "hue", "saturation", "brightness", "opacity"]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Section(Section::new(SectionGroup::Appearance))
    }

    fn edited(&self, ctx: &EditorContext<'_>) -> bool {
        self.adjust(ctx)
            .is_some_and(|adjust| adjust != ColorAdjust::IDENTITY)
    }

    fn can_reset(&self) -> bool {
        true
    }

    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        self.color_edit = None;
        let index = ctx.document().active_layer();
        let change = LayerChange::Adjust(ColorAdjust::IDENTITY);
        LayersPanel::change_layer(ctx, index, "Reset Look", change);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document().active_layer();
        let layer = ctx.document().layers()[index].clone();
        // Color: previewed while dragging, one undo step per drag. The
        // document keeps the old value until the drag ends.
        let mut adjust = self
            .color_edit
            .filter(|(i, _)| *i == index)
            .map_or(layer.adjust, |(_, current)| current);
        let mut changed = false;
        let mut active = false;
        let d = ColorAdjust::IDENTITY;
        let mut line = |label: &str, (value, default): (&mut f32, f32), range, suffix: &str| {
            let shown = format!("{default}{suffix}");
            let r = value_line(ui, label, (value, &default), &shown, |ui, v| {
                ui.add(egui::Slider::new(v, range).suffix(suffix))
            });
            changed |= r.changed();
            active |= r.dragged() || r.has_focus();
        };
        line("Hue", (&mut adjust.hue_deg, d.hue_deg), -180.0..=180.0, "°");
        line(
            "Saturation",
            (&mut adjust.saturation, d.saturation),
            0.0..=2.0,
            "",
        );
        line(
            "Brightness",
            (&mut adjust.brightness, d.brightness),
            0.0..=2.0,
            "",
        );
        line("Opacity", (&mut adjust.opacity, d.opacity), 0.0..=1.0, "");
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
    }
}

/// The Light section: whether the active layer casts and receives contact
/// shadows and is relit, as icon toggles on its row; in it, the settings
/// that need their explanation at hand.
pub struct LightSection;

/// What contact shadows are, for the toggles' tooltips.
const CONTACT: &str = "Contact shadows: soft shadows from the sky between meshes and splats \
                       (turned on in the Scene's Contact Shadows).";

impl Panel for LightSection {
    fn title(&self) -> &str {
        "Light"
    }

    fn icon(&self) -> &str {
        icons::LIGHTBULB
    }

    fn hint(&self) -> Option<&str> {
        Some("How the active layer takes part in lighting: contact shadows and relighting.")
    }

    fn keywords(&self) -> &[&str] {
        &["shadows", "relit", "relight", "baked", "contact shadows"]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Section(Section {
            order: 10,
            ..Section::new(SectionGroup::Appearance)
        })
    }

    fn edited(&self, ctx: &EditorContext<'_>) -> bool {
        let doc = ctx.document();
        doc.layers().get(doc.active_layer()).is_some_and(|layer| {
            // What a new layer starts with.
            let default = Layer::new("");
            layer.contact_shadows != ContactShadowSettings::default()
                || layer.relit != default.relit
                || layer.light_baked != default.light_baked
        })
    }

    fn can_reset(&self) -> bool {
        true
    }

    /// Contact shadows, relit and light baked in as a new layer has them.
    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        let layer = ctx.document().active_layer();
        let default = Layer::new("");
        let changes = [
            LayerChange::ContactShadows(ContactShadowSettings::default()),
            LayerChange::Relit(default.relit),
            LayerChange::LightBaked(default.light_baked),
        ];
        let edits = changes
            .into_iter()
            .map(|change| Edit::ChangeLayer { layer, change })
            .collect();
        ctx.edit("Reset Light", Edit::Batch(edits));
    }

    /// Casts, receives and (splats) relit: the settings a glance should
    /// tell, so they're on the row.
    fn row_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document().active_layer();
        let layer = ctx.document().layers()[index].clone();
        let default = Layer::new("");
        ui.spacing_mut().item_spacing.x = 2.0;
        // Right to left: the last one first.
        if !layer.is_mesh()
            && icon_toggle_default(
                ui,
                (layer.relit, default.relit),
                icons::SUN,
                "Relit",
                "Follows the environment and the sun when splats are relit (the \
                 Scene's Relight). Turn it off for splats that aren't lit surfaces, like a sky, or \
                 that already have the scene's light (like a mesh baked to splats).",
            )
            .clicked()
        {
            let change = LayerChange::Relit(!layer.relit);
            LayersPanel::change_layer(ctx, index, "Relit", change);
        }
        let mut contact = layer.contact_shadows;
        if icon_toggle_default(
            ui,
            (contact.receives, default.contact_shadows.receives),
            icons::SQUARE_HALF_BOTTOM,
            "Receives shadows",
            &format!("{CONTACT}\n\nGets darker where something blocks its sky."),
        )
        .clicked()
        {
            contact.receives = !contact.receives;
        }
        if icon_toggle_default(
            ui,
            (contact.casts, default.contact_shadows.casts),
            icons::CIRCLE_HALF_TILT,
            "Casts shadows",
            &format!(
                "{CONTACT}\n\nBlocks the sky for the layers around it. Turning this off for \
                 big or far-away layers (like the rest of a neighborhood) also makes contact \
                 shadows faster, and for meshes keeps the shadow maps sharp."
            ),
        )
        .clicked()
        {
            contact.casts = !contact.casts;
        }
        if contact != layer.contact_shadows {
            let change = LayerChange::ContactShadows(contact);
            LayersPanel::change_layer(ctx, index, "Contact Shadow Settings", change);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let index = ctx.document().active_layer();
        let layer = ctx.document().layers()[index].clone();
        if layer.is_mesh() {
            ui.label(
                egui::RichText::new("A mesh casts and receives shadows as set on the row.").weak(),
            );
            scene_light_link(ui, ctx);
            return;
        }
        let default = Layer::new("");
        let mut contact = layer.contact_shadows;
        let captured = default.contact_shadows.captured;
        value_line(
            ui,
            "",
            (&mut contact.captured, &captured),
            on_off(captured),
            |ui, v| {
                ui.checkbox(v, "Part of the capture").on_hover_text(
                    "Captured together with what's around it, so how those splats shade each \
                 other is in their colors already and isn't added again. Turn it off for \
                 splats added to the scene (like a model baked to splats): they then shade \
                 the captured splats, and are shaded by everything, as meshes are.",
                )
            },
        );
        if contact != layer.contact_shadows {
            let change = LayerChange::ContactShadows(contact);
            LayersPanel::change_layer(ctx, index, "Contact Shadow Settings", change);
        }
        let mut baked = layer.light_baked;
        let unbaked = default.light_baked;
        value_line(ui, "", (&mut baked, &unbaked), on_off(unbaked), |ui, v| {
            ui.checkbox(v, "Light baked in").on_hover_text(
                "The scene's light is in the splats' colors already (Mesh to Splats, Bake \
                 Lighting): they're shown as they are, without the exposure and contact \
                 shadows that would light them a second time.",
            )
        });
        if baked != layer.light_baked {
            let change = LayerChange::LightBaked(baked);
            LayersPanel::change_layer(ctx, index, "Light Baked In", change);
        }
        scene_light_link(ui, ctx);
    }
}

/// A switch as a value line's reset button says it.
fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// The way from a layer's Light to the light itself, which is the Scene's.
fn scene_light_link(ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
    ui.add_space(4.0);
    if ui
        .link(format!("Scene light {}", icons::CARET_RIGHT))
        .on_hover_text("The environment, the sun and relighting: the Scene's, for every layer.")
        .clicked()
    {
        ctx.set_active_object(ActiveObject::Scene);
    }
}
