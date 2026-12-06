//! The active crop volume's Volume section: its shape, what it keeps, and
//! its size, position and rotation as fields, with Fit to selection; and
//! its handles in the viewport, whatever tool is active: a dot on each face
//! resizes it (a dot of another of the layer's volumes makes that one
//! active), a gizmo moves and turns it.

use glam::{EulerRot, Mat4, Quat, Vec3};
use gw_core::crop::{Crop, CropShape, CropVolume, fit_box};
use gw_core::{Edit, Layer, LayerChange, Trs};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    ActiveObject, AppliesTo, EditorContext, Panel, Section, SectionGroup, ToolContext, glam,
    gw_core, icons,
};
use gw_plugin_kit::gizmo::{self, gizmo_transform, matrix, row_matrix};
use gw_plugin_kit::overlay::to_screen;
use gw_plugin_kit::widgets;

/// Outlines of keeping volumes.
const KEEP: Color32 = Color32::from_rgb(255, 150, 50);
/// Outlines of cutting volumes.
const CUT: Color32 = Color32::from_rgb(235, 70, 90);
/// How close (in points) the pointer must be to grab a face's dot.
const HANDLE_REACH: f32 = 9.0;
/// Segments per circle of a drawn sphere.
const CIRCLE_SEGMENTS: usize = 48;
/// The smallest half size the fields go down to.
const MIN_HALF: f32 = 1e-4;

/// A face's dot being dragged.
struct FaceDrag {
    /// The volume it's on.
    volume: usize,
    axis: usize,
    /// Which face: the one at +1 or −1 along `axis`.
    sign: f32,
    start: CropVolume,
    start_pointer: Pos2,
}

/// The volume's fields as edited: its position and rotation (Euler XYZ,
/// degrees) in its layer, and its size (twice its half size).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fields {
    position: Vec3,
    rotation_deg: Vec3,
    size: Vec3,
}

impl Fields {
    fn of(v: &CropVolume) -> Self {
        let (x, y, z) = v.volume.rotation.to_euler(EulerRot::XYZ);
        Self {
            position: v.volume.translation,
            // `+ 0.0` turns -0.0 into 0.0, which would show as "-0.0°".
            rotation_deg: Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI) + Vec3::ZERO,
            size: v.volume.scale * 2.0,
        }
    }

    /// `v` with these fields.
    fn apply(&self, v: CropVolume) -> CropVolume {
        let r = self.rotation_deg * (std::f32::consts::PI / 180.0);
        CropVolume {
            volume: Trs {
                translation: self.position,
                rotation: Quat::from_euler(EulerRot::XYZ, r.x, r.y, r.z),
                scale: (self.size * 0.5).abs().max(Vec3::splat(MIN_HALF)),
            },
            ..v
        }
    }
}

/// The Volume section, and the active volume's handles.
#[derive(Default)]
pub(crate) struct VolumeSection {
    gizmo: Gizmo,
    /// A gizmo drag: the gizmo transform as the drag left it.
    gizmo_drag: Option<Transform>,
    face_drag: Option<FaceDrag>,
    /// Fields being edited (dragged, or typed into) on volume `.0` of
    /// layer `.1`, previewed until they're let go.
    editing: Option<((usize, usize), Fields)>,
}

/// `crop` with volume `k` replaced by `volume`.
fn with_volume(crop: &Crop, k: usize, volume: CropVolume) -> Crop {
    let mut crop = crop.clone();
    crop.volumes[k] = volume;
    crop
}

/// Gives layer `layer` the crop `crop`, as one edit named `name`.
fn set_crop(ctx: &mut EditorContext<'_>, layer: usize, crop: Crop, name: &str) {
    let change = LayerChange::Crop(Some(crop));
    ctx.edit(name, Edit::ChangeLayer { layer, change });
}

/// Draws layer `layer` with `crop` this frame.
fn preview(ctx: &mut EditorContext<'_>, layer: usize, crop: Crop) {
    let shown = Layer {
        crop: Some(crop),
        ..ctx.document().layers()[layer].clone()
    };
    ctx.preview_layer(layer, shown);
}

/// The active object, if it's a crop volume of a layer that has it: its
/// layer, its index and the layer's crop.
fn active_volume(ctx: &EditorContext<'_>) -> Option<(usize, usize, Crop)> {
    let ActiveObject::CropVolume { layer, volume } = ctx.active_object() else {
        return None;
    };
    let crop = ctx.document().layers()[layer].crop.clone()?;
    (volume < crop.volumes.len()).then_some((layer, volume, crop))
}

/// Shows editable X, Y and Z fields in a row of a grid. Returns (changed,
/// still being edited).
fn xyz_row(ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f64, suffix: &str) -> (bool, bool) {
    let (mut changed, mut active) = (false, false);
    ui.label(label);
    for (axis, value) in [&mut v.x, &mut v.y, &mut v.z].into_iter().enumerate() {
        let r = ui.add_sized(
            [54.0, 18.0],
            egui::DragValue::new(value)
                .speed(speed)
                .suffix(suffix)
                .max_decimals(4),
        );
        widgets::axis_stripe(ui, &r, axis);
        changed |= r.changed();
        active |= r.dragged() || r.has_focus();
    }
    ui.end_row();
    (changed, active)
}

/// A row of words to pick one of: `options` (their label, value and
/// tooltip). Returns the one clicked, if it isn't `current`.
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    label: &str,
    current: T,
    options: &[(&str, T, &str)],
) -> Option<T> {
    let mut picked = None;
    ui.label(label);
    ui.horizontal(|ui| {
        for &(text, value, hint) in options {
            if ui
                .selectable_label(current == value, text)
                .on_hover_text(hint)
                .clicked()
                && current != value
            {
                picked = Some(value);
            }
        }
    });
    ui.end_row();
    picked
}

impl VolumeSection {
    /// The volume's fields, previewed while they're edited and made one
    /// edit when they're let go.
    fn fields(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        (layer, volume): (usize, usize),
        crop: &Crop,
    ) {
        let v = crop.volumes[volume];
        let mut fields = self
            .editing
            .filter(|(at, _)| *at == (layer, volume))
            .map_or_else(|| Fields::of(&v), |(_, f)| f);
        let (mut changed, mut active) = (false, false);
        egui::Grid::new("crop volume fields")
            .num_columns(4)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                for axis in ["X", "Y", "Z"] {
                    ui.add_sized(
                        [54.0, 0.0],
                        egui::Label::new(egui::RichText::new(axis).weak()),
                    );
                }
                ui.end_row();
                for (c, a) in [
                    xyz_row(ui, "Position", &mut fields.position, 0.01, ""),
                    xyz_row(ui, "Rotation", &mut fields.rotation_deg, 0.5, "°"),
                    xyz_row(ui, "Size", &mut fields.size, 0.01, ""),
                ] {
                    changed |= c;
                    active |= a;
                }
            });
        if changed {
            self.editing = Some(((layer, volume), fields));
        }
        if let Some((at, fields)) = self.editing
            && at == (layer, volume)
        {
            let edited = with_volume(crop, volume, fields.apply(v));
            if active {
                preview(ctx, layer, edited);
            } else {
                self.editing = None;
                if edited != *crop {
                    set_crop(ctx, layer, edited, "Edit Crop Volume");
                }
            }
        }
    }

    /// Resizes a volume by dragging a face's dot (a press on another
    /// volume's dot makes it active); returns the crop as dragged, while a
    /// dot is being dragged.
    fn face_handles(
        &mut self,
        ctx: &mut ToolContext<'_>,
        layer: usize,
        active: usize,
        crop: &Crop,
    ) -> Option<Crop> {
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        if self.face_drag.is_none()
            && pressed
            && ctx.response().hovered()
            && let Some(pos) = pointer
            && let Some((d, volume, axis, sign)) = nearest_dot(ctx, layer, active, crop, pos)
            && d <= HANDLE_REACH
        {
            if volume != active {
                ctx.set_active_object(ActiveObject::CropVolume { layer, volume });
            }
            self.face_drag = Some(FaceDrag {
                volume,
                axis,
                sign,
                start: crop.volumes[volume],
                start_pointer: pos,
            });
        }
        let drag = self.face_drag.as_ref()?;
        let world = ctx.document().layers()[layer].transform.matrix() * drag.start.volume.matrix();
        let screen =
            |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, world.transform_point3(p));
        let face = screen(Vec3::AXES[drag.axis] * drag.sign);
        let center = screen(Vec3::ZERO);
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
        let volume = drag.volume;
        let dragged_crop = with_volume(crop, volume, dragged);
        if down {
            return Some(dragged_crop);
        }
        let start = drag.start;
        self.face_drag = None;
        if dragged != start {
            set_crop(ctx, layer, dragged_crop, "Resize Crop Volume");
        }
        None
    }

    /// Moves and turns volume `active` with a gizmo; returns the crop as
    /// dragged, while the gizmo is being dragged.
    fn gizmo(
        &mut self,
        ctx: &mut ToolContext<'_>,
        layer: usize,
        active: usize,
        crop: &Crop,
    ) -> Option<Crop> {
        let placed = ctx.document().layers()[layer].transform;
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
        let v = crop.volumes[active];
        let center = placed.matrix().transform_point3(v.volume.translation);
        let rotation = placed.rotation * v.volume.rotation;
        let current = self
            .gizmo_drag
            .unwrap_or_else(|| gizmo_transform(center, rotation));
        let down = ctx.ui().input(|i| i.pointer.primary_down());
        let to_crop = |t: &Transform| {
            let (_, r, p) = matrix(t).to_scale_rotation_translation();
            let mut moved = v;
            moved.volume.translation = placed.matrix().inverse().transform_point3(p);
            moved.volume.rotation = (placed.rotation.inverse() * r).normalize();
            with_volume(crop, active, moved)
        };
        match gizmo::update(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                self.gizmo_drag = Some(new[0]);
                Some(to_crop(&new[0]))
            }
            None if down && self.gizmo_drag.is_some() => self.gizmo_drag.as_ref().map(to_crop),
            None => {
                if let Some(t) = self.gizmo_drag.take() {
                    set_crop(ctx, layer, to_crop(&t), "Move Crop Volume");
                }
                None
            }
        }
    }
}

/// The face dot of `crop`'s volumes (on layer `layer`) nearest `pos`:
/// its distance in points, volume, axis and sign. The active volume's wins
/// a tie, as its dots are on top.
fn nearest_dot(
    ctx: &ToolContext<'_>,
    layer: usize,
    active: usize,
    crop: &Crop,
    pos: Pos2,
) -> Option<(f32, usize, usize, f32)> {
    let placed = ctx.document().layers()[layer].transform.matrix();
    (0..crop.volumes.len())
        .flat_map(|k| (0..6).map(move |h| (k, h)))
        .filter_map(|(k, h)| {
            let (axis, sign) = (h / 2, if h % 2 == 0 { 1.0 } else { -1.0 });
            let world = placed * crop.volumes[k].volume.matrix();
            let p = to_screen(
                &ctx.view(),
                ctx.response().rect,
                world.transform_point3(Vec3::AXES[axis] * sign),
            )?;
            let d = p.distance(pos) - if k == active { 0.5 } else { 0.0 };
            Some((d, k, axis, sign))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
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
        volume: Trs {
            translation: trs.translation + shift,
            scale,
            ..trs
        },
        ..*v
    }
}

/// Draws volume `v` placed by `world` (unit volume to world), with its
/// face dots; the active one stands out, one turned off is faint.
fn draw(ctx: &ToolContext<'_>, v: &CropVolume, world: Mat4, active: bool) {
    let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, world.transform_point3(p));
    let color = if v.cut { CUT } else { KEEP };
    let alpha = match (v.enabled, active) {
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

impl Panel for VolumeSection {
    fn title(&self) -> &str {
        "Volume"
    }

    fn icon(&self) -> &str {
        icons::CROP
    }

    fn hint(&self) -> Option<&str> {
        Some("The active crop volume: its shape, what it keeps, its size, position and rotation")
    }

    fn keywords(&self) -> &[&str] {
        &["crop", "box", "sphere", "keep", "cut"]
    }

    fn in_properties(&self) -> bool {
        true
    }

    fn section(&self) -> Section {
        Section {
            applies_to: AppliesTo::CROP_VOLUMES,
            ..Section::new(SectionGroup::Placement)
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some((layer, volume, crop)) = active_volume(ctx) else {
            return;
        };
        let v = crop.volumes[volume];
        let mut picked = None;
        egui::Grid::new("crop volume kind")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let shapes = [
                    (
                        "Box",
                        CropShape::Box,
                        "A box, resized by the dots on its faces",
                    ),
                    (
                        "Sphere",
                        CropShape::Sphere,
                        "A sphere, or an ellipsoid once a dot is dragged",
                    ),
                ];
                if let Some(shape) = choice(ui, "Shape", v.shape, &shapes) {
                    picked = Some((CropVolume { shape, ..v }, "Crop Volume Shape"));
                }
                let keeps = [
                    (
                        "Inside",
                        false,
                        "Keep the splats inside it (with several, inside any of them)",
                    ),
                    ("Outside", true, "Cut away the splats inside it"),
                ];
                if let Some(cut) = choice(ui, "Keep", v.cut, &keeps) {
                    picked = Some((CropVolume { cut, ..v }, "Crop Volume Keep"));
                }
            });
        if let Some((changed, name)) = picked {
            set_crop(ctx, layer, with_volume(&crop, volume, changed), name);
        }
        ui.add_space(4.0);
        self.fields(ui, ctx, (layer, volume), &crop);
        let selection = (ctx.target().selected > 0)
            .then(|| fit_box(ctx.document(), layer, true))
            .flatten();
        let why_not = selection
            .is_none()
            .then_some("Select splats of the layer first.");
        if widgets::add_unless(ui, why_not, egui::Button::new("Fit to selection"))
            .on_hover_text("Size and place the volume around the selected splats")
            .clicked()
            && let Some((lo, hi)) = selection
        {
            let fitted = CropVolume::around(v.shape, lo, hi);
            let fitted = CropVolume {
                volume: fitted.volume,
                ..v
            };
            set_crop(
                ctx,
                layer,
                with_volume(&crop, volume, fitted),
                "Fit Crop Volume",
            );
        }
    }

    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some((layer, active, crop)) = active_volume(ctx) else {
            self.gizmo_drag = None;
            self.face_drag = None;
            return false;
        };
        // The dots first: a press on one isn't the gizmo's.
        let dragged = match self.face_handles(ctx, layer, active, &crop) {
            Some(c) => Some(c),
            None if self.face_drag.is_none() => self.gizmo(ctx, layer, active, &crop),
            None => None,
        };
        if let Some(shown) = &dragged {
            preview(ctx, layer, shown.clone());
        }
        let shown = dragged.unwrap_or(crop);
        let placed = ctx.document().layers()[layer].transform.matrix();
        // The active volume last, on top.
        let order = (0..shown.volumes.len())
            .filter(|&k| k != active)
            .chain([active]);
        for k in order {
            let v = &shown.volumes[k];
            draw(ctx, v, placed * v.volume.matrix(), k == active);
        }
        if self.face_drag.is_none() {
            gizmo::draw(&self.gizmo, ctx);
        }
        let near = ctx
            .ui()
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|pos| {
                nearest_dot(ctx, layer, active, &shown, pos)
                    .is_some_and(|(d, ..)| d <= HANDLE_REACH)
            });
        let hovered = ctx.response().hovered();
        self.face_drag.is_some()
            || self.gizmo_drag.is_some()
            || (hovered && (near || self.gizmo.is_focused()))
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

    #[test]
    fn the_fields_give_back_the_volume() {
        let mut v = CropVolume::around(CropShape::Sphere, Vec3::ZERO, Vec3::new(2.0, 4.0, 6.0));
        v.volume.rotation = Quat::from_rotation_y(0.5);
        let back = Fields::of(&v).apply(v);
        assert!(
            back.volume
                .translation
                .abs_diff_eq(v.volume.translation, 1e-5)
        );
        assert!(back.volume.scale.abs_diff_eq(v.volume.scale, 1e-5));
        assert!(back.volume.rotation.abs_diff_eq(v.volume.rotation, 1e-5));
        // A size of zero keeps the volume from collapsing.
        let flat = Fields {
            size: Vec3::new(0.0, 1.0, 1.0),
            ..Fields::of(&v)
        };
        assert!(flat.apply(v).volume.scale.min_element() >= MIN_HALF);
    }
}
