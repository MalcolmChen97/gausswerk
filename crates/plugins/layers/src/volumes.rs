//! Crop volumes in the panel: their headers with what they cut, their
//! menus, and their actions (turning them on and off, fitting, applying and
//! removing them).

use gw_core::{Edit, LayerChange};
use gw_plugin_api::egui;
use gw_plugin_api::{ActiveObject, EditorContext, glam, gw_core, icons};
use gw_plugin_kit::widgets;

use crate::{Action, LayersPanel, count_line};

/// The edit that applies crop volume `volume` of layer `layer` alone:
/// `None` if it's off or gone. `Edit::ApplyCrop` applies the volumes that
/// are on, so the others are turned off for it and back on after it, in
/// one undo step.
fn apply_volume(doc: &gw_core::Document, layer: usize, volume: usize) -> Option<Edit> {
    let crop = doc.layers()[layer].crop.clone()?;
    if !crop.volumes.get(volume)?.enabled {
        return None;
    }
    let others_on = crop
        .volumes
        .iter()
        .enumerate()
        .any(|(k, v)| k != volume && v.enabled);
    if !others_on {
        return Some(Edit::ApplyCrop { layer });
    }
    let mut alone = crop.clone();
    for (k, v) in alone.volumes.iter_mut().enumerate() {
        v.enabled = k == volume;
    }
    let mut rest = crop;
    rest.volumes.remove(volume);
    let crop = |crop| Edit::ChangeLayer {
        layer,
        change: LayerChange::Crop(Some(crop)),
    };
    Some(Edit::Batch(vec![
        crop(alone),
        Edit::ApplyCrop { layer },
        crop(rest),
    ]))
}

impl LayersPanel {
    /// The crop volumes' actions.
    pub(super) fn run_volume(ctx: &mut EditorContext<'_>, action: Action) {
        let doc = ctx.document();
        match action {
            Action::ActivateVolume(layer, volume) => {
                ctx.set_active_object(ActiveObject::CropVolume { layer, volume });
            }
            Action::SetVolumeEnabled(layer, volume, enabled) => {
                let mut crop = doc.layers()[layer].crop.clone();
                let Some(v) = crop.as_mut().and_then(|c| c.volumes.get_mut(volume)) else {
                    return;
                };
                v.enabled = enabled;
                let name = if enabled {
                    "Crop Volume On"
                } else {
                    "Crop Volume Off"
                };
                Self::change_layer(ctx, layer, name, LayerChange::Crop(crop));
            }
            Action::ApplyCrop(layer) => {
                Self::apply_crop(ctx, layer, "Apply Crop", Edit::ApplyCrop { layer });
            }
            Action::ApplyVolume(layer, volume) => {
                let Some(edit) = apply_volume(doc, layer, volume) else {
                    return;
                };
                Self::apply_crop(ctx, layer, "Apply Crop Volume", edit);
            }
            Action::FitVolume(layer, volume) => {
                let Some(mut crop) = doc.layers()[layer].crop.clone() else {
                    return;
                };
                let (Some(v), Some((lo, hi))) = (
                    crop.volumes.get_mut(volume),
                    gw_core::crop::fit_box(doc, layer, true),
                ) else {
                    return;
                };
                v.volume = gw_core::crop::CropVolume::around(v.shape, lo, hi).volume;
                let change = LayerChange::Crop(Some(crop));
                Self::change_layer(ctx, layer, "Fit Crop Volume", change);
            }
            Action::RemoveVolume(layer, volume) => {
                let Some(mut crop) = doc.layers()[layer].crop.clone() else {
                    return;
                };
                if volume >= crop.volumes.len() {
                    return;
                }
                crop.volumes.remove(volume);
                // Without volumes, no crop.
                let crop = (!crop.volumes.is_empty()).then_some(crop);
                Self::change_layer(ctx, layer, "Remove Crop Volume", LayerChange::Crop(crop));
                ctx.set_active_layer(layer);
            }
            _ => {}
        }
    }

    /// Crop volume `volume` of layer `layer`'s header: its name, with its
    /// commands in ⋯ at the right, and a line with its layer and what the
    /// volume cuts by itself (what applying it deletes).
    pub(super) fn volume_header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &EditorContext<'_>,
        layer: usize,
        volume: usize,
        actions: &mut Vec<Action>,
    ) {
        let doc = ctx.document();
        let Some(crop) = doc.layers()[layer].crop.as_ref() else {
            return;
        };
        let cut = self.volume_cut(ctx, layer, volume);
        ui.horizontal(|ui| {
            let name = format!(
                "{}  {}",
                crate::tree::volume_icon(crop.volumes[volume].cut),
                crate::tree::volume_name(crop, volume)
            );
            ui.add(egui::Label::new(egui::RichText::new(name).strong().size(15.0)).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let fits = ctx.counts().selected > 0 && doc.active_layer() == layer;
                ui.menu_button(icons::DOTS_THREE, |ui| {
                    Self::volume_menu(ui, crop, (layer, volume), fits, actions);
                })
                .response
                .on_hover_text("Apply or remove the volume.");
            });
        });
        let line = format!(
            "{} · {} splats cut",
            doc.layers()[layer].name,
            widgets::format_count(cut)
        );
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(count_line(line));
    }

    /// How many of layer `layer`'s splats its crop volume `volume` cuts
    /// by itself, whatever the other volumes cut and whether it's on.
    fn volume_cut(&mut self, ctx: &EditorContext<'_>, layer: usize, volume: usize) -> usize {
        let doc = ctx.document();
        *self.cuts.get(doc, (layer, volume), || {
            let Some(&v) = doc.layers()[layer]
                .crop
                .as_ref()
                .and_then(|c| c.volumes.get(volume))
            else {
                return 0;
            };
            let alone = gw_core::crop::Crop {
                volumes: vec![gw_core::crop::CropVolume { enabled: true, ..v }],
            };
            let positions = &doc.splats().positions;
            doc.layer_indices(layer)
                .into_iter()
                .filter(|&i| !alone.keeps(glam::Vec3::from(positions[i as usize])))
                .count()
        })
    }

    /// Makes `edit`, which applies crop volumes of layer `layer`, makes
    /// the layer the active object, and says how many splats it deleted.
    fn apply_crop(ctx: &mut EditorContext<'_>, layer: usize, name: &str, edit: Edit) {
        let before = ctx.document().live_count();
        ctx.edit(name, edit);
        ctx.set_active_layer(layer);
        let deleted = before.saturating_sub(ctx.document().live_count());
        ctx.say(format!("Deleted {} splats", widgets::format_count(deleted)));
    }

    /// "Apply all volumes", for layer `layer`'s `crop`.
    pub(super) fn apply_all_button(
        ui: &mut egui::Ui,
        crop: &gw_core::crop::Crop,
        layer: usize,
        actions: &mut Vec<Action>,
    ) {
        if ui
            .add_enabled(crop.is_on(), egui::Button::new("Apply all volumes"))
            .on_hover_text(
                "Delete the splats the layer's crop volumes cut away, and remove the volumes \
                 (those turned off stay)",
            )
            .on_disabled_hover_text("Every volume is off: turn one on first.")
            .clicked()
        {
            actions.push(Action::ApplyCrop(layer));
            ui.close();
        }
    }

    /// The commands for crop volume `volume` of layer `layer` (with
    /// `crop`): in its row's context menu and in its header's ⋯. They act
    /// on the volume without selecting it, so Fit to selection (offered when
    /// `fits`: splats of the layer are selected) can use the selection.
    pub(super) fn volume_menu(
        ui: &mut egui::Ui,
        crop: &gw_core::crop::Crop,
        (layer, volume): (usize, usize),
        fits: bool,
        actions: &mut Vec<Action>,
    ) {
        if ui
            .add_enabled(fits, egui::Button::new("Fit to selection"))
            .on_hover_text("Size and place the volume around the selected splats.")
            .on_disabled_hover_text("Select splats of the layer first.")
            .clicked()
        {
            actions.push(Action::FitVolume(layer, volume));
            ui.close();
        }
        let on = crop.volumes.get(volume).is_some_and(|v| v.enabled);
        if ui
            .add_enabled(on, egui::Button::new("Apply this volume"))
            .on_hover_text(
                "Delete the splats this volume cuts away, and remove it; the layer's other \
                 volumes stay",
            )
            .on_disabled_hover_text("The volume is off: turn it on first.")
            .clicked()
        {
            actions.push(Action::ApplyVolume(layer, volume));
            ui.close();
        }
        if crop.volumes.len() > 1 {
            Self::apply_all_button(ui, crop, layer, actions);
        }
        ui.separator();
        if ui
            .button("Remove")
            .on_hover_text("Remove the volume; no splat is deleted.")
            .clicked()
        {
            actions.push(Action::RemoveVolume(layer, volume));
            ui.close();
        }
    }
}
