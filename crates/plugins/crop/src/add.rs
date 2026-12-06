//! Crop, on the rail (Clean up) and in Edit: adds a crop volume to the
//! active splat layer and selects it (makes it the active object). Fitted
//! to the selection, it clears that first, in the same undo step: a part is
//! selected instead of splats, and a cutting volume would otherwise hide
//! selected splats, to show up selected again once it changes.

use gw_core::crop::{Crop, CropShape, CropVolume, fit_box};
use gw_core::{Edit, Faces, LayerChange, SelectionMode, Splats};
use gw_plugin_api::egui;
use gw_plugin_api::{ActiveObject, EditorContext, Menu, MenuItem, Role, gw_core, icons};

pub(crate) struct AddCrop;

impl MenuItem for AddCrop {
    fn name(&self) -> &str {
        "Crop"
    }

    fn menu(&self) -> Menu {
        Menu::Edit
    }

    fn group(&self) -> &str {
        "crop"
    }

    fn shortcut(&self) -> Option<egui::KeyboardShortcut> {
        Some(egui::KeyboardShortcut::new(
            egui::Modifiers::NONE,
            egui::Key::C,
        ))
    }

    fn role(&self) -> Option<Role> {
        Some(Role::CleanUp)
    }

    fn icon(&self) -> &str {
        icons::CROP
    }

    fn hint(&self) -> Option<&str> {
        Some(
            "Adds a crop volume, which hides the splats outside it until the cut is applied: \
             the first around the selection or the layer, keeping what's inside; more cut \
             away what's inside them",
        )
    }

    fn keywords(&self) -> &[&str] {
        &["trim", "cut", "clip", "bounds", "box", "crop volume"]
    }

    fn disabled_hint(&self) -> Option<&str> {
        Some("Make a splat layer active to crop it.")
    }

    fn enabled(&self, ctx: &EditorContext<'_>) -> bool {
        let doc = ctx.document();
        ctx.can_edit() && !doc.layers()[doc.active_layer()].is_mesh()
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let doc = ctx.document();
        let layer = doc.active_layer();
        let selected = fit_box(doc, layer, true);
        let crop = doc.layers()[layer]
            .crop
            .clone()
            .filter(|c| !c.volumes.is_empty());
        let (crop, volume) = match crop {
            None => {
                let Some((lo, hi)) = selected.or_else(|| fit_box(doc, layer, false)) else {
                    ctx.set_status("The layer has no splats to crop");
                    return;
                };
                (Crop::around(CropShape::Box, lo, hi), 0)
            }
            Some(mut crop) => {
                // Around the selection, or half the size of the active
                // volume (or the last); cutting, as further volumes mostly
                // take away.
                let mut v = match selected {
                    Some((lo, hi)) => CropVolume::around(CropShape::Box, lo, hi),
                    None => {
                        let base = match ctx.active_object() {
                            ActiveObject::CropVolume { volume, .. } => volume,
                            _ => crop.volumes.len() - 1,
                        };
                        let mut v = crop.volumes[base];
                        v.volume.scale *= 0.5;
                        v.enabled = true;
                        v
                    }
                };
                v.cut = true;
                crop.volumes.push(v);
                let volume = crop.volumes.len() - 1;
                (crop, volume)
            }
        };
        let mut edits = Vec::new();
        if selected.is_some() {
            edits.push(Edit::Select {
                splats: Splats::All,
                mode: SelectionMode::Subtract,
            });
            edits.push(Edit::SelectFaces {
                faces: Faces::All,
                mode: SelectionMode::Subtract,
            });
        }
        let change = LayerChange::Crop(Some(crop));
        edits.push(Edit::ChangeLayer { layer, change });
        ctx.edit("Add Crop Volume", Edit::Batch(edits));
        ctx.set_active_object(ActiveObject::CropVolume { layer, volume });
    }
}
