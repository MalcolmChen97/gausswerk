//! The commands that hide, lock, delete and restore splats and mesh faces.

use super::StateChange;
use super::members::Members;
use crate::faces::{self, FaceFlag, Placed};
use crate::{Command, Document, Snapshot, SplatState, StateFlags, boxed};

/// Sets or clears a state flag on some splats. Setting one deselects them
/// too, since hidden, locked and deleted splats can't be selected.
pub(super) struct ChangeStates {
    name: String,
    flag: StateFlags,
    on: bool,
    indices: Vec<u32>,
    /// Their states from before.
    before: Vec<SplatState>,
}

impl ChangeStates {
    /// For the selectable splats among `members` when setting the flag, for
    /// those that have it (and aren't deleted) when clearing it; `None` if
    /// there are none.
    pub(super) fn new(
        name: &str,
        doc: &Snapshot,
        members: &Members<'_>,
        change: StateChange,
    ) -> Option<Self> {
        let (flag, on) = change.splat_flag();
        let states = doc.states();
        let indices = doc.indices_where(|i| {
            members.contains(doc, i)
                && if on {
                    doc.is_selectable(i)
                } else {
                    states[i].has(flag) && !states[i].is_deleted()
                }
        });
        if indices.is_empty() {
            return None;
        }
        let before = indices.iter().map(|&i| states[i as usize]).collect();
        Some(Self {
            name: name.into(),
            flag,
            on,
            indices,
            before,
        })
    }
}

impl Command for ChangeStates {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let states = doc.edit_states(&self.indices);
        for &i in &self.indices {
            let state = &mut states[i as usize];
            state.set(self.flag, self.on);
            if self.on {
                state.set(SplatState::SELECTED, false);
            }
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        let states = doc.edit_states(&self.indices);
        for (&i, &before) in self.indices.iter().zip(&self.before) {
            states[i as usize] = before;
        }
    }
}

/// The command that makes `change` to the faces `target` gives for each placed
/// primitive (bits as in [`faces::FaceBits::words`]).
pub(super) fn change_face_states(
    name: &str,
    doc: &Document,
    target: impl Fn(&Placed<'_>) -> Vec<u32>,
    change: StateChange,
) -> Option<Box<dyn Command>> {
    let set = |flag, target| boxed(faces::flag_faces_where(name, doc, flag, target));
    let clear = |flag, target| boxed(faces::clear_faces_where(name, doc, flag, target));
    match change {
        StateChange::Hide => set(FaceFlag::Hidden, target),
        StateChange::Lock => set(FaceFlag::Locked, target),
        StateChange::Unhide => clear(FaceFlag::Hidden, target),
        StateChange::Unlock => clear(FaceFlag::Locked, target),
        StateChange::Delete => boxed(faces::delete_faces_where(name, doc, target)),
    }
}
