//! Setting one of the scene's lists whole: its measurements, camera paths
//! and saved views, each checked first.

use super::EditError;
use crate::camera_path::{CameraPath, SetPaths};
use crate::measure::{Measurement, SetMeasurements};
use crate::saved_view::{SavedView, SetViews};
use crate::{Command, Document};

/// The command that makes `new` the document's measurements: `None` if
/// they're already those.
pub(super) fn set_measurements(
    doc: &Document,
    name: &str,
    new: Vec<Measurement>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(Measurement::is_valid) {
        return Err(EditError::Invalid(
            "a measurement needs finite points: two or more, or a plane and a target",
        ));
    }
    let old = doc.measurements().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetMeasurements {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}

/// The command that makes `new` the document's camera paths: `None` if
/// they're already those.
pub(super) fn set_paths(
    doc: &Document,
    name: &str,
    new: Vec<CameraPath>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(CameraPath::is_valid) {
        return Err(EditError::Invalid(
            "a camera path needs a key at least, at times from 0 on in order, \
             each a valid view",
        ));
    }
    let old = doc.paths().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetPaths {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}

/// The command that makes `new` the document's saved views: `None` if
/// they're already those.
pub(super) fn set_views(
    doc: &Document,
    name: &str,
    new: Vec<SavedView>,
) -> Result<Option<Box<dyn Command>>, EditError> {
    if !new.iter().all(SavedView::is_valid) {
        return Err(EditError::Invalid(
            "a view needs a finite eye apart from its target, and a field of view \
             between 0 and 180°",
        ));
    }
    let old = doc.views().to_vec();
    Ok((old != new).then(|| {
        Box::new(SetViews {
            name: name.into(),
            old,
            new,
        }) as Box<dyn Command>
    }))
}
