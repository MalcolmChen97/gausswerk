//! The command/undo system. Every edit is made into [`Command`]s, which keep
//! what undo needs, so every tool and plugin gets undo and redo for free.
//! Plugins ask for edits as data ([`Edit`](crate::Edit)), which
//! [`History::apply`] makes into commands.

use std::any::Any;

#[cfg(test)]
use crate::Edit;
use crate::set_splats::{SetSplats, SetSplatsRun};
use crate::{Batch, Document, EditError, Named};

/// A reversible edit of a [`Document`].
///
/// `apply` and `revert` take `&mut self` so a command can cache data it only
/// learns while applying (for example, which splats it actually changed).
///
/// `Any` as a supertrait makes every `dyn Command` a `dyn Any` too, which
/// can be asked its concrete type ([`downcast`]): merging steps
/// ([`History::apply_merged`]) folds commands of some kinds together.
pub(crate) trait Command: Any {
    /// Short label for menus, e.g. "Undo Box Select".
    fn name(&self) -> &str;
    fn apply(&mut self, doc: &mut Document);
    fn revert(&mut self, doc: &mut Document);
}

/// A boxed command is a command too, so code that builds one of several
/// kinds (a `Box<dyn Command>`) can pass it on where any command goes.
/// `?Sized` lets `C` be `dyn Command` itself.
impl<C: Command + ?Sized> Command for Box<C> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn apply(&mut self, doc: &mut Document) {
        (**self).apply(doc);
    }

    fn revert(&mut self, doc: &mut Document) {
        (**self).revert(doc);
    }
}

/// `command` as the `T` it is, or back as it was if it's something else.
pub(crate) fn downcast<T: Command>(command: Box<dyn Command>) -> Result<Box<T>, Box<dyn Command>> {
    // `&*command` is the command itself, not its box (a `Box` is `Any`
    // too, and would answer for itself).
    if (&*command as &dyn Any).is::<T>() {
        let any: Box<dyn Any> = command;
        Ok(any.downcast().expect("checked above"))
    } else {
        Err(command)
    }
}

/// Names a run of edits that undo as one step, such as those a brush makes
/// while it's dragged: see [`History::apply_merged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MergeKey(u64);

impl MergeKey {
    /// A key no other run has.
    #[expect(
        clippy::new_without_default,
        reason = "each call makes a new key, which a `Default` would hide"
    )]
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Undo/redo stacks.
#[derive(Default)]
pub struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
    /// The [`StepId`] the next new step gets.
    next: StepId,
    /// The last step [`Self::apply_merged`] made, and its key.
    merging: Option<(MergeKey, StepId)>,
    /// The undos and redos that shortened the layers or the splats, oldest
    /// first: an edit made before one may name what's at those indices
    /// now, which is something else (see [`Base`](crate::Base)).
    shrinks: Vec<Shrink>,
}

/// One undo step: a command, and the id it got when it was first applied.
struct Step {
    id: StepId,
    command: Box<dyn Command>,
}

/// Which step of a [`History`] a step is: each new step gets the next one,
/// kept through undo and redo, never given to another step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StepId(u64);

/// The document after a step that shortened its layers or splats.
struct Shrink {
    revision: u64,
    layers: usize,
    splats: usize,
}

impl History {
    /// Applies `command` and records it. Clears the redo stack.
    #[cfg(test)]
    pub(crate) fn execute(&mut self, doc: &mut Document, mut command: Box<dyn Command>) {
        let before = Lengths::of(doc);
        command.apply(doc);
        self.note_shrink(before, doc);
        self.push_new(command);
    }

    /// [`Self::apply`] for `edit`, made against `doc` as it is now: for
    /// tests, which edit as plugins and the app do.
    #[cfg(test)]
    pub(crate) fn edit(&mut self, doc: &mut Document, edit: Edit) -> Result<bool, EditError> {
        let named = Named::new("Edit", edit, doc);
        self.apply(doc, named)
    }

    /// Applies `named`'s edit, made against the document as it is now,
    /// and records it as one undo step named `named.name`. Clears the redo
    /// stack. `Ok(false)` if it changes nothing: then nothing is recorded.
    ///
    /// Refuses it, leaving `doc` as it was, if it doesn't fit `doc` (a
    /// layer or splat that isn't there, a value out of range), was made for
    /// another document, or names a layer or splat an undo took away since
    /// it was made ([`Named::base`]).
    pub fn apply(&mut self, doc: &mut Document, named: Named) -> Result<bool, EditError> {
        let Some(command) = self.command_for(doc, named)? else {
            return Ok(false);
        };
        self.push_new(command);
        Ok(true)
    }

    /// [`Self::apply`], but an edit made with the `key` of the last step,
    /// when that step was made here, joins it rather than making a step of
    /// its own: they undo as one, under the first edit's name. Splats whose
    /// values the edits set ([`Edit::SetSplats`](crate::Edit::SetSplats))
    /// again and again are kept once, as they were before the first, so a
    /// long run takes no more memory than one edit of all it changed.
    pub fn apply_merged(
        &mut self,
        doc: &mut Document,
        named: Named,
        key: MergeKey,
    ) -> Result<bool, EditError> {
        let joins = self.last_is(key);
        let Some(command) = self.command_for(doc, named)? else {
            return Ok(false);
        };
        let open = self
            .done
            .last_mut()
            .filter(|_| joins)
            .and_then(|step| (&mut *step.command as &mut dyn Any).downcast_mut::<Merged>());
        match open {
            Some(merged) => {
                merged.push(command);
                // An edit made now can't be followed by one undone before it.
                self.undone.clear();
            }
            None => {
                self.merging = Some((key, self.next));
                self.push_new(Box::new(Merged::new(command)));
            }
        }
        Ok(true)
    }

    /// The command for `named`, applied to `doc` (see [`Self::apply`]);
    /// `None` if it changes nothing.
    fn command_for(
        &mut self,
        doc: &mut Document,
        named: Named,
    ) -> Result<Option<Box<dyn Command>>, EditError> {
        let Named { name, edit, base } = named;
        if base.document != doc.id() {
            return Err(EditError::OtherDocument);
        }
        let (layer, splat) = edit.highest();
        let cut = self.shrinks.iter().filter(|s| s.revision > base.revision);
        if cut.into_iter().any(|s| {
            layer.is_some_and(|l| l >= s.layers) || splat.is_some_and(|i| i as usize >= s.splats)
        }) {
            return Err(EditError::Stale);
        }
        let before = Lengths::of(doc);
        let Some(command) = crate::edit::apply(doc, &name, edit)? else {
            return Ok(None);
        };
        self.note_shrink(before, doc);
        // Named as asked, whatever its commands call themselves.
        Ok(Some(if command.name() == name {
            command
        } else {
            Box::new(Batch {
                name,
                commands: vec![command],
            })
        }))
    }

    /// Records `command`, just applied, as a new step: the redo stack goes.
    fn push_new(&mut self, command: Box<dyn Command>) {
        self.done.push(Step {
            id: self.next,
            command,
        });
        self.next.0 += 1;
        self.undone.clear();
    }

    /// Whether the last step is the one [`Self::apply_merged`] made with
    /// `key`.
    pub fn last_is(&self, key: MergeKey) -> bool {
        self.merging
            .is_some_and(|(k, id)| k == key && self.last_step() == Some(id))
    }

    /// The step undo would revert next, if any.
    pub fn last_step(&self) -> Option<StepId> {
        self.done.last().map(|s| s.id)
    }

    /// The id the next new step will get: a step made from now on has it or
    /// a later one.
    pub fn next_step(&self) -> StepId {
        self.next
    }

    /// Reverts the most recent command. Returns `false` if there was none.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(mut step) = self.done.pop() else {
            return false;
        };
        let before = Lengths::of(doc);
        step.command.revert(doc);
        self.note_shrink(before, doc);
        self.undone.push(step);
        true
    }

    /// Re-applies the most recently undone command. Returns `false` if there was none.
    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(mut step) = self.undone.pop() else {
            return false;
        };
        let before = Lengths::of(doc);
        step.command.apply(doc);
        self.note_shrink(before, doc);
        self.done.push(step);
        true
    }

    fn note_shrink(&mut self, before: Lengths, doc: &Document) {
        let after = Lengths::of(doc);
        if after.layers < before.layers || after.splats < before.splats {
            self.shrinks.push(Shrink {
                revision: doc.revision(),
                layers: after.layers,
                splats: after.splats,
            });
        }
    }

    pub fn undo_name(&self) -> Option<&str> {
        self.done.last().map(|s| s.command.name())
    }

    pub fn redo_name(&self) -> Option<&str> {
        self.undone.last().map(|s| s.command.name())
    }

    /// Names of the applied commands, oldest first.
    pub fn done_names(&self) -> impl Iterator<Item = &str> {
        self.done.iter().map(|s| s.command.name())
    }

    /// Names of the undone commands, the next one to redo first.
    pub fn undone_names(&self) -> impl Iterator<Item = &str> {
        self.undone.iter().rev().map(|s| s.command.name())
    }

    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.shrinks.clear();
    }
}

/// The commands of a step that edits joined ([`History::apply_merged`]),
/// in the order they were applied: batches taken apart, and commands that
/// set splats' values in a row folded into one.
struct Merged {
    name: String,
    parts: Vec<Box<dyn Command>>,
}

impl Merged {
    fn new(first: Box<dyn Command>) -> Self {
        let mut merged = Self {
            name: first.name().to_owned(),
            parts: Vec::new(),
        };
        merged.push(first);
        merged
    }

    /// Adds `command`, just applied.
    fn push(&mut self, command: Box<dyn Command>) {
        let command = match downcast::<Batch>(command) {
            Ok(batch) => {
                batch.commands.into_iter().for_each(|c| self.push(c));
                return;
            }
            Err(command) => command,
        };
        let set = match downcast::<SetSplats>(command) {
            Ok(set) => set,
            Err(command) => {
                self.parts.push(command);
                return;
            }
        };
        let last = self.parts.last_mut();
        match last
            .and_then(|p| (&mut **p as &mut dyn Any).downcast_mut::<SetSplatsRun>())
            .filter(|run| run.takes(&set))
        {
            Some(run) => run.absorb(*set),
            None => self.parts.push(Box::new(SetSplatsRun::new(*set))),
        }
    }
}

impl Command for Merged {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.parts.iter_mut().for_each(|c| c.apply(doc));
    }

    fn revert(&mut self, doc: &mut Document) {
        self.parts.iter_mut().rev().for_each(|c| c.revert(doc));
    }
}

/// How many layers and splats a document has.
#[derive(Clone, Copy)]
struct Lengths {
    layers: usize,
    splats: usize,
}

impl Lengths {
    fn of(doc: &Document) -> Self {
        Self {
            layers: doc.layers().len(),
            splats: doc.splats().len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SplatCloud;
    use crate::plugin_data::{DataOwner, SetPluginData};

    /// Sets the document's value "k" to `v` as a step of its own.
    fn set(history: &mut History, doc: &mut Document, v: &str) {
        let set = SetPluginData::new("Set", doc, DataOwner::Document, "k", Some(v.to_owned()));
        history.execute(doc, Box::new(set.unwrap()));
    }

    #[test]
    fn a_step_keeps_its_id_through_undo_and_redo_and_no_other_step_gets_it() {
        let mut doc = Document::new(SplatCloud::with_capacity(0, 0), "a");
        let mut history = History::default();
        assert_eq!(history.last_step(), None);
        let first = history.next_step();
        set(&mut history, &mut doc, "1");
        assert_eq!(history.last_step(), Some(first));
        let second = history.next_step();
        set(&mut history, &mut doc, "2");
        assert_eq!(history.last_step(), Some(second));
        assert_ne!(first, second);

        history.undo(&mut doc);
        assert_eq!(history.last_step(), Some(first));
        history.redo(&mut doc);
        assert_eq!(history.last_step(), Some(second));

        // A step made after an undo is new, though it takes the undone one's
        // place.
        history.undo(&mut doc);
        let third = history.next_step();
        set(&mut history, &mut doc, "3");
        assert_eq!(history.last_step(), Some(third));
        assert!(third != second && third != first);
    }

    fn cloud(n: usize) -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(n, 9);
        for i in 0..n {
            cloud.positions.push([i as f32, 0.0, 0.0]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
            cloud.sh_rest.extend([0.1; 9]);
        }
        cloud
    }

    /// Sets the opacity of `splats` to `to`, joining the steps made with `key`.
    fn set_opacity(h: &mut History, doc: &mut Document, splats: &[u32], to: f32, key: MergeKey) {
        let edit = Edit::SetSplats {
            splats: splats.to_vec(),
            values: crate::SplatValues {
                opacities: Some(vec![to; splats.len()]),
                ..Default::default()
            },
        };
        let named = Named::new("Brush", edit, doc);
        assert_eq!(h.apply_merged(doc, named, key), Ok(true));
    }

    #[test]
    fn merged_edits_undo_and_redo_as_one_step() {
        let mut doc = Document::new(cloud(4), "a");
        let original = doc.splats().clone();
        let mut h = History::default();
        let key = MergeKey::new();
        set_opacity(&mut h, &mut doc, &[0, 1], 1.0, key);
        set_opacity(&mut h, &mut doc, &[1, 2], 2.0, key);
        // With other commands between, in a batch.
        let select = Edit::Select {
            splats: crate::Splats::Indices(vec![3]),
            mode: crate::SelectionMode::Set,
        };
        let set = Edit::SetSplats {
            splats: vec![0],
            values: crate::SplatValues {
                opacities: Some(vec![3.0]),
                ..Default::default()
            },
        };
        let named = Named::new("Brush", Edit::Batch(vec![select, set]), &doc);
        assert_eq!(h.apply_merged(&mut doc, named, key), Ok(true));
        set_opacity(&mut h, &mut doc, &[3], 4.0, key);
        let finished = doc.splats().opacities.clone();
        assert_eq!(finished, [3.0, 2.0, 2.0, 4.0]);
        assert_eq!(h.done_names().collect::<Vec<_>>(), ["Brush"]);

        assert!(h.undo(&mut doc));
        assert_eq!(*doc.splats(), original);
        assert!(doc.selected_indices().is_empty());
        assert!(h.redo(&mut doc));
        assert_eq!(doc.splats().opacities, finished);
        assert_eq!(doc.selected_indices(), [3]);
        assert!(h.undo(&mut doc));
        assert_eq!(*doc.splats(), original);
    }

    #[test]
    fn a_merged_run_keeps_each_splat_once() {
        let mut doc = Document::new(cloud(3), "a");
        let mut h = History::default();
        let key = MergeKey::new();
        for k in 0..10 {
            set_opacity(&mut h, &mut doc, &[0, 1, 2], k as f32 + 1.0, key);
        }
        let step = h.done.last_mut().unwrap();
        let merged = (&mut *step.command as &mut dyn Any)
            .downcast_mut::<Merged>()
            .unwrap();
        assert_eq!(merged.parts.len(), 1, "one run");
        let run = (&mut *merged.parts[0] as &mut dyn Any)
            .downcast_mut::<SetSplatsRun>()
            .unwrap();
        assert_eq!(run.len(), 3);
    }

    #[test]
    fn merged_edits_of_other_values_undo_each_kind() {
        let mut doc = Document::new(cloud(3), "a");
        let original = doc.splats().clone();
        let mut h = History::default();
        let key = MergeKey::new();
        set_opacity(&mut h, &mut doc, &[0, 1], 1.0, key);
        // Colors and the rest of the same splats and another, out of order.
        let edit = Edit::SetSplats {
            splats: vec![2, 1],
            values: crate::SplatValues {
                sh_dc: Some(vec![[0.5; 3], [0.25; 3]]),
                sh_rest: Some(vec![0.3; 48]),
                sh_rest_count: 24,
                ..Default::default()
            },
        };
        let named = Named::new("Brush", edit, &doc);
        assert_eq!(h.apply_merged(&mut doc, named, key), Ok(true));
        set_opacity(&mut h, &mut doc, &[1, 2], 2.0, key);
        let finished = doc.splats().clone();
        assert_eq!(finished.opacities, [1.0, 2.0, 2.0]);
        assert_eq!(finished.sh_dc[1], [0.25; 3]);
        // Cut to the document's nine.
        assert_eq!(&finished.sh_rest[9..18], &[0.3; 9]);

        assert!(h.undo(&mut doc));
        assert_eq!(*doc.splats(), original);
        assert!(h.redo(&mut doc));
        assert_eq!(*doc.splats(), finished);
    }

    #[test]
    fn another_key_or_a_step_between_starts_a_new_step() {
        let mut doc = Document::new(cloud(2), "a");
        let mut h = History::default();
        let (a, b) = (MergeKey::new(), MergeKey::new());
        set_opacity(&mut h, &mut doc, &[0], 1.0, a);
        set_opacity(&mut h, &mut doc, &[0], 2.0, b);
        assert_eq!(h.done_names().count(), 2);
        set(&mut h, &mut doc, "x");
        set_opacity(&mut h, &mut doc, &[1], 3.0, b);
        assert_eq!(h.done_names().count(), 4);
        // Undone, the run can't take more: the next edit makes a step.
        h.undo(&mut doc);
        set_opacity(&mut h, &mut doc, &[1], 4.0, b);
        assert_eq!(h.done_names().count(), 4);
        h.undo(&mut doc);
        assert_eq!(doc.splats().opacities, [2.0, 0.0]);
    }
}
