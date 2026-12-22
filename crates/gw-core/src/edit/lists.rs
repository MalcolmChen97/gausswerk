//! The scene's lists of objects: its measurements, saved views and camera
//! paths, each changed by edits that add, change and remove one.

use super::EditError;
use crate::camera_path::CameraPath;
use crate::measure::Measurement;
use crate::saved_view::SavedView;
use crate::scene_setup::SceneMove;
use crate::{Command, Document, Snapshot};

/// An object the document keeps a list of.
pub(super) trait Listed: Clone + PartialEq + 'static {
    /// What one an edit can keep needs, for [`EditError::Invalid`].
    const NEEDS: &'static str;
    /// What's wrong with an index past the list's end.
    const MISSING: &'static str;

    fn list(doc: &Snapshot) -> &[Self];
    fn list_mut(doc: &mut Document) -> &mut Vec<Self>;
    fn is_valid(&self) -> bool;
    /// Where `scene_move` takes it.
    fn moved(&self, scene_move: &SceneMove) -> Self;
}

impl Listed for Measurement {
    const NEEDS: &'static str =
        "a measurement needs finite points: two or more, or a plane and a target";
    const MISSING: &'static str = "no such measurement";

    fn list(doc: &Snapshot) -> &[Self] {
        doc.measurements()
    }

    fn list_mut(doc: &mut Document) -> &mut Vec<Self> {
        doc.measurements_mut()
    }

    // The type's own method, which a path finds before the trait's.
    fn is_valid(&self) -> bool {
        Self::is_valid(self)
    }

    fn moved(&self, scene_move: &SceneMove) -> Self {
        Self::moved(self, scene_move)
    }
}

impl Listed for SavedView {
    const NEEDS: &'static str = "a view needs a finite eye apart from its target, and a field of view \
         between 0 and 180°";
    const MISSING: &'static str = "no such view";

    fn list(doc: &Snapshot) -> &[Self] {
        doc.views()
    }

    fn list_mut(doc: &mut Document) -> &mut Vec<Self> {
        doc.views_mut()
    }

    fn is_valid(&self) -> bool {
        Self::is_valid(self)
    }

    fn moved(&self, scene_move: &SceneMove) -> Self {
        Self {
            pose: self.pose.moved(scene_move),
            ..self.clone()
        }
    }
}

impl Listed for CameraPath {
    const NEEDS: &'static str = "a camera path needs a key at least, at times from 0 on in order, \
         each a valid view";
    const MISSING: &'static str = "no such camera path";

    fn list(doc: &Snapshot) -> &[Self] {
        doc.paths()
    }

    fn list_mut(doc: &mut Document) -> &mut Vec<Self> {
        doc.paths_mut()
    }

    fn is_valid(&self) -> bool {
        Self::is_valid(self)
    }

    fn moved(&self, scene_move: &SceneMove) -> Self {
        Self::moved(self, scene_move)
    }
}

/// Sets one of the document's lists whole: they're small.
struct SetList<T> {
    name: String,
    old: Vec<T>,
    new: Vec<T>,
}

impl<T: Listed> Command for SetList<T> {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        T::list_mut(doc).clone_from(&self.new);
    }

    fn revert(&mut self, doc: &mut Document) {
        T::list_mut(doc).clone_from(&self.old);
    }
}

impl<T: Listed> SetList<T> {
    /// The command that makes `new` the document's list of `T`s; `None` if
    /// it is that.
    fn boxed(doc: &Snapshot, name: &str, new: Vec<T>) -> Option<Box<dyn Command>> {
        let old = T::list(doc).to_vec();
        (old != new).then(|| {
            Box::new(Self {
                name: name.into(),
                old,
                new,
            }) as Box<dyn Command>
        })
    }
}

/// The command that adds `item` after the others.
pub(super) fn add<T: Listed>(
    doc: &Snapshot,
    name: &str,
    item: T,
) -> Result<Option<Box<dyn Command>>, EditError> {
    check(&item)?;
    let mut new = T::list(doc).to_vec();
    new.push(item);
    Ok(SetList::boxed(doc, name, new))
}

/// The command that puts `item` in the place of the one at `index`.
pub(super) fn change<T: Listed>(
    doc: &Snapshot,
    name: &str,
    index: usize,
    item: T,
) -> Result<Option<Box<dyn Command>>, EditError> {
    check(&item)?;
    let mut new = T::list(doc).to_vec();
    *new.get_mut(index).ok_or(EditError::Invalid(T::MISSING))? = item;
    Ok(SetList::boxed(doc, name, new))
}

/// The command that removes the `T` at `index`.
pub(super) fn remove<T: Listed>(
    doc: &Snapshot,
    name: &str,
    index: usize,
) -> Result<Option<Box<dyn Command>>, EditError> {
    let mut new = T::list(doc).to_vec();
    if index >= new.len() {
        return Err(EditError::Invalid(T::MISSING));
    }
    new.remove(index);
    Ok(SetList::boxed(doc, name, new))
}

/// The command that moves every `T` along with the scene.
pub(super) fn move_all<T: Listed>(
    doc: &Snapshot,
    name: &str,
    scene_move: &SceneMove,
) -> Option<Box<dyn Command>> {
    let new = T::list(doc).iter().map(|t| t.moved(scene_move)).collect();
    SetList::boxed(doc, name, new)
}

/// `Err` unless an edit can keep `item`.
fn check<T: Listed>(item: &T) -> Result<(), EditError> {
    match item.is_valid() {
        true => Ok(()),
        false => Err(EditError::Invalid(T::NEEDS)),
    }
}
