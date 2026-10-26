//! Splat file formats: what File → Open, Import and dropped files read
//! splats with, and what File → "Save visible splat layers as" offers. The
//! built-in PLY, SPZ, `.splat` and SOG are registered this way too. Projects,
//! meshes and environment maps aren't splat formats; the app reads those
//! itself.

use std::sync::Arc;

use gw_core::SplatCloud;

/// A splat file as read.
pub struct SplatFile {
    pub cloud: SplatCloud,
    /// The file says the scene was trained with anti-aliasing
    /// (Mip-Splatting), so the viewport turns its filter on.
    pub antialiased: bool,
}

/// A splat file format, read, written or both. Files are read and written
/// on worker threads, hence `Send + Sync`.
pub trait SplatFormat: Send + Sync {
    /// Shown in menus and save dialogs, e.g. "3DGS PLY".
    fn name(&self) -> &str;

    /// File extensions, lower case, without the dot. Files are saved with
    /// the first.
    fn extensions(&self) -> &[&str];

    /// Whether `data` (a whole file) is in this format by its content, for
    /// files whose extension doesn't say (or lies). Formats without a
    /// header to tell leave it `false` and go by extension.
    fn sniff(&self, _data: &[u8]) -> bool {
        false
    }

    fn can_read(&self) -> bool {
        false
    }

    fn can_write(&self) -> bool {
        false
    }

    /// Reads a file. Only called if [`Self::can_read`].
    fn read(&self, _data: &[u8]) -> Result<SplatFile, String> {
        Err(format!("{} files can't be read", self.name()))
    }

    /// Writes `cloud` (everything visible, in world space). `antialiased`:
    /// the viewport's Mip-Splatting filter is on, for formats that can say
    /// so. Only called if [`Self::can_write`].
    fn write(
        &self,
        _cloud: &SplatCloud,
        _antialiased: bool,
        _out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        Err(format!("{} files can't be written", self.name()))
    }
}

/// The format to read the file `name` with: the first readable one that
/// recognizes its content, else the first whose extension it has.
pub fn format_for<'a>(
    formats: &'a [Arc<dyn SplatFormat>],
    name: &str,
    data: &[u8],
) -> Option<&'a Arc<dyn SplatFormat>> {
    let readable = || formats.iter().filter(|f| f.can_read());
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    readable()
        .find(|f| f.sniff(data))
        .or_else(|| readable().find(|f| f.extensions().contains(&ext.as_str())))
}
