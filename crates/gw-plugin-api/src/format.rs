//! File formats: what File → Open, Import and dropped files read splats and
//! meshes with, and what File → "Save visible splat layers as" and "Save
//! visible mesh layers as" offer. The built-in PLY, SPZ, `.splat` and SOG
//! splats and glTF, OBJ and PLY meshes are registered this way too. Projects
//! and environment maps aren't; the app reads those itself.

use std::sync::Arc;

use gw_core::SplatCloud;
use gw_core::mesh::MeshScene;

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

/// Fetches a file another one refers to (an OBJ's materials, a texture, a
/// glTF buffer) by the path written in it; `None` if it isn't there.
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// A mesh file format, read, written or both. Like [`SplatFormat`], used
/// on worker threads, hence `Send + Sync`.
pub trait MeshFormat: Send + Sync {
    /// Shown in menus and save dialogs, e.g. "glTF binary (.glb)".
    fn name(&self) -> &str;

    /// File extensions, lower case, without the dot. Files are saved with
    /// the first.
    fn extensions(&self) -> &[&str];

    /// Whether `data` (a whole file) is in this format by its content; see
    /// [`SplatFormat::sniff`]. Splat formats' extensions are tried before
    /// mesh formats', so a mesh format sharing one (like PLY) is only
    /// chosen by content.
    fn sniff(&self, _data: &[u8]) -> bool {
        false
    }

    fn can_read(&self) -> bool {
        false
    }

    fn can_write(&self) -> bool {
        false
    }

    /// Whether written files are Y-up, as glTF and OBJ are: the app then
    /// turns the scene's up axis to +Y before [`Self::write`]. A format
    /// meant to line up with splat files in other tools (as the PLY mesh
    /// export is) can keep the scene's axes. Files read are taken as Y-up.
    fn writes_y_up(&self) -> bool {
        true
    }

    /// Reads a file; `resolve` fetches the files it refers to. Only called
    /// if [`Self::can_read`].
    fn read(&self, _data: &[u8], _resolve: Resolver<'_>) -> Result<MeshScene, String> {
        Err(format!("{} files can't be read", self.name()))
    }

    /// Writes `scene`: the visible mesh layers, a root node each holding
    /// its transform, colors and hidden faces baked in. Only called if
    /// [`Self::can_write`].
    fn write(&self, _scene: &MeshScene, _out: &mut dyn std::io::Write) -> Result<(), String> {
        Err(format!("{} files can't be written", self.name()))
    }
}

/// The splat format to read the file `name` with: the first readable one
/// that recognizes its content, else the first whose extension it has.
pub fn format_for<'a>(
    formats: &'a [Arc<dyn SplatFormat>],
    name: &str,
    data: &[u8],
) -> Option<&'a Arc<dyn SplatFormat>> {
    let readable = || formats.iter().filter(|f| f.can_read());
    let ext = extension(name);
    readable()
        .find(|f| f.sniff(data))
        .or_else(|| readable().find(|f| f.extensions().contains(&ext.as_str())))
}

/// What reads a file: a splat or a mesh format.
pub enum Reader<'a> {
    Splats(&'a Arc<dyn SplatFormat>),
    Mesh(&'a Arc<dyn MeshFormat>),
}

/// The format to read the file `name` with, splats or mesh: one that
/// recognizes its content (mesh formats first), else one whose extension it
/// has (splat formats first, so a `.ply` that neither recognizes is read as
/// splats).
pub fn reader_for<'a>(
    splats: &'a [Arc<dyn SplatFormat>],
    meshes: &'a [Arc<dyn MeshFormat>],
    name: &str,
    data: &[u8],
) -> Option<Reader<'a>> {
    let meshes = || meshes.iter().filter(|f| f.can_read());
    let ext = extension(name);
    if let Some(mesh) = meshes().find(|f| f.sniff(data)) {
        return Some(Reader::Mesh(mesh));
    }
    if let Some(format) = format_for(splats, name, data) {
        return Some(Reader::Splats(format));
    }
    meshes()
        .find(|f| f.extensions().contains(&ext.as_str()))
        .map(Reader::Mesh)
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A format by extension (and a header, if given).
    struct Ext(&'static [&'static str], Option<&'static [u8]>);

    impl SplatFormat for Ext {
        fn name(&self) -> &str {
            "splats"
        }
        fn extensions(&self) -> &[&str] {
            self.0
        }
        fn sniff(&self, data: &[u8]) -> bool {
            self.1.is_some_and(|h| data.starts_with(h))
        }
        fn can_read(&self) -> bool {
            true
        }
    }

    impl MeshFormat for Ext {
        fn name(&self) -> &str {
            "mesh"
        }
        fn extensions(&self) -> &[&str] {
            self.0
        }
        fn sniff(&self, data: &[u8]) -> bool {
            self.1.is_some_and(|h| data.starts_with(h))
        }
        fn can_read(&self) -> bool {
            true
        }
    }

    #[test]
    fn content_comes_first_then_splat_extensions_then_mesh_ones() {
        let splats: Vec<Arc<dyn SplatFormat>> = vec![Arc::new(Ext(&["ply"], Some(b"ply splats")))];
        let meshes: Vec<Arc<dyn MeshFormat>> = vec![
            Arc::new(Ext(&["ply"], Some(b"ply mesh"))),
            Arc::new(Ext(&["obj"], None)),
        ];
        let is_mesh = |name, data: &[u8]| match reader_for(&splats, &meshes, name, data) {
            Some(Reader::Mesh(_)) => Some(true),
            Some(Reader::Splats(_)) => Some(false),
            None => None,
        };
        assert_eq!(is_mesh("a.ply", b"ply mesh"), Some(true));
        assert_eq!(is_mesh("a.ply", b"ply splats"), Some(false));
        // Neither recognizes it: the splat format's extension wins.
        assert_eq!(is_mesh("a.ply", b"ply other"), Some(false));
        // Content over a lying extension.
        assert_eq!(is_mesh("a.obj", b"ply splats"), Some(false));
        assert_eq!(is_mesh("A.OBJ", b"v 0 0 0"), Some(true));
        assert_eq!(is_mesh("a.txt", b"v 0 0 0"), None);
    }
}
