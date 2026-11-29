//! The command/undo system. Every edit is made into [`Command`]s, which keep
//! what undo needs, so every tool and plugin gets undo and redo for free.
//! Plugins ask for edits as data ([`Edit`](crate::Edit)), which
//! [`History::apply`] makes into commands.

use crate::{Batch, Document, EditError, Named};

/// A reversible edit of a [`Document`].
///
/// `apply` and `revert` take `&mut self` so a command can cache data it only
/// learns while applying (for example, which splats it actually changed).
/// `Send` lets commands be built on worker threads later.
pub(crate) trait Command: Send {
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

/// Undo/redo stacks.
#[derive(Default)]
pub struct History {
    done: Vec<Box<dyn Command>>,
    undone: Vec<Box<dyn Command>>,
    /// The undos and redos that shortened the layers or the splats, oldest
    /// first: an edit made before one may name what's at those indices
    /// now, which is something else (see [`Base`](crate::Base)).
    shrinks: Vec<Shrink>,
}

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
        self.done.push(command);
        self.undone.clear();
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
            return Ok(false);
        };
        self.note_shrink(before, doc);
        // Named as asked, whatever its commands call themselves.
        let command = if command.name() == name {
            command
        } else {
            Box::new(Batch {
                name,
                commands: vec![command],
            })
        };
        self.done.push(command);
        self.undone.clear();
        Ok(true)
    }

    /// Reverts the most recent command. Returns `false` if there was none.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(mut command) = self.done.pop() else {
            return false;
        };
        let before = Lengths::of(doc);
        command.revert(doc);
        self.note_shrink(before, doc);
        self.undone.push(command);
        true
    }

    /// Re-applies the most recently undone command. Returns `false` if there was none.
    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(mut command) = self.undone.pop() else {
            return false;
        };
        let before = Lengths::of(doc);
        command.apply(doc);
        self.note_shrink(before, doc);
        self.done.push(command);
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
        self.done.last().map(|c| c.name())
    }

    pub fn redo_name(&self) -> Option<&str> {
        self.undone.last().map(|c| c.name())
    }

    /// Names of the applied commands, oldest first.
    pub fn done_names(&self) -> impl Iterator<Item = &str> {
        self.done.iter().map(|c| c.name())
    }

    /// Names of the undone commands, the next one to redo first.
    pub fn undone_names(&self) -> impl Iterator<Item = &str> {
        self.undone.iter().rev().map(|c| c.name())
    }

    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.shrinks.clear();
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
