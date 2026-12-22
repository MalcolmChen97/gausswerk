//! Setting one of the scene's values: its units, up axis, lighting and
//! environment map.

use crate::{Command, Document};

/// Sets a value of the document with `set`.
struct SetValue<T> {
    name: String,
    old: T,
    new: T,
    set: fn(&mut Document, T),
}

impl<T: Clone> Command for SetValue<T> {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        (self.set)(doc, self.new.clone());
    }

    fn revert(&mut self, doc: &mut Document) {
        (self.set)(doc, self.old.clone());
    }
}

/// The command that sets a value, `old` before, to `new` with `set`; `None`
/// if they're equal.
pub(super) fn set_value<T: Clone + PartialEq + 'static>(
    name: &str,
    old: T,
    new: T,
    set: fn(&mut Document, T),
) -> Option<Box<dyn Command>> {
    (old != new).then(|| {
        Box::new(SetValue {
            name: name.into(),
            old,
            new,
            set,
        }) as Box<dyn Command>
    })
}
