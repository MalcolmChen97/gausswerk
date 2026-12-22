//! The active layer's sections: Look (its color and opacity) and Light
//! (how it takes part in the Scene's lighting).

use gw_core::{ColorAdjust, ContactShadowSettings, Edit, Layer, LayerChange};
use gw_plugin_api::{
    ActiveObject, EditorContext, Panel, PanelAbout, PanelKind, Section, SectionGroup, SectionRow,
    egui, gw_core, icons,
};
use gw_plugin_kit::widgets::{checkbox_line, icon_toggle_default, value_line};

use crate::LayersPanel;

/// The Look section: the active layer's hue, saturation, brightness and
/// opacity.
#[derive(Default)]
pub(crate) struct LookSection {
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
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section::new(SectionGroup::Appearance)),
            icon: icons::PAINT_BUCKET,
            description: "The active layer's hue, saturation, brightness and opacity.",
            keywords: &["color", "hue", "saturation", "brightness", "opacity"],
            order: 0,
            ..PanelAbout::new("look", "Look")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        SectionRow {
            edited: self
                .adjust(ctx)
                .is_some_and(|adjust| adjust != ColorAdjust::IDENTITY),
            resettable: true,
            ..SectionRow::default()
        }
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
#[derive(Default)]
pub(crate) struct LightSection {
    /// The captured light being dragged: (layer, current value).
    captured_edit: Option<(usize, f32)>,
}

impl LightSection {
    /// The slider of splat layer `index`'s captured light: previewed while
    /// dragged, one undo step per drag.
    fn captured_light_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        (index, layer): (usize, &Layer),
    ) {
        let default = Layer::new("").captured_light;
        let mut light = self
            .captured_edit
            .filter(|(i, _)| *i == index)
            .map_or(layer.captured_light, |(_, current)| current);
        let relit = ctx.lighting().relight && layer.relit;
        let shown = format!("{default}×");
        let r = value_line(
            ui,
            "Captured light",
            (&mut light, &default),
            &shown,
            |ui, v| {
                let slider = egui::Slider::new(v, 0.25..=4.0)
                    .logarithmic(true)
                    .suffix("×");
                ui.add_enabled(relit, slider)
                    .on_hover_text(
                        "How bright the sky was when this layer was captured, relative to the \
                         environment map. Raise it if the layer looks too bright relit, lower \
                         it if it looks too dark.",
                    )
                    .on_disabled_hover_text(
                        "Only for relit layers: turn on the Scene's Relight, and Relit on this \
                         section's row.",
                    )
            },
        );
        if r.changed() {
            self.captured_edit = Some((index, light));
        }
        if self.captured_edit.is_none_or(|(i, _)| i != index) {
            return;
        }
        if r.dragged() || r.has_focus() {
            let preview = Layer {
                captured_light: light,
                ..layer.clone()
            };
            ctx.preview_layer(index, preview);
        } else {
            self.captured_edit = None;
            let change = LayerChange::CapturedLight(light);
            LayersPanel::change_layer(ctx, index, "Captured Light", change);
        }
    }
}

/// What contact shadows are, for the toggles' tooltips.
const CONTACT: &str = "Contact shadows: soft shadows from the sky between meshes and splats \
                       (turned on in the Scene's Contact Shadows).";

impl Panel for LightSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section::new(SectionGroup::Appearance)),
            order: 10,
            icon: icons::LIGHTBULB,
            description: "How the active layer takes part in lighting: contact shadows and relighting.",
            keywords: &[
                "shadows",
                "relit",
                "relight",
                "captured light",
                "baked",
                "contact shadows",
            ],
            ..PanelAbout::new("light", "Light")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let doc = ctx.document();
        let edited = doc.layers().get(doc.active_layer()).is_some_and(|layer| {
            // What a new layer starts with.
            let default = Layer::new("");
            layer.contact_shadows != ContactShadowSettings::default()
                || layer.relit != default.relit
                || layer.captured_light != default.captured_light
                || layer.light_baked != default.light_baked
        });
        SectionRow {
            edited,
            resettable: true,
            ..SectionRow::default()
        }
    }

    /// The settings as a new layer has them.
    fn reset(&mut self, ctx: &mut EditorContext<'_>) {
        self.captured_edit = None;
        let layer = ctx.document().active_layer();
        let default = Layer::new("");
        let mut changes = vec![
            LayerChange::ContactShadows(ContactShadowSettings::default()),
            LayerChange::Relit(default.relit),
        ];
        if !ctx.document().layers()[layer].is_mesh() {
            changes.push(LayerChange::CapturedLight(default.captured_light));
            changes.push(LayerChange::LightBaked(default.light_baked));
        }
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
        self.captured_light_ui(ui, ctx, (index, &layer));
        let default = Layer::new("");
        let mut contact = layer.contact_shadows;
        let captured = default.contact_shadows.captured;
        checkbox_line(ui, "Part of the capture", (&mut contact.captured, captured)).on_hover_text(
            "Captured together with what's around it, so how those splats shade each \
             other is in their colors already and isn't added again. Turn it off for \
             splats added to the scene (like a model baked to splats): they then shade \
             the captured splats, and are shaded by everything, as meshes are.",
        );
        if contact != layer.contact_shadows {
            let change = LayerChange::ContactShadows(contact);
            LayersPanel::change_layer(ctx, index, "Contact Shadow Settings", change);
        }
        let mut baked = layer.light_baked;
        let unbaked = default.light_baked;
        checkbox_line(ui, "Light baked in", (&mut baked, unbaked)).on_hover_text(
            "The scene's light is in the splats' colors already (Splats from Mesh, Bake \
             Lighting): they're shown as they are, without the exposure and contact \
             shadows that would light them a second time.",
        );
        if baked != layer.light_baked {
            let change = LayerChange::LightBaked(baked);
            LayersPanel::change_layer(ctx, index, "Light Baked In", change);
        }
        scene_light_link(ui, ctx);
    }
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
