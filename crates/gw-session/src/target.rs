//! What transform tools and panels act on: the selection's center and local
//! axes (or the active layer's), worked out again only when the document
//! changes, and the axes remembered per selection and turned by hand.

use glam::{Mat3, Mat4, Quat, Vec3};
use gw_core::transform::rotation_part;
use gw_core::{Edit, EditError, SelectionStats};
use gw_plugin_api::TransformTarget;

use crate::{Session, framing};

/// How many selections' axes are remembered.
const REMEMBERED_FRAMES: usize = 64;

#[derive(Default)]
pub(crate) struct Target {
    /// What transform tools act on, valid for the document revision it was
    /// computed at.
    current: Option<(u64, TransformTarget)>,
    /// The stats of the selection in `current`.
    stats: Option<SelectionStats>,
    /// The selection's axes for the document revision they were carried to
    /// by a transform (see [`TransformTarget::orientation`]).
    hint: Option<(u64, Quat)>,
    /// Selections' local axes by their exact stats, most recent last: they
    /// survive undo, redo and unrelated edits, and axes the user turned stick.
    remembered: Vec<(SelectionStats, Quat)>,
}

impl Target {
    /// Has the target worked out again, for a change the document's
    /// revision doesn't show (which layer is active).
    pub(crate) fn forget_current(&mut self) {
        self.current = None;
    }

    /// The axes this selection had before.
    fn recall(&self, stats: &SelectionStats) -> Option<Quat> {
        self.remembered
            .iter()
            .rev()
            .find(|(s, _)| s.same_as(stats))
            .map(|(_, axes)| *axes)
    }

    fn remember(&mut self, stats: SelectionStats, axes: Quat) {
        self.remembered.retain(|(s, _)| !s.same_as(&stats));
        self.remembered.push((stats, axes));
        if self.remembered.len() > REMEMBERED_FRAMES {
            self.remembered.remove(0);
        }
    }
}

impl Session {
    /// The selection's center and axes (or the active layer's), recomputed
    /// only when the document changed: both scan every splat. `up_frame`
    /// turns +Y to the scene's up ([`gw_plugin_api::CameraFocus::up_frame`]).
    /// `None` with no scene open.
    pub fn transform_target(&mut self, up_frame: Quat) -> Option<TransformTarget> {
        let target = self.placed_target(up_frame)?;
        // Not kept with the rest: the settings change without the document.
        let settings = &self.shared.transform_settings;
        let soft = settings.soft && self.shared.takes_soft && target.is_selection();
        Some(TransformTarget {
            soft: soft.then_some(settings.soft_radius),
            ..target
        })
    }

    /// [`Self::transform_target`], without soft selection.
    fn placed_target(&mut self, up_frame: Quat) -> Option<TransformTarget> {
        let doc = self.document.as_deref()?;
        if let Some((revision, target)) = self.target.current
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
                let orientation = hint
                    .filter(|(r, _)| *r == doc.revision())
                    .map(|(_, axes)| axes)
                    .or_else(|| self.target.recall(&stats))
                    // With the scene's up as the reference, a patch of
                    // ground gets its normal pointing up.
                    .unwrap_or_else(|| {
                        gw_core::bounds::principal_frame(stats.covariance, up_frame)
                    });
                self.target.remember(stats, orientation);
                self.target.stats = Some(stats);
                TransformTarget {
                    pivot: (stats.min + stats.max) * 0.5,
                    orientation,
                    selected: splats,
                    faces: doc.selected_face_count(),
                    soft: None,
                }
            }
            None => {
                self.target.stats = None;
                let layer = doc.active_layer();
                let pivot = framing::scene_sphere(doc, Some(layer)).map_or(Vec3::ZERO, |(c, _)| c);
                TransformTarget {
                    pivot,
                    orientation: doc.layers()[layer].transform.rotation,
                    selected: 0,
                    faces: 0,
                    soft: None,
                }
            }
        };
        self.target.current = Some((doc.revision(), target));
        Some(target)
    }

    /// The bounds and spread of what's selected; `None` with nothing
    /// selected. Computed with [`Self::transform_target`].
    pub fn selection_stats(&mut self, up_frame: Quat) -> Option<SelectionStats> {
        self.transform_target(up_frame)?;
        self.target.stats
    }

    /// Makes `axes` the selection's local axes, or (with `None`) goes back to
    /// the ones worked out from its shape.
    pub fn set_local_axes(&mut self, axes: Option<Quat>) {
        let (Some(stats), Some((revision, mut target))) = (self.target.stats, self.target.current)
        else {
            return;
        };
        match axes {
            Some(axes) => {
                self.target.remember(stats, axes);
                target.orientation = axes;
                self.target.current = Some((revision, target));
            }
            None => {
                self.target.remembered.retain(|(s, _)| !s.same_as(&stats));
                self.target.forget_current();
            }
        }
    }

    /// Applies a world-space transform to the target as one undoable edit
    /// named `name` ([`gw_plugin_api::ToolAction::CommitTransform`]), what's
    /// near the selection moving along if soft selection applies
    /// ([`TransformTarget::soft`]). A transformed selection keeps its axes, turned along. Whether
    /// it changed the document.
    ///
    /// # Errors
    ///
    /// As [`Self::apply`].
    pub fn commit_transform(
        &mut self,
        name: impl Into<String>,
        delta: Mat4,
        up_frame: Quat,
    ) -> Result<bool, EditError> {
        let target = self.transform_target(up_frame);
        let axes = target
            .filter(TransformTarget::is_selection)
            .map(|t| rotation_part(Mat3::from_mat4(delta)) * t.orientation);
        let soft = target.and_then(|t| t.soft);
        let moved = self.edit(name, Edit::MoveSelection { delta, soft })?;
        if moved && let (Some(axes), Some(doc)) = (axes, self.document()) {
            self.target.hint = Some((doc.revision(), axes.normalize()));
        }
        Ok(moved)
    }
}
