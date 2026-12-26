//! What headless plugins register.

use crate::FileFormats;

/// What the [`crate::HeadlessPlugin`]s registered: `gwcli` keeps one, and
/// the app puts what's in it with what its other plugins have.
#[non_exhaustive]
#[derive(Default)]
pub struct HeadlessRegistry {
    /// The file formats, and which of them reads or writes a file.
    pub formats: FileFormats,
}
