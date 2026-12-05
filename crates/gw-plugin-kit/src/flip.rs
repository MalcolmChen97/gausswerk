//! [`Flip`]: turning a scene just levelled over, for a floor levelled with
//! its underside up (one seen from below, or edge-on, picks its up side
//! wrong: [`gw_core::scene_setup::floor_up`]).

use glam::Vec3;
use gw_core::mesh::Id;
use gw_core::scene_setup::SceneMove;
use gw_core::{Document, Edit};
use gw_plugin_api::{EditorContext, egui};

/// A levelling just asked for. [`Flip::ui`] offers to turn the scene over
/// about its floor while that levelling is still the document's last change,
/// and after a flip, to flip back. Level and the Placement section's Level
/// Scene keep one.
pub struct Flip {
    /// The floor's point once levelled, which the flip turns about.
    at: Vec3,
    up: Vec3,
    doc: Id,
    /// The document's revision when the levelling (or the last flip) was
    /// asked for, and the one it made, once seen: the edit is applied after
    /// the frame that asks for it.
    asked: u64,
    made: Option<u64>,
}

impl Flip {
    /// After asking for `levelling` about `pivot`, with the scene's `up`.
    pub fn after(levelling: &SceneMove, pivot: Vec3, up: Vec3, doc: &Document) -> Self {
        Self {
            at: levelling.point(pivot),
            up,
            doc: doc.id(),
            asked: doc.revision(),
            made: None,
        }
    }

    /// A Flip button while the levelling (or the last flip) is the
    /// document's last change; true when clicked, and the flip asked for.
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) -> bool {
        let doc = ctx.document();
        let revision = doc.revision();
        if doc.id() != self.doc {
            return false;
        }
        if self.made.is_none() && revision != self.asked {
            self.made = Some(revision);
        }
        if self.made != Some(revision) {
            return false;
        }
        let clicked = ui
            .button("Flip")
            .on_hover_text("Turn the scene over about the floor: for a floor levelled upside down")
            .clicked();
        if clicked {
            let scene_move = SceneMove::flip(self.at, self.up);
            ctx.edit("Flip Scene", Edit::MoveScene { scene_move });
            self.asked = revision;
            self.made = None;
        }
        clicked
    }
}
