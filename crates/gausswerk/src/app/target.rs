//! What transform tools and panels act on: the selection's center and local
//! axes (or the active layer's), worked out again only when the document
//! changes, and the axes remembered per selection and turned by hand.

use std::sync::Arc;

use eframe::egui;
use glam::{Mat3, Mat4, Quat, Vec3};
use gw_core::transform::rotation_part;
use gw_core::{Edit, Faces, SelectionMode, SelectionStats, Splats};
use gw_plugin_api::TransformTarget;

use super::{GausswerkApp, axes_editor, edit};

/// How many selections' axes are remembered.
const REMEMBERED_FRAMES: usize = 64;

#[derive(Default)]
pub(super) struct Target {
    /// What transform tools act on this frame.
    pub(super) frame: Option<TransformTarget>,
    /// `frame`, valid for the document revision it was computed at.
    pub(super) cache: Option<(u64, TransformTarget)>,
    /// The selection's axes for the document revision they were carried to
    /// by a transform (see [`TransformTarget::orientation`]).
    pub(super) hint: Option<(u64, Quat)>,
    /// Selections' local axes by their exact stats, most recent last: they
    /// survive undo, redo and unrelated edits, and axes the user turned stick.
    pub(super) remembered: Vec<(SelectionStats, Quat)>,
    /// Stats of the selection in `cache`.
    pub(super) stats: Option<SelectionStats>,
    /// The local axes are being turned (Edit axes on, or D held) this frame.
    pub(super) editing_axes: bool,
    pub(super) axes_editor: axes_editor::AxesEditor,
}

impl Target {
    /// Forgets the document's selections, for a new one.
    pub(super) fn clear(&mut self) {
        self.cache = None;
        self.hint = None;
        self.remembered.clear();
        self.stats = None;
    }
}

impl GausswerkApp {
    /// Applies a world-space transform to the target as one undoable edit
    /// named `name` ([`gw_plugin_api::ToolAction::CommitTransform`]), soft
    /// selection's field moving what's near too. A transformed selection
    /// keeps its axes, turned along.
    pub(super) fn commit_transform(&mut self, delta: Mat4, name: String) {
        // An edit holds the radius, not the field: applying it makes the
        // field again.
        let soft = self
            .soft_field()
            .map(|_| self.shared.transform_settings.soft_radius);
        if !self.tool_can_edit() {
            return;
        }
        let frame = self
            .target
            .frame
            .filter(|t| t.is_selection())
            .map(|t| rotation_part(Mat3::from_mat4(delta)) * t.orientation);
        let moved = self.edit(name, Edit::MoveSelection { delta, soft });
        if moved && let (Some(frame), Some(doc)) = (frame, &self.document) {
            self.target.hint = Some((doc.revision(), frame.normalize()));
        }
    }

    /// Makes `layer` the active one; the transform target follows it.
    /// Which layer is active isn't an edit, but the selection lies in the
    /// active layer only (`docs/ux-grammar.md`): a selection in another one
    /// is cleared first, as an edit, whose undo brings it back with its
    /// layer ([`Self::follow_selection`]). While edits wait (a job, a
    /// command's preview) and there's a selection to clear, or while the
    /// document is being saved, the active layer stays, saying why
    /// ([`Self::refused_edit`]). Whether it's `layer` now.
    pub(super) fn set_active_layer(&mut self, layer: usize) -> bool {
        let Some(doc) = &self.document else {
            return false;
        };
        if !doc.layers().get(layer).is_some_and(|l| !l.removed) {
            return false;
        }
        if layer == doc.active_layer() {
            self.shared.active_object = None;
            return true;
        }
        if !self.can_clear_selection() {
            self.refused_edit();
            return false;
        }
        self.clear_selection();
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            self.refused_edit();
            return false;
        };
        doc.set_active_layer(layer);
        self.target.cache = None;
        self.shared.active_object = None;
        true
    }

    /// Makes `object` the active object, and its layer the active layer.
    /// A part (a node or a crop volume) or a measurement is selected
    /// instead of splats or faces: the selection is cleared. When it can't
    /// be (see [`Self::set_active_layer`]), nothing changes.
    pub(super) fn set_active_object(&mut self, object: gw_plugin_api::ActiveObject) {
        let part = matches!(
            object,
            gw_plugin_api::ActiveObject::Node { .. }
                | gw_plugin_api::ActiveObject::CropVolume { .. }
                | gw_plugin_api::ActiveObject::Measurement(_)
        );
        if part && !self.can_clear_selection() {
            self.refused_edit();
            return;
        }
        if let Some(layer) = object.layer()
            && !self.set_active_layer(layer)
        {
            return;
        }
        if part {
            self.clear_selection();
        }
        self.shared.active_object = Some(object);
    }

    /// Whether there's nothing selected, or edits run now to clear it.
    fn can_clear_selection(&self) -> bool {
        self.can_edit() || !self.has_selection()
    }

    /// Whether any splat or face is selected.
    fn has_selection(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| doc.selected_count() > 0 || doc.selected_face_count() > 0)
    }

    /// Clears the selection as an undoable edit, if there is one.
    fn clear_selection(&mut self) {
        if self.has_selection() && self.can_edit() {
            let mode = SelectionMode::Subtract;
            let none = Edit::Batch(vec![
                Edit::Select {
                    splats: Splats::All,
                    mode,
                },
                Edit::SelectFaces {
                    faces: Faces::All,
                    mode,
                },
            ]);
            self.edit("Clear Selection", none);
        }
    }

    /// Makes the layer the selection lies in the active one, after undo or
    /// redo brought a selection back: the selection lies in the active
    /// layer, and an active part lets go of it, as when selecting.
    pub(super) fn follow_selection(&mut self) {
        let Some(doc) = self.document.as_mut().and_then(Arc::get_mut) else {
            return;
        };
        let splat = doc
            .selected_indices()
            .first()
            .map(|&i| usize::from(doc.layer_of()[i as usize]));
        let face = || doc.selected_faces().first().map(|(p, _)| p.key.layer);
        let Some(layer) = splat.or_else(face) else {
            return;
        };
        if layer != doc.active_layer() {
            doc.set_active_layer(layer);
            self.target.cache = None;
        }
        self.shared.active_object = Some(gw_plugin_api::ActiveObject::Layer(layer));
    }

    /// Whether the selection's local axes are being edited this frame: the
    /// Edit toggle is on, or D is held. Only with a selection.
    pub(super) fn update_axes_editing(&mut self, ctx: &egui::Context) {
        let has_selection = self.shared.counts.selected > 0 || self.shared.face_counts.selected > 0;
        if !has_selection {
            self.shared.transform_settings.edit_axes = false;
        }
        let hold_d = !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| {
                i.key_down(egui::Key::D) && i.modifiers.is_none() && !i.pointer.secondary_down()
            });
        self.target.editing_axes = self.document.is_some()
            && has_selection
            && (self.shared.transform_settings.edit_axes || hold_d);
        if self.target.editing_axes {
            // Editing them only makes sense if they're used.
            self.shared.transform_settings.orientation = gw_plugin_api::Orientation::Local;
        }
    }

    /// Makes `axes` the selection's local axes, or (with `None`) goes back to
    /// the ones worked out from its shape.
    pub(super) fn set_local_axes(&mut self, axes: Option<Quat>) {
        let (Some(stats), Some((revision, mut target))) = (self.target.stats, self.target.cache)
        else {
            return;
        };
        match axes {
            Some(axes) => {
                remember_frame(&mut self.target.remembered, stats, axes);
                target.orientation = axes;
                self.target.cache = Some((revision, target));
            }
            None => {
                self.target.remembered.retain(|(s, _)| !s.same_as(&stats));
                self.target.cache = None;
            }
        }
    }

    /// The selection's center (or the active layer's), recomputed only when
    /// the document changed: both scan every splat.
    pub(super) fn transform_target(&mut self) -> Option<TransformTarget> {
        let doc = self.document.as_ref()?;
        if let Some((revision, target)) = self.target.cache
            && revision == doc.revision()
        {
            return Some(target);
        }
        let target = match doc.target_stats() {
            Some((stats, splats)) => {
                // Axes carried along by a transform just applied, or the ones
                // this selection had before (also after undo or redo), else
                // worked out from its shape.
                let hint = self.target.hint.take();
                let carried = hint.filter(|(r, _)| *r == doc.revision()).map(|(_, f)| f);
                let orientation =
                    match carried.or_else(|| recall_frame(&self.target.remembered, &stats)) {
                        Some(frame) => frame,
                        None => {
                            // The scene's up axis is +Y of the reference, so a
                            // patch of ground gets its normal pointing up.
                            let reference = self.camera.up.to_y_up().inverse();
                            gw_core::bounds::principal_frame(stats.covariance, reference)
                        }
                    };
                remember_frame(&mut self.target.remembered, stats, orientation);
                self.target.stats = Some(stats);
                TransformTarget {
                    pivot: (stats.min + stats.max) * 0.5,
                    orientation,
                    selected: splats,
                    faces: doc.selected_face_count(),
                }
            }
            None => {
                self.target.stats = None;
                let layer = doc.active_layer();
                let pivot = edit::scene_sphere(doc, Some(layer)).map_or(Vec3::ZERO, |(c, _)| c);
                TransformTarget {
                    pivot,
                    orientation: doc.layers()[layer].transform.rotation,
                    selected: 0,
                    faces: 0,
                }
            }
        };
        self.target.cache = Some((doc.revision(), target));
        Some(target)
    }
}

fn recall_frame(frames: &[(SelectionStats, Quat)], stats: &SelectionStats) -> Option<Quat> {
    frames
        .iter()
        .rev()
        .find(|(s, _)| s.same_as(stats))
        .map(|(_, frame)| *frame)
}

fn remember_frame(frames: &mut Vec<(SelectionStats, Quat)>, stats: SelectionStats, frame: Quat) {
    frames.retain(|(s, _)| !s.same_as(&stats));
    frames.push((stats, frame));
    if frames.len() > REMEMBERED_FRAMES {
        frames.remove(0);
    }
}
