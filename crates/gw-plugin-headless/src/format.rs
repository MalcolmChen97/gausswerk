//! File formats: what File → Open, Import and dropped files read splats, meshes
//! and whole scenes with, and what File → "Save visible splat layers as", "Save
//! visible mesh layers as" and "Export scene as" offer. The built-in PLY, SPZ,
//! `.splat`, SOG, compressed PLY and `.ksplat` splats, glTF (with its splats),
//! OBJ and PLY meshes and `.gwproj` projects are registered this way too.
//! Environment maps aren't; the app reads those itself. Which format reads a
//! given file is decided on these traits' methods alone
//! ([`crate::FileFormats`]).

use std::path::Path;
use std::sync::Arc;

use glam::Vec3;
use gw_core::mesh::{MeshFile, MeshScene};
use gw_core::{Document, SplatCloud, UpAxis};

use crate::ViewSettings;

/// A splat file as read. Build it with [`SplatFile::new`], adding what
/// else the file says with the struct update syntax,
/// `SplatFile { antialiased: true, ..SplatFile::new(cloud) }`, so that
/// fields added later get their defaults.
pub struct SplatFile {
    pub cloud: SplatCloud,
    /// The file says the scene was trained with anti-aliasing
    /// (Mip-Splatting), so the viewport turns its filter on.
    pub antialiased: bool,
}

impl SplatFile {
    /// Just the splats, with nothing else said about them.
    pub fn new(cloud: SplatCloud) -> Self {
        Self {
            cloud,
            antialiased: false,
        }
    }
}

/// A splat file format, read, written or both. Files are read and written
/// on worker threads, hence `Send + Sync`.
pub trait SplatFormat: Send + Sync {
    /// Shown in menus and save dialogs, e.g. "3DGS PLY".
    fn name(&self) -> &str;

    /// File extensions, lower case, without the dot. Files are saved with
    /// the first.
    fn extensions(&self) -> &[&str];

    /// The end of a file's name that says to write this format, where names
    /// alone choose it (`gwcli`): its first extension, but for a format that
    /// shares it with another, as compressed PLY (`compressed.ply`) does.
    fn suffix(&self) -> &str {
        self.extensions().first().copied().unwrap_or_default()
    }

    /// Whether `data` (a whole file) is in this format by its content, for
    /// files whose extension doesn't say (or lies). Formats without a
    /// header to tell leave it `false` and go by extension.
    fn sniff(&self, _data: &[u8]) -> bool {
        false
    }

    /// [`Self::sniff`] with `data` shared rather than lent, which is what
    /// the app calls; see [`Self::read_from`].
    fn sniff_shared(&self, data: &Arc<Vec<u8>>) -> bool {
        self.sniff(data)
    }

    fn can_read(&self) -> bool {
        false
    }

    fn can_write(&self) -> bool {
        false
    }

    /// Whether written files are Y-up, as glTF's are: the app then turns
    /// the scene's up axis to +Y before [`Self::write`], as it does for
    /// [`MeshFormat::writes_y_up`]. Other splat formats keep the scene's
    /// axes, as the tools that read them expect.
    fn writes_y_up(&self) -> bool {
        false
    }

    /// Reads a file; `resolve` fetches the files it refers to (the pictures
    /// beside a `meta.json`), for a format that's more than one file. Only
    /// called if [`Self::can_read`].
    fn read(&self, _data: &[u8], _resolve: Resolver<'_>) -> Result<SplatFile, String> {
        Err(format!("{} files can't be read", self.name()))
    }

    /// [`Self::read`] for the file at `path` (`None` on the web, or for
    /// data that isn't a file's), shared rather than lent, which is what
    /// the app calls. Most formats keep this default, which leaves `path`
    /// aside. One that reads on another thread, which may go on after its
    /// caller stops waiting (a sandboxed plugin's, on the web), keeps the file alive for that thread. Sandboxed plugins'
    /// formats fetch the files a file refers to themselves, from its folder
    /// (and the folders under it) only, rather than through `resolve`, which
    /// looks further: an OBJ's textures may be in `../textures`.
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        resolve: Resolver<'_>,
    ) -> Result<SplatFile, String> {
        let _ = path;
        self.read(&data, resolve)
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

    /// [`Self::write`] with `cloud` shared rather than lent, which is what
    /// the app calls; see [`Self::read_from`].
    fn write_shared(
        &self,
        cloud: Arc<SplatCloud>,
        antialiased: bool,
        out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        self.write(&cloud, antialiased, out)
    }
}

/// Fetches a file another one refers to (an OBJ's materials, a texture, a
/// glTF buffer) by the path written in it; `None` if it isn't there.
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// A mesh file format, read, written or both. Like [`SplatFormat`], used
/// on worker threads, hence `Send + Sync`. Its files may hold splats too,
/// placed among the meshes ([`MeshFile::splats`], as glTF's are): the app
/// adds a splat layer for each.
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

    /// [`Self::sniff`] with `data` shared rather than lent, which is what
    /// the app calls; see [`SplatFormat::read_from`].
    fn sniff_shared(&self, data: &Arc<Vec<u8>>) -> bool {
        self.sniff(data)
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
    /// if [`Self::can_read`]. A format whose files hold only meshes returns
    /// [`MeshFile::new`]. What isn't found or can't be read, but the meshes
    /// can go without, goes in [`MeshFile::left_out`], which the app warns
    /// with, rather than failing.
    fn read(&self, _data: &[u8], _resolve: Resolver<'_>) -> Result<MeshFile, String> {
        Err(format!("{} files can't be read", self.name()))
    }

    /// [`Self::read`] for the file at `path`, shared rather than lent, which
    /// is what the app calls; see [`SplatFormat::read_from`].
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        resolve: Resolver<'_>,
    ) -> Result<MeshFile, String> {
        let _ = path;
        self.read(&data, resolve)
    }

    /// Writes `scene`: the visible mesh layers, a root node each holding
    /// its transform, colors and hidden faces baked in. Only called if
    /// [`Self::can_write`].
    fn write(&self, _scene: &MeshScene, _out: &mut dyn std::io::Write) -> Result<(), String> {
        Err(format!("{} files can't be written", self.name()))
    }
}

/// A whole scene, as a [`ProjectFormat`] reads or writes it: the layers and
/// what the app shows them with. Everything but the document is optional
/// when read; the app keeps its own for what's left out.
pub struct Scene {
    /// Shared rather than copied: big scenes are gigabytes. While a scene is
    /// being written, the app doesn't edit the document. It holds the
    /// lighting, the environment map and the up axis too
    /// ([`gw_core::Snapshot::lighting`], [`gw_core::Snapshot::environment`],
    /// [`gw_core::Snapshot::up_axis`]): a reader sets them with
    /// [`Document::set_lighting`], [`Document::set_environment`] and
    /// [`Document::set_up_axis`].
    pub document: Arc<Document>,
    pub camera: Option<SceneCamera>,
    pub view: Option<ViewSettings>,
    /// What the file has that isn't here (files it refers to that weren't
    /// found, say), a short line each for the app to warn with, as
    /// [`MeshFile::left_out`]. Nothing when writing.
    pub left_out: Vec<String>,
}

impl Scene {
    /// Just the document, with nothing else.
    pub fn new(document: Document) -> Self {
        Self {
            document: Arc::new(document),
            camera: None,
            view: None,
            left_out: Vec::new(),
        }
    }
}

/// The viewport's camera, which orbits `target`: turned by `yaw` about the
/// scene's up axis ([`gw_core::Snapshot::up_axis`]) and raised by `pitch`
/// above the horizon (radians), `distance` away.
/// [`SceneCamera::looking_from`] makes one from an eye position.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCamera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Vertical field of view in radians; an orthographic view shows what a
    /// perspective one shows at `target`'s depth.
    pub fov_y: f32,
    pub orthographic: bool,
    /// Flying speed, in orbit distances per second.
    pub fly_speed: f32,
}

impl SceneCamera {
    /// A perspective camera at `eye` looking at `target`, in a scene with
    /// `up` up.
    pub fn looking_from(eye: Vec3, target: Vec3, up: UpAxis, fov_y: f32) -> Self {
        // `eye()` backwards: the offset in the frame where `up` is +Y.
        let offset = up.to_y_up() * (eye - target);
        let distance = offset.length().max(1e-6);
        Self {
            target,
            yaw: offset.x.atan2(offset.z),
            pitch: (offset.y / distance).clamp(-1.0, 1.0).asin(),
            distance,
            fov_y,
            orthographic: false,
            fly_speed: 1.0,
        }
    }

    /// Where the camera is, in the world space of a scene with `up` up.
    pub fn eye(&self, up: UpAxis) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let offset = Vec3::new(sy * cp, sp, cy * cp) * self.distance;
        self.target + up.to_y_up().inverse() * offset
    }
}

/// A file being written that can also seek, as zip writers need.
pub trait WriteSeek: std::io::Write + std::io::Seek {}

impl<T: std::io::Write + std::io::Seek> WriteSeek for T {}

/// A format for whole scenes (several layers, with their transforms, and
/// what they're shown with), read, written or both. Opening one replaces
/// the scene, as File → Open does. Like [`SplatFormat`], used on worker
/// threads, hence `Send + Sync`.
pub trait ProjectFormat: Send + Sync {
    /// Shown in menus and save dialogs, e.g. "Gausswerk project".
    fn name(&self) -> &str;

    /// File extensions, lower case, without the dot. Files are saved with
    /// the first.
    fn extensions(&self) -> &[&str];

    /// Whether `data` (a whole file) is in this format by its content; see
    /// [`SplatFormat::sniff`]. Project formats are asked first, so be sure:
    /// a zip, say, is only yours if it holds your manifest.
    fn sniff(&self, _data: &[u8]) -> bool {
        false
    }

    fn can_read(&self) -> bool {
        false
    }

    fn can_write(&self) -> bool {
        false
    }

    /// Reads a file; `resolve` fetches the files it refers to. Only called
    /// if [`Self::can_read`].
    fn read(&self, _data: &[u8], _resolve: Resolver<'_>) -> Result<Scene, String> {
        Err(format!("{} files can't be read", self.name()))
    }

    /// Writes `scene`. Its document still holds deleted splats and removed
    /// layers (for undo): leave those out ([`gw_core::SplatState::is_deleted`],
    /// [`gw_core::Layer::removed`]). Only called if [`Self::can_write`].
    fn write(&self, _scene: &Scene, _out: &mut dyn WriteSeek) -> Result<(), String> {
        Err(format!("{} files can't be written", self.name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_looking_from_an_eye_is_there() {
        for up in UpAxis::ALL {
            let target = Vec3::new(1.0, -2.0, 0.5);
            let eye = Vec3::new(-3.0, 4.0, 2.0);
            let camera = SceneCamera::looking_from(eye, target, up, 1.0);
            assert!(
                camera.eye(up).abs_diff_eq(eye, 1e-4),
                "{up:?}: {}",
                camera.eye(up)
            );
            assert!((camera.distance - eye.distance(target)).abs() < 1e-4);
        }
    }
}
