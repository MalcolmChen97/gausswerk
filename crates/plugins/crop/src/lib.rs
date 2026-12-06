//! Editing the active layer's crop (`gw_core::crop`): boxes and spheres
//! that keep what's inside them or cut it away. One volume at a time is
//! edited: face handles resize it, a gizmo moves and turns it, and pressing
//! another volume's handle edits that one. Apply turns the cut into deleted
//! splats.

use glam::{Mat4, Vec3};
use gw_core::crop::{Crop, CropShape, CropVolume, cut, fit_box};
use gw_core::{Edit, Layer, LayerChange};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{EditorContext, Role, Tool, ToolContext, ToolKey, glam, gw_core, icons};
use gw_plugin_kit::widgets;

use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::overlay::to_screen;

/// The Crop plugin.
pub struct CropPlugin;

impl gw_plugin_api::Plugin for CropPlugin {
    fn name(&self) -> &str {
        "Crop"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(CropTool::default());
    }
}

/// Outlines of keeping volumes.
const KEEP: Color32 = Color32::from_rgb(255, 150, 50);
/// Outlines of cutting volumes.
const CUT: Color32 = Color32::from_rgb(235, 70, 90);
/// How close (in points) the pointer must be to grab a face handle.
const HANDLE_REACH: f32 = 9.0;
/// Segments per circle of a drawn sphere.
const CIRCLE_SEGMENTS: usize = 48;

/// An edit asked for in the options bar.
#[derive(Clone, Copy, Debug)]
enum Action {
    Add(CropShape),
    /// Edit another volume.
    Select(usize),
    FitToSelection,
    SetShape(CropShape),
    SetCut(bool),
    SetEnabled(bool),
    RemoveVolume,
    Apply,
    Remove,
}

/// A face handle being dragged.
struct FaceDrag {
    axis: usize,
    /// Which face: the one at +1 or −1 along `axis`.
    sign: f32,
    start: CropVolume,
    start_pointer: Pos2,
}

/// What `options_ui` shows, as `update` last saw it.
#[derive(Default)]
struct Seen {
    /// The active layer, if it's a splat layer.
    layer: Option<usize>,
    crop: Option<Crop>,
    has_selection: bool,
}

#[derive(Default)]
pub struct CropTool {
    gizmo: Gizmo,
    /// A gizmo drag: the gizmo transform as the drag left it.
    gizmo_drag: Option<Transform>,
    face_drag: Option<FaceDrag>,
    /// The volume being edited (an index into the crop's volumes).
    active: usize,
    seen: Seen,
    note: Option<String>,
}

/// `crop` with volume `k` replaced by `volume`.
fn with_volume(crop: &Crop, k: usize, volume: CropVolume) -> Crop {
    let mut crop = crop.clone();
    crop.volumes[k] = volume;
    crop
}

impl CropTool {
    /// The options bar, and the edit asked for there, if any.
    fn options_row(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut pending = None;
        if self.seen.layer.is_none() {
            ui.label("Make a splat layer active to crop it");
            return pending;
        }
        let crop = self.seen.crop.clone().filter(|c| !c.volumes.is_empty());
        for shape in CropShape::ALL {
            let hover = match (&crop, self.seen.has_selection) {
                (None, _) => "A crop around the bulk of the active layer",
                (Some(_), true) => "Another volume, around the selected splats, cutting them away",
                (Some(_), false) => "Another volume, cutting away what's inside it",
            };
            let label = format!("Add {}", shape.label().to_lowercase());
            let text = format!("{} {}", icons::PLUS, shape_icon(shape));
            let response = ui.button(egui::RichText::new(text).size(widgets::ICON_SIZE));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
            });
            if response
                .on_hover_text(format!("{label}: {hover}"))
                .clicked()
            {
                pending = Some(Action::Add(shape));
            }
        }
        let Some(crop) = crop else {
            if let Some(note) = &self.note {
                ui.label(egui::RichText::new(note).small().weak());
            }
            return pending;
        };
        let active = self.active.min(crop.volumes.len() - 1);
        ui.separator();
        if crop.volumes.len() > 1 {
            egui::ComboBox::from_id_salt("crop volume")
                .selected_text(volume_label(&crop, active))
                .show_ui(ui, |ui| {
                    for k in 0..crop.volumes.len() {
                        if ui
                            .selectable_label(k == active, volume_label(&crop, k))
                            .clicked()
                        {
                            pending = Some(Action::Select(k));
                        }
                    }
                })
                .response
                .on_hover_text("The volume being edited");
        }
        let v = crop.volumes[active];
        for shape in CropShape::ALL {
            if widgets::icon_toggle(ui, v.shape == shape, shape_icon(shape), shape.label())
                .clicked()
                && v.shape != shape
            {
                pending = Some(Action::SetShape(shape));
            }
        }
        for (cut, icon, label) in [
            (
                false,
                icons::BOUNDING_BOX,
                "Keep what's inside (with several, what's inside any of them)",
            ),
            (true, icons::SCISSORS, "Cut away what's inside"),
        ] {
            if widgets::icon_toggle(ui, v.cut == cut, icon, label).clicked() && v.cut != cut {
                pending = Some(Action::SetCut(cut));
            }
        }
        ui.separator();
        let mut enabled = crop.is_on();
        if ui
            .checkbox(&mut enabled, "On")
            .on_hover_text("Turned off, the crop is kept but cuts nothing")
            .changed()
        {
            pending = Some(Action::SetEnabled(enabled));
        }
        if ui
            .button("Apply crop")
            .on_hover_text("Delete what the crop cuts and remove the crop (Enter)")
            .clicked()
        {
            pending = Some(Action::Apply);
        }
        let has_selection = self.seen.has_selection;
        let several = crop.volumes.len() > 1;
        let picked = widgets::more_options(ui, |ui| {
            let mut picked = None;
            if ui
                .add_enabled(has_selection, egui::Button::new("Fit to selection"))
                .on_hover_text("Fit the volume being edited around the selected splats")
                .on_disabled_hover_text("Select splats of the layer first")
                .clicked()
            {
                picked = Some(Action::FitToSelection);
            }
            if ui
                .add_enabled(several, egui::Button::new("Remove volume"))
                .on_hover_text("Remove the volume being edited")
                .on_disabled_hover_text("The crop's only volume: Remove crop removes it")
                .clicked()
            {
                picked = Some(Action::RemoveVolume);
            }
            if ui
                .button("Remove crop")
                .on_hover_text("Remove the crop with all its volumes; nothing is deleted")
                .clicked()
            {
                picked = Some(Action::Remove);
            }
            picked
        });
        if let Some(action) = picked.flatten() {
            pending = Some(action);
        }
        if let Some(note) = &self.note {
            ui.label(egui::RichText::new(note).small().weak());
        }
        pending
    }

    fn act(&mut self, ctx: &mut EditorContext<'_>, index: usize, action: Action) {
        let doc = ctx.document();
        // A crop without volumes (only a plugin could make one) is as none.
        let crop = doc.layers()[index]
            .crop
            .clone()
            .filter(|c| !c.volumes.is_empty());
        let active = crop.as_ref().map(|c| c.volumes[self.active]);
        let edit = |v: CropVolume| crop.as_ref().map(|c| with_volume(c, self.active, v));
        let (new_crop, name) = match action {
            Action::Add(shape) => {
                let Some(crop) = crop else {
                    let Some((lo, hi)) = fit_box(doc, index, false) else {
                        self.note = Some("The layer has no splats".into());
                        return;
                    };
                    self.active = 0;
                    self.set_crop(ctx, index, Some(Crop::around(shape, lo, hi)), "Add Crop");
                    return;
                };
                // Around the selection, or half the size of the volume being
                // edited; cutting, as further volumes mostly take away.
                let mut volume = match fit_box(doc, index, true) {
                    Some((lo, hi)) => CropVolume::around(shape, lo, hi),
                    None => {
                        let mut v = crop.volumes[self.active];
                        v.shape = shape;
                        v.volume.scale *= 0.5;
                        v
                    }
                };
                volume.cut = true;
                let mut new = crop;
                new.volumes.push(volume);
                self.active = new.volumes.len() - 1;
                (Some(new), "Add Crop Volume")
            }
            Action::Select(k) => {
                self.active = k;
                return;
            }
            Action::FitToSelection => {
                let Some((lo, hi)) = fit_box(doc, index, true) else {
                    self.note = Some("Select splats of this layer first".into());
                    return;
                };
                let Some(v) = active else { return };
                let fitted = CropVolume::around(v.shape, lo, hi);
                let volume = CropVolume {
                    volume: fitted.volume,
                    ..v
                };
                (edit(volume), "Fit Crop")
            }
            Action::SetShape(shape) => {
                let Some(v) = active else { return };
                (edit(CropVolume { shape, ..v }), "Crop Shape")
            }
            Action::SetCut(cut) => {
                let Some(v) = active else { return };
                (edit(CropVolume { cut, ..v }), "Crop Keep/Cut")
            }
            Action::SetEnabled(enabled) => {
                let name = if enabled { "Crop On" } else { "Crop Off" };
                let crop = crop.map(|mut c| {
                    for v in &mut c.volumes {
                        v.enabled = enabled;
                    }
                    c
                });
                (crop, name)
            }
            Action::RemoveVolume => {
                let Some(mut c) = crop else { return };
                c.volumes.remove(self.active);
                self.active = self.active.saturating_sub(1);
                // Without volumes, no crop.
                ((!c.volumes.is_empty()).then_some(c), "Remove Crop Volume")
            }
            Action::Apply => {
                match cut(doc, index) {
                    Some(cut) => {
                        self.note = Some(format!(
                            "Deleted {} splats",
                            widgets::format_count(cut.len())
                        ));
                        ctx.edit("Apply Crop", Edit::ApplyCrop { layer: index });
                    }
                    None => self.note = Some("Turn the crop on first".into()),
                }
                return;
            }
            Action::Remove => (None, "Remove Crop"),
        };
        self.set_crop(ctx, index, new_crop, name);
    }

    /// Gives layer `index` the crop `crop`, as one edit.
    fn set_crop(&self, ctx: &mut EditorContext<'_>, index: usize, crop: Option<Crop>, name: &str) {
        let change = LayerChange::Crop(crop);
        ctx.edit(
            name,
            Edit::ChangeLayer {
                layer: index,
                change,
            },
        );
    }

    /// Resizes a volume by dragging a face handle (a press on another
    /// volume's handle makes it the one edited); returns the crop as
    /// dragged, while a face is being dragged.
    fn face_handles(
        &mut self,
        ctx: &mut ToolContext<'_>,
        index: usize,
        crop: &Crop,
    ) -> Option<Crop> {
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let layer = ctx.document().layers()[index].transform.matrix();
        let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
        if self.face_drag.is_none()
            && pressed
            && ctx.response().hovered()
            && let Some(pos) = pointer
        {
            // The volume being edited wins a tie, as its dots are on top.
            let nearest = (0..crop.volumes.len())
                .flat_map(|k| (0..6).map(move |h| (k, h)))
                .filter_map(|(k, h)| {
                    let (axis, sign) = (h / 2, if h % 2 == 0 { 1.0 } else { -1.0 });
                    let world = layer * crop.volumes[k].volume.matrix();
                    let p = screen(world.transform_point3(Vec3::AXES[axis] * sign))?;
                    let d = p.distance(pos) - if k == self.active { 0.5 } else { 0.0 };
                    Some((d, k, axis, sign))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((d, k, axis, sign)) = nearest
                && d <= HANDLE_REACH
            {
                self.active = k;
                self.face_drag = Some(FaceDrag {
                    axis,
                    sign,
                    start: crop.volumes[k],
                    start_pointer: pos,
                });
            }
        }
        let drag = self.face_drag.as_ref()?;
        let start_world = layer * drag.start.volume.matrix();
        let face = screen(start_world.transform_point3(Vec3::AXES[drag.axis] * drag.sign));
        let center = screen(start_world.transform_point3(Vec3::ZERO));
        let dragged = match (face, center, pointer) {
            (Some(face), Some(center), Some(pos)) => {
                // How far along the axis, as a fraction of the half size,
                // the pointer moved the face.
                let axis_px = face - center;
                let length = axis_px.length().max(1.0);
                let t = (pos - drag.start_pointer).dot(axis_px / length) / length;
                resized(&drag.start, drag.axis, drag.sign, t)
            }
            _ => drag.start,
        };
        let dragged_crop = with_volume(crop, self.active, dragged);
        if down {
            return Some(dragged_crop);
        }
        let start = drag.start;
        self.face_drag = None;
        if dragged != start {
            self.set_crop(ctx, index, Some(dragged_crop), "Resize Crop");
        }
        None
    }

    /// Moves and turns the volume being edited with a gizmo; returns the
    /// crop as dragged, while the gizmo is being dragged.
    fn gizmo(&mut self, ctx: &mut ToolContext<'_>, index: usize, crop: &Crop) -> Option<Crop> {
        let layer = ctx.document().layers()[index].transform;
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view().view),
            projection_matrix: row_matrix(ctx.view().proj),
            viewport: ctx.response().rect,
            modes: GizmoMode::all_from_kind(GizmoModeKind::Translate)
                | GizmoMode::all_from_kind(GizmoModeKind::Rotate),
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui().ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 70.0,
                ..Default::default()
            },
            ..Default::default()
        });
        let active = self.active;
        let v = crop.volumes[active];
        let center = layer.matrix().transform_point3(v.volume.translation);
        let rotation = layer.rotation * v.volume.rotation;
        let current = self
            .gizmo_drag
            .unwrap_or_else(|| gizmo_transform(center, rotation));
        let down = ctx.ui().input(|i| i.pointer.primary_down());
        let to_crop = |t: &Transform| {
            let (_, r, p) = matrix(t).to_scale_rotation_translation();
            let mut moved = v;
            moved.volume.translation = layer.matrix().inverse().transform_point3(p);
            moved.volume.rotation = (layer.rotation.inverse() * r).normalize();
            with_volume(crop, active, moved)
        };
        match gw_plugin_kit::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                self.gizmo_drag = Some(new[0]);
                Some(to_crop(&new[0]))
            }
            None if down && self.gizmo_drag.is_some() => self.gizmo_drag.as_ref().map(to_crop),
            None => {
                if let Some(t) = self.gizmo_drag.take() {
                    self.set_crop(ctx, index, Some(to_crop(&t)), "Move Crop");
                }
                None
            }
        }
    }
}

/// `v` with the face at `sign` along `axis` moved out by `t` half sizes
/// (in by a negative `t`), the opposite face staying put.
fn resized(v: &CropVolume, axis: usize, sign: f32, t: f32) -> CropVolume {
    let trs = v.volume;
    // Not past the opposite face.
    let t = t.max(-1.98);
    let mut scale = trs.scale;
    scale[axis] *= 1.0 + t * 0.5;
    let shift = trs.rotation * (Vec3::AXES[axis] * trs.scale[axis] * sign * t * 0.5);
    CropVolume {
        volume: gw_core::Trs {
            translation: trs.translation + shift,
            scale,
            ..trs
        },
        ..*v
    }
}

fn shape_icon(shape: CropShape) -> &'static str {
    match shape {
        CropShape::Box => icons::CUBE,
        CropShape::Sphere => icons::SPHERE,
    }
}

/// A short name for volume `k` of `crop`, as listed in the options.
fn volume_label(crop: &Crop, k: usize) -> String {
    let v = crop.volumes[k];
    let what = if v.cut { "cut" } else { "keep" };
    format!("{} {}: {what}", v.shape.label(), k + 1)
}

/// Draws volume `v` placed by `world` (unit volume to world), with its face
/// handles; the one being edited (`active`) stands out.
fn draw(ctx: &ToolContext<'_>, v: &CropVolume, world: Mat4, enabled: bool, active: bool) {
    let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, world.transform_point3(p));
    let color = if v.cut { CUT } else { KEEP };
    let alpha = match (enabled, active) {
        (true, true) => 1.0,
        (true, false) => 0.55,
        (false, _) => 0.35,
    };
    let width = if active { 1.5 } else { 1.0 };
    let stroke = Stroke::new(width, color.gamma_multiply(alpha));
    let line = |a: Vec3, b: Vec3| {
        if let (Some(a), Some(b)) = (screen(a), screen(b)) {
            ctx.painter().line_segment([a, b], stroke);
        }
    };
    match v.shape {
        CropShape::Box => {
            for axis in 0..3 {
                let (u, w) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
                for (su, sw) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                    let base = u * su + w * sw;
                    line(base - Vec3::AXES[axis], base + Vec3::AXES[axis]);
                }
            }
        }
        CropShape::Sphere => {
            for axis in 0..3 {
                let (u, w) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
                let at = |k: usize| {
                    let a = k as f32 / CIRCLE_SEGMENTS as f32 * std::f32::consts::TAU;
                    u * a.cos() + w * a.sin()
                };
                for k in 0..CIRCLE_SEGMENTS {
                    line(at(k), at(k + 1));
                }
            }
        }
    }
    let radius = if active { 4.5 } else { 3.5 };
    for axis in Vec3::AXES {
        for p in [axis, -axis].into_iter().filter_map(screen) {
            ctx.painter()
                .circle_filled(p, radius, color.gamma_multiply(alpha.max(0.7)));
        }
    }
}

impl Tool for CropTool {
    fn name(&self) -> &str {
        "Crop"
    }

    fn keywords(&self) -> &[&str] {
        &["trim", "cut", "clip", "bounds", "box"]
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::C)
    }

    fn icon(&self) -> &str {
        icons::CROP
    }

    fn role(&self) -> Role {
        Role::CleanUp
    }

    fn description(&self) -> Option<&str> {
        Some(
            "Hides the layer's splats outside boxes or spheres, or inside cutting ones; Apply \
             crop deletes them.",
        )
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Drag the dots to resize a volume (another volume's dots edit that one), the gizmo to \
             move and turn it"
                .into(),
        )
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::new(
            egui::Key::Enter,
            "apply the crop (deletes what it cuts)",
        )]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        // On the layer the bar showed.
        if let Some(action) = self.options_row(ui)
            && let Some(index) = self.seen.layer
        {
            self.act(ctx, index, action);
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let index = ctx.document().active_layer();
        let is_splats = !ctx.document().layers()[index].is_mesh();
        let crop = ctx.document().layers()[index].crop.clone();
        // Undo or another layer can leave fewer volumes.
        if let Some(c) = &crop {
            self.active = self.active.min(c.volumes.len().saturating_sub(1));
        }
        self.seen = Seen {
            layer: is_splats.then_some(index),
            crop: crop.clone(),
            has_selection: ctx.target().selected > 0,
        };
        if !is_splats {
            self.deactivate();
            return;
        }
        // Enter applies, as in the other tools with an edit to finish (not
        // while typing into a field elsewhere).
        let enter = crop.is_some()
            && !ctx.ui().ctx().egui_wants_keyboard_input()
            && ctx.ui().input(|i| i.key_pressed(egui::Key::Enter));
        if enter {
            self.act(ctx, index, Action::Apply);
            return;
        }
        let Some(crop) = crop.filter(|c| !c.volumes.is_empty()) else {
            return;
        };
        // Face handles first: a press on one isn't the gizmo's.
        let dragged = match self.face_handles(ctx, index, &crop) {
            Some(c) => Some(c),
            None if self.face_drag.is_none() => self.gizmo(ctx, index, &crop),
            None => None,
        };
        if let Some(shown) = &dragged {
            let layer = Layer {
                crop: Some(shown.clone()),
                ..ctx.document().layers()[index].clone()
            };
            ctx.preview_layer(index, layer);
        }
        let shown = dragged.unwrap_or(crop);
        let layer = ctx.document().layers()[index].transform.matrix();
        // The volume being edited last, on top.
        let order = (0..shown.volumes.len())
            .filter(|&k| k != self.active)
            .chain([self.active]);
        for k in order {
            let v = &shown.volumes[k];
            let world = layer * v.volume.matrix();
            draw(ctx, v, world, v.enabled, k == self.active);
        }
    }

    fn deactivate(&mut self) {
        self.gizmo_drag = None;
        self.face_drag = None;
    }

    fn cancel_drag(&mut self, ctx: &mut ToolContext<'_>) {
        self.gizmo_drag = None;
        self.face_drag = None;
        // A new gizmo forgets the handle it had. Drags only start when the
        // button goes down, so `update` takes nothing from the rest of the
        // press (and the tool takes no clicks in the viewport).
        self.gizmo = Gizmo::default();
        self.update(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_a_face_keeps_the_opposite_one() {
        let v = CropVolume::around(CropShape::Box, Vec3::ZERO, Vec3::new(2.0, 4.0, 2.0));
        // The +Y face out by half its half size: 4 → 5.
        let r = resized(&v, 1, 1.0, 0.5);
        assert!(r.contains(Vec3::new(1.0, 4.9, 1.0)) && !r.contains(Vec3::new(1.0, 5.1, 1.0)));
        assert!(r.contains(Vec3::new(1.0, 0.1, 1.0)) && !r.contains(Vec3::new(1.0, -0.1, 1.0)));
        // The −X face in: 0 → 1.
        let r = resized(&v, 0, -1.0, -1.0);
        assert!(!r.contains(Vec3::new(0.9, 2.0, 1.0)) && r.contains(Vec3::new(1.1, 2.0, 1.0)));
    }
}
