//! The command/undo system. Every edit is a [`Command`], so every tool and plugin
//! gets undo and redo for free.

use crate::Document;

/// A reversible edit of a [`Document`].
///
/// `apply` and `revert` take `&mut self` so a command can cache data it only
/// learns while applying (for example, which splats it actually changed).
/// `Send` lets commands be built on worker threads later.
pub trait Command: Send {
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
///
/// Commands are stored as `Box<dyn Command>`: a *trait object*, a pointer to some
/// type implementing `Command` plus a table of its methods. That lets one `Vec`
/// hold every kind of command, including ones defined in plugins.
#[derive(Default)]
pub struct History {
    done: Vec<Box<dyn Command>>,
    undone: Vec<Box<dyn Command>>,
}

impl History {
    /// Applies `command` and records it. Clears the redo stack.
    pub fn execute(&mut self, doc: &mut Document, mut command: Box<dyn Command>) {
        command.apply(doc);
        doc.revision += 1;
        self.done.push(command);
        self.undone.clear();
    }

    /// Reverts the most recent command. Returns `false` if there was none.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(mut command) = self.done.pop() else {
            return false;
        };
        command.revert(doc);
        doc.revision += 1;
        self.undone.push(command);
        true
    }

    /// Re-applies the most recently undone command. Returns `false` if there was none.
    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(mut command) = self.undone.pop() else {
            return false;
        };
        command.apply(doc);
        doc.revision += 1;
        self.done.push(command);
        true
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
    }
}
