//! Editing the active layer's crop volume (`gw_core::crop`): a box or
//! sphere outside which its splats count as hidden. Face handles resize it,
//! a gizmo moves and turns it; Apply turns the cut into deleted splats.
//! See `docs/design/scene-setup.md`.

use glam::{Mat4, Vec3};
use gw_core::crop::{ApplyCrop, Crop, CropShape, fit_box};
use gw_core::{Layer, SetLayer};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{Tool, ToolContext, ToolGroup, icons, widgets};

use gw_plugin_api::gizmo::{gizmo_transform, matrix, row_matrix};
use gw_plugin_api::overlay::to_screen;

const OUTLINE: Color32 = Color32::from_rgb(255, 150, 50);
/// How close (in points) the pointer must be to grab a face handle.
const HANDLE_REACH: f32 = 9.0;
/// Segments per circle of a drawn sphere.
const CIRCLE_SEGMENTS: usize = 48;

/// An edit asked for in `options_ui` (which can't edit), done in `update`.
#[derive(Clone, Copy, Debug)]
enum Action {
    Add(CropShape),
    FitToSelection,
    SetShape(CropShape),
    SetInvert(bool),
    SetEnabled(bool),
    Apply,
    Remove,
}

/// A face handle being dragged.
struct FaceDrag {
    axis: usize,
    /// Which face: the one at +1 or −1 along `axis`.
    sign: f32,
    start: Crop,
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
    seen: Seen,
    pending: Option<Action>,
    note: Option<String>,
}

impl CropTool {
    fn act(&mut self, ctx: &mut ToolContext<'_>, index: usize, action: Action) {
        let doc = ctx.document;
        let layer = &doc.layers[index];
        let crop = layer.crop;
        let new_crop = match action {
            Action::Add(shape) => {
                let Some((lo, hi)) = fit_box(doc, index, false) else {
                    self.note = Some("The layer has no splats".into());
                    return;
                };
                Some(Crop::around(shape, lo, hi))
            }
            Action::FitToSelection => {
                let Some((lo, hi)) = fit_box(doc, index, true) else {
                    self.note = Some("Select splats of this layer first".into());
                    return;
                };
                let shape = crop.map_or(CropShape::Box, |c| c.shape);
                let fitted = Crop::around(shape, lo, hi);
                Some(match crop {
                    Some(c) => Crop {
                        volume: fitted.volume,
                        ..c
                    },
                    None => fitted,
                })
            }
            Action::SetShape(shape) => crop.map(|c| Crop { shape, ..c }),
            Action::SetInvert(invert) => crop.map(|c| Crop { invert, ..c }),
            Action::SetEnabled(enabled) => crop.map(|c| Crop { enabled, ..c }),
            Action::Apply => {
                match ApplyCrop::new(doc, index) {
                    Some(apply) => {
                        self.note = Some(format!(
                            "Deleted {} splats",
                            widgets::format_count(apply.count())
                        ));
                        ctx.execute(apply);
                    }
                    None => self.note = Some("Turn the crop on first".into()),
                }
                return;
            }
            Action::Remove => None,
        };
        self.set_crop(ctx, index, new_crop, "Crop");
    }

    /// Gives layer `index` the crop `crop`, as one edit.
    fn set_crop(&self, ctx: &mut ToolContext<'_>, index: usize, crop: Option<Crop>, name: &str) {
        let old = ctx.document.layers[index].clone();
        if old.crop == crop {
            return;
        }
        let new = Layer {
            crop,
            ..old.clone()
        };
        ctx.execute(SetLayer {
            name: name.into(),
            index,
            old,
            new,
        });
    }

    /// Resizes by dragging a face handle; returns the crop as dragged, while
    /// a face is being dragged.
    fn face_handles(
        &mut self,
        ctx: &mut ToolContext<'_>,
        index: usize,
        crop: Crop,
        world: Mat4,
    ) -> Option<Crop> {
        let (pointer, pressed, down) = ctx.ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        let screen = |p: Vec3| to_screen(&ctx.view, ctx.response.rect, p);
        let center = screen(world.transform_point3(Vec3::ZERO));
        if self.face_drag.is_none()
            && pressed
            && ctx.response.hovered()
            && let Some(pos) = pointer
        {
            let nearest = (0..6)
                .filter_map(|h| {
                    let (axis, sign) = (h / 2, if h % 2 == 0 { 1.0 } else { -1.0 });
                    let p = screen(world.transform_point3(Vec3::AXES[axis] * sign))?;
                    Some((p.distance(pos), axis, sign))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((d, axis, sign)) = nearest
                && d <= HANDLE_REACH
            {
                self.face_drag = Some(FaceDrag {
                    axis,
                    sign,
                    start: crop,
                    start_pointer: pos,
                });
            }
        }
        let drag = self.face_drag.as_ref()?;
        let start_world =
            ctx.document.layers[index].transform.matrix() * drag.start.volume.matrix();
        let face = screen(start_world.transform_point3(Vec3::AXES[drag.axis] * drag.sign));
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
        if down {
            return Some(dragged);
        }
        let start = drag.start;
        self.face_drag = None;
        if dragged != start {
            self.set_crop(ctx, index, Some(dragged), "Resize Crop");
        }
        None
    }

    /// Moves and turns with a gizmo; returns the crop as dragged, while the
    /// gizmo is being dragged.
    fn gizmo(&mut self, ctx: &mut ToolContext<'_>, index: usize, crop: Crop) -> Option<Crop> {
        let layer = ctx.document.layers[index].transform;
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view.view),
            projection_matrix: row_matrix(ctx.view.proj),
            viewport: ctx.response.rect,
            modes: GizmoMode::all_from_kind(GizmoModeKind::Translate)
                | GizmoMode::all_from_kind(GizmoModeKind::Rotate),
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui.ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 70.0,
                ..Default::default()
            },
            ..Default::default()
        });
        let center = layer.matrix().transform_point3(crop.volume.translation);
        let rotation = layer.rotation * crop.volume.rotation;
        let current = self
            .gizmo_drag
            .unwrap_or_else(|| gizmo_transform(center, rotation));
        let down = ctx.ui.input(|i| i.pointer.primary_down());
        let to_crop = |t: &Transform| {
            let (_, r, p) = matrix(t).to_scale_rotation_translation();
            let mut volume = crop.volume;
            volume.translation = layer.matrix().inverse().transform_point3(p);
            volume.rotation = (layer.rotation.inverse() * r).normalize();
            Crop { volume, ..crop }
        };
        match gw_plugin_api::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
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

/// `crop` with the face at `sign` along `axis` moved out by `t` half sizes
/// (in by a negative `t`), the opposite face staying put.
fn resized(crop: &Crop, axis: usize, sign: f32, t: f32) -> Crop {
    let v = crop.volume;
    // Not past the opposite face.
    let t = t.max(-1.98);
    let mut scale = v.scale;
    scale[axis] *= 1.0 + t * 0.5;
    let shift = v.rotation * (Vec3::AXES[axis] * v.scale[axis] * sign * t * 0.5);
    Crop {
        volume: gw_core::Trs {
            translation: v.translation + shift,
            scale,
            ..v
        },
        ..*crop
    }
}

/// Draws the crop volume placed by `world` (unit volume to world), with its
/// face handles.
fn draw(ctx: &ToolContext<'_>, crop: &Crop, world: Mat4) {
    let screen = |p: Vec3| to_screen(&ctx.view, ctx.response.rect, world.transform_point3(p));
    let alpha = if crop.enabled { 1.0 } else { 0.4 };
    let stroke = Stroke::new(1.5, OUTLINE.gamma_multiply(alpha));
    let line = |a: Vec3, b: Vec3| {
        if let (Some(a), Some(b)) = (screen(a), screen(b)) {
            ctx.painter.line_segment([a, b], stroke);
        }
    };
    match crop.shape {
        CropShape::Box => {
            for axis in 0..3 {
                let (u, v) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
                for (su, sv) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                    let base = u * su + v * sv;
                    line(base - Vec3::AXES[axis], base + Vec3::AXES[axis]);
                }
            }
        }
        CropShape::Sphere => {
            for axis in 0..3 {
                let (u, v) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
                let at = |k: usize| {
                    let a = k as f32 / CIRCLE_SEGMENTS as f32 * std::f32::consts::TAU;
                    u * a.cos() + v * a.sin()
                };
                for k in 0..CIRCLE_SEGMENTS {
                    line(at(k), at(k + 1));
                }
            }
        }
    }
    for axis in Vec3::AXES {
        for p in [axis, -axis].into_iter().filter_map(screen) {
            ctx.painter.circle_filled(p, 4.5, OUTLINE);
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

    fn group(&self) -> ToolGroup {
        ToolGroup::Transform
    }

    fn description(&self) -> Option<&str> {
        Some("Hides the layer's splats outside a box or sphere; Apply crop deletes them.")
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Drag the dots to resize the crop, the gizmo to move and turn it · Apply crop deletes \
             what it cuts"
                .into(),
        )
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        if self.seen.layer.is_none() {
            ui.label("Make a splat layer active to crop it");
            return;
        }
        match self.seen.crop {
            None => {
                for shape in CropShape::ALL {
                    if ui
                        .button(format!("Add {}", shape.label().to_lowercase()))
                        .on_hover_text("A crop around the bulk of the active layer")
                        .clicked()
                    {
                        self.pending = Some(Action::Add(shape));
                    }
                }
            }
            Some(crop) => {
                for shape in CropShape::ALL {
                    if ui
                        .selectable_label(crop.shape == shape, shape.label())
                        .clicked()
                        && crop.shape != shape
                    {
                        self.pending = Some(Action::SetShape(shape));
                    }
                }
                let mut invert = crop.invert;
                if ui
                    .checkbox(&mut invert, "Invert")
                    .on_hover_text("Keep the outside: cut a hole")
                    .changed()
                {
                    self.pending = Some(Action::SetInvert(invert));
                }
                let mut enabled = crop.enabled;
                if ui
                    .checkbox(&mut enabled, "On")
                    .on_hover_text("Turned off, the crop is kept but cuts nothing")
                    .changed()
                {
                    self.pending = Some(Action::SetEnabled(enabled));
                }
                if ui
                    .add_enabled(
                        self.seen.has_selection,
                        egui::Button::new("Fit to selection"),
                    )
                    .on_disabled_hover_text("Select splats of the layer first")
                    .clicked()
                {
                    self.pending = Some(Action::FitToSelection);
                }
                if ui
                    .button("Apply crop")
                    .on_hover_text("Delete what the crop cuts and remove the crop")
                    .clicked()
                {
                    self.pending = Some(Action::Apply);
                }
                if ui
                    .button("Remove crop")
                    .on_hover_text("Remove the crop; nothing is deleted")
                    .clicked()
                {
                    self.pending = Some(Action::Remove);
                }
            }
        }
        if let Some(note) = &self.note {
            ui.label(egui::RichText::new(note).small().weak());
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let index = ctx.document.active_layer;
        let is_splats = !ctx.document.layers[index].is_mesh();
        self.seen = Seen {
            layer: is_splats.then_some(index),
            crop: ctx.document.layers[index].crop,
            has_selection: ctx.target.selected > 0,
        };
        if !is_splats {
            self.deactivate();
            return;
        }
        if let Some(action) = self.pending.take() {
            self.act(ctx, index, action);
            return;
        }
        let Some(crop) = ctx.document.layers[index].crop else {
            return;
        };
        let layer = ctx.document.layers[index].transform.matrix();
        let world = layer * crop.volume.matrix();
        // Face handles first: a press on one isn't the gizmo's.
        let dragged = match self.face_handles(ctx, index, crop, world) {
            Some(c) => Some(c),
            None if self.face_drag.is_none() => self.gizmo(ctx, index, crop),
            None => None,
        };
        let shown = dragged.unwrap_or(crop);
        if dragged.is_some() {
            let layer = Layer {
                crop: Some(shown),
                ..ctx.document.layers[index].clone()
            };
            ctx.preview_layer(index, layer);
        }
        draw(ctx, &shown, layer * shown.volume.matrix());
    }

    fn deactivate(&mut self) {
        self.gizmo_drag = None;
        self.face_drag = None;
        self.pending = None;
    }

    fn cancel(&mut self) -> bool {
        let dragging = self.gizmo_drag.is_some() || self.face_drag.is_some();
        self.gizmo_drag = None;
        self.face_drag = None;
        dragging
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_a_face_keeps_the_opposite_one() {
        let crop = Crop::around(CropShape::Box, Vec3::ZERO, Vec3::new(2.0, 4.0, 2.0));
        // The +Y face out by half its half size: 4 → 5.
        let r = resized(&crop, 1, 1.0, 0.5);
        assert!(r.keeps(Vec3::new(1.0, 4.9, 1.0)) && !r.keeps(Vec3::new(1.0, 5.1, 1.0)));
        assert!(r.keeps(Vec3::new(1.0, 0.1, 1.0)) && !r.keeps(Vec3::new(1.0, -0.1, 1.0)));
        // The −X face in: 0 → 1.
        let r = resized(&crop, 0, -1.0, -1.0);
        assert!(!r.keeps(Vec3::new(0.9, 2.0, 1.0)) && r.keeps(Vec3::new(1.1, 2.0, 1.0)));
    }
}
