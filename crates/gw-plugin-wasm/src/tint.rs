//! The faces of meshes a plugin marks (`app-control.show-face-tint`). A
//! native plugin tints them at each frame ([`EditorContext::tint_faces`]); the
//! host does that in the place of a sandboxed one, which is only called when
//! something happens.

use std::cell::RefCell;
use std::sync::Arc;

use gw_plugin_api::gw_core::Document;
use gw_plugin_api::{EditorContext, FaceTint};

use crate::answer::Caller;
use crate::{Action, Instance};

/// A plugin's tint: its last, whichever call asked for it.
#[derive(Default)]
pub(crate) struct Tint {
    kept: RefCell<Option<Kept>>,
}

struct Kept {
    tint: Arc<FaceTint>,
    /// The id of the panel whose call asked for it, which it's shown
    /// with; none shows it until it's set again.
    panel: Option<String>,
    /// The document (its id) it's of.
    document: u64,
}

impl Instance {
    /// Takes the tints out of `actions`, asked for by a call of `from`'s, or
    /// by a job: the last counts.
    pub(crate) fn keep_tint(
        &self,
        from: Option<&Caller>,
        doc: &Document,
        actions: &mut Vec<Action>,
    ) {
        actions.retain_mut(|action| {
            let Action::SetFaceTint(asked) = action else {
                return true;
            };
            *self.tint.kept.borrow_mut() = asked.take().map(|tint| Kept {
                tint: Arc::new(tint),
                panel: from.and_then(Caller::panel_id).map(str::to_owned),
                document: doc.id().0,
            });
            false
        });
    }
}

impl Tint {
    /// Tints the faces for this frame, unless the tint is a panel's that isn't
    /// among those shown.
    pub(crate) fn show(&self, ctx: &mut EditorContext<'_>, panel_shown: impl Fn(&str) -> bool) {
        let mut slot = self.kept.borrow_mut();
        let Some(kept) = &*slot else {
            return;
        };
        if kept.document != ctx.document().id().0 {
            *slot = None;
        } else if kept.panel.as_deref().is_none_or(panel_shown) {
            ctx.tint_faces(Arc::clone(&kept.tint));
        }
    }
}
