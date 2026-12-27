//! The file formats plugins added, and which of them reads or writes a file:
//! the dispatch File → Open, Import, dropped files and `gwcli` go through, on
//! the formats' public methods ([`SplatFormat::sniff`],
//! [`SplatFormat::extensions`] and their kin).

use std::cmp::Reverse;
use std::sync::Arc;

use crate::{MeshFormat, ProjectFormat, SourceFile, SplatFormat};

/// The splat format to read `file` with: the first readable one
/// that recognizes its content, else the first whose extension it has.
pub fn format_for<'a>(
    formats: &'a [Arc<dyn SplatFormat>],
    file: &SourceFile,
) -> Option<&'a Arc<dyn SplatFormat>> {
    let readable = || formats.iter().filter(|f| f.can_read());
    let ext = extension(file.name());
    readable()
        .find(|f| f.sniff(file))
        .or_else(|| readable().find(|f| f.extensions().contains(&ext.as_str())))
}

/// What reads or writes a file: a splat, mesh or project format.
pub enum FileFormat<'a> {
    Splats(&'a Arc<dyn SplatFormat>),
    Mesh(&'a Arc<dyn MeshFormat>),
    Project(&'a Arc<dyn ProjectFormat>),
}

/// Every registered file format, each kind in registration order, which also
/// decides which reads a file that several recognize. Clones share the
/// formats, for the threads that read and write files.
#[derive(Clone, Default)]
pub struct FileFormats {
    pub splats: Vec<Arc<dyn SplatFormat>>,
    pub meshes: Vec<Arc<dyn MeshFormat>>,
    pub projects: Vec<Arc<dyn ProjectFormat>>,
}

impl FileFormats {
    /// Adds a splat file format.
    pub fn register_format(&mut self, format: impl SplatFormat + 'static) {
        self.splats.push(Arc::new(format));
    }

    /// Adds a mesh file format.
    pub fn register_mesh_format(&mut self, format: impl MeshFormat + 'static) {
        self.meshes.push(Arc::new(format));
    }

    /// Adds a project (whole scene) file format.
    pub fn register_project_format(&mut self, format: impl ProjectFormat + 'static) {
        self.projects.push(Arc::new(format));
    }

    /// The format to read `file` with: one that recognizes its
    /// content (project formats first, then mesh, then splat formats), else
    /// one whose extension it has (project, then splat, then mesh formats,
    /// so a `.ply` that nothing recognizes is read as splats). Each format
    /// is asked about the content once: a sandboxed plugin's starts the
    /// plugin to answer.
    pub fn reader_for(&self, file: &SourceFile) -> Option<FileFormat<'_>> {
        let projects = || self.projects.iter().filter(|f| f.can_read());
        let meshes = || self.meshes.iter().filter(|f| f.can_read());
        let splats = || self.splats.iter().filter(|f| f.can_read());
        let ext = extension(file.name());
        let has_ext = |exts: &[&str]| exts.contains(&ext.as_str());
        if let Some(project) = projects().find(|f| f.sniff(file)) {
            return Some(FileFormat::Project(project));
        }
        if let Some(mesh) = meshes().find(|f| f.sniff(file)) {
            return Some(FileFormat::Mesh(mesh));
        }
        if let Some(format) = splats().find(|f| f.sniff(file)) {
            return Some(FileFormat::Splats(format));
        }
        if let Some(project) = projects().find(|f| has_ext(f.extensions())) {
            return Some(FileFormat::Project(project));
        }
        if let Some(format) = splats().find(|f| has_ext(f.extensions())) {
            return Some(FileFormat::Splats(format));
        }
        meshes()
            .find(|f| has_ext(f.extensions()))
            .map(FileFormat::Mesh)
    }

    /// The format to write a file named `name` in: the one with the longest
    /// ending of it as a suffix ([`SplatFormat::suffix`]) or an extension, so
    /// `a.compressed.ply` isn't plain PLY. Of formats that share theirs, a
    /// splat format goes before a project format, and that before a mesh
    /// format. The app has no use for it: there, the user picks the format.
    pub fn writer_for(&self, name: &str) -> Option<FileFormat<'_>> {
        let name = name.to_ascii_lowercase();
        let ends_in = |suffix: &str| {
            let stem = name.strip_suffix(suffix);
            stem.is_some_and(|stem| stem.ends_with('.'))
        };
        let splats = self.splats.iter().filter(|f| f.can_write()).flat_map(|f| {
            let endings = f.extensions().iter().copied().chain([f.suffix()]);
            endings.map(move |e| (e, FileFormat::Splats(f)))
        });
        let projects = self.projects.iter().filter(|f| f.can_write());
        let projects = projects
            .flat_map(|f| (f.extensions().iter()).map(move |&e| (e, FileFormat::Project(f))));
        let meshes = self.meshes.iter().filter(|f| f.can_write());
        let meshes =
            meshes.flat_map(|f| (f.extensions().iter()).map(move |&e| (e, FileFormat::Mesh(f))));
        splats
            .chain(projects)
            .chain(meshes)
            .filter(|(ending, _)| ends_in(ending))
            // The first of the longest, as `max_by_key` would take the last.
            .min_by_key(|(ending, _)| Reverse(ending.len()))
            .map(|(_, format)| format)
    }

    /// The extensions of every format that reads, each once: projects',
    /// then splats', then meshes'.
    pub fn readable_extensions(&self) -> Vec<&str> {
        let projects = self.projects.iter().filter(|f| f.can_read());
        let projects = projects.flat_map(|f| f.extensions().iter().copied());
        let splats = self.splats.iter().filter(|f| f.can_read());
        let splats = splats.flat_map(|f| f.extensions().iter().copied());
        let meshes = self.meshes.iter().filter(|f| f.can_read());
        let meshes = meshes.flat_map(|f| f.extensions().iter().copied());
        let mut exts = Vec::new();
        for ext in projects.chain(splats).chain(meshes) {
            if !exts.contains(&ext) {
                exts.push(ext);
            }
        }
        exts
    }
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
        fn sniff(&self, file: &SourceFile) -> bool {
            self.1.is_some_and(|h| file.starts_with(h))
        }
        fn can_read(&self) -> bool {
            true
        }
    }

    impl ProjectFormat for Ext {
        fn name(&self) -> &str {
            "project"
        }
        fn extensions(&self) -> &[&str] {
            self.0
        }
        fn sniff(&self, file: &SourceFile) -> bool {
            self.1.is_some_and(|h| file.starts_with(h))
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
        fn sniff(&self, file: &SourceFile) -> bool {
            self.1.is_some_and(|h| file.starts_with(h))
        }
        fn can_read(&self) -> bool {
            true
        }
    }

    #[test]
    fn content_comes_first_then_project_splat_and_mesh_extensions() {
        let formats = FileFormats {
            splats: [Arc::new(Ext(&["ply", "zip"], Some(b"ply splats"))) as Arc<dyn SplatFormat>]
                .into(),
            meshes: [
                Arc::new(Ext(&["ply"], Some(b"ply mesh"))) as Arc<dyn MeshFormat>,
                Arc::new(Ext(&["obj"], None)),
            ]
            .into(),
            projects: [Arc::new(Ext(&["proj"], Some(b"PK project"))) as Arc<dyn ProjectFormat>]
                .into(),
        };
        let kind = |name, data: &[u8]| {
            let file = SourceFile::from_bytes(name, data.to_vec());
            formats.reader_for(&file).map(|format| match format {
                FileFormat::Project(_) => "project",
                FileFormat::Mesh(_) => "mesh",
                FileFormat::Splats(_) => "splats",
            })
        };
        assert_eq!(kind("a.ply", b"ply mesh"), Some("mesh"));
        assert_eq!(kind("a.ply", b"ply splats"), Some("splats"));
        // Neither recognizes it: the splat format's extension wins.
        assert_eq!(kind("a.ply", b"ply other"), Some("splats"));
        // Content over a lying extension.
        assert_eq!(kind("a.obj", b"ply splats"), Some("splats"));
        assert_eq!(kind("A.OBJ", b"v 0 0 0"), Some("mesh"));
        assert_eq!(kind("a.txt", b"v 0 0 0"), None);
        // Projects by content before anything else, then by extension.
        assert_eq!(kind("a.zip", b"PK project"), Some("project"));
        assert_eq!(kind("a.proj", b"PK other"), Some("project"));
        assert_eq!(kind("a.proj", b"ply splats"), Some("splats"));
        assert_eq!(formats.readable_extensions(), ["proj", "ply", "zip", "obj"]);
    }
    #[test]
    fn names_choose_the_writer_with_the_longest_ending() {
        /// Writes files of its extension, or its suffix if it has one.
        struct Writes(&'static str, &'static [&'static str], Option<&'static str>);

        impl SplatFormat for Writes {
            fn name(&self) -> &str {
                self.0
            }
            fn extensions(&self) -> &[&str] {
                self.1
            }
            fn suffix(&self) -> &str {
                self.2.unwrap_or(self.1[0])
            }
            fn can_write(&self) -> bool {
                true
            }
        }

        impl ProjectFormat for Writes {
            fn name(&self) -> &str {
                self.0
            }
            fn extensions(&self) -> &[&str] {
                self.1
            }
            fn can_write(&self) -> bool {
                true
            }
        }

        let mut formats = FileFormats::default();
        formats.register_format(Writes("plain", &["ply"], None));
        formats.register_format(Writes("compressed", &["ply"], Some("compressed.ply")));
        formats.register_format(Writes("glb splats", &["glb"], None));
        formats.register_project_format(Writes("glb scene", &["glb"], None));
        formats.register_project_format(Writes("project", &["proj"], None));
        // It reads only.
        formats.register_format(Ext(&["old"], None));
        let writer = |name| match formats.writer_for(name) {
            Some(FileFormat::Splats(f)) => Some(f.name()),
            Some(FileFormat::Project(f)) => Some(f.name()),
            Some(FileFormat::Mesh(f)) => Some(f.name()),
            None => None,
        };
        assert_eq!(writer("a.ply"), Some("plain"));
        assert_eq!(writer("A.Compressed.PLY"), Some("compressed"));
        assert_eq!(writer("a.compressed"), None);
        assert_eq!(writer("a.glb"), Some("glb splats"));
        assert_eq!(writer("a.proj"), Some("project"));
        assert_eq!(writer("a.old"), None);
        assert_eq!(writer("ply"), None);
    }
}
