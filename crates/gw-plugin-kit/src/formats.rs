//! Which registered format reads a file: the dispatch File → Open, Import
//! and dropped files go through, on the formats' public methods
//! ([`SplatFormat::sniff`], [`SplatFormat::extensions`] and their kin).

use std::sync::Arc;

use gw_plugin_api::{MeshFormat, ProjectFormat, Registry, SplatFormat};

/// The splat format to read the file `name` with: the first readable one
/// that recognizes its content, else the first whose extension it has.
pub fn format_for<'a>(
    formats: &'a [Arc<dyn SplatFormat>],
    name: &str,
    data: &Arc<Vec<u8>>,
) -> Option<&'a Arc<dyn SplatFormat>> {
    let readable = || formats.iter().filter(|f| f.can_read());
    let ext = extension(name);
    readable()
        .find(|f| f.sniff_shared(data))
        .or_else(|| readable().find(|f| f.extensions().contains(&ext.as_str())))
}

/// What reads a file: a splat, mesh or project format.
pub enum Reader<'a> {
    Splats(&'a Arc<dyn SplatFormat>),
    Mesh(&'a Arc<dyn MeshFormat>),
    Project(&'a Arc<dyn ProjectFormat>),
}

/// Every registered file format, shared (clones share them) with the
/// threads that read and write files.
#[derive(Clone)]
pub struct FileFormats {
    pub splats: Arc<[Arc<dyn SplatFormat>]>,
    pub meshes: Arc<[Arc<dyn MeshFormat>]>,
    pub projects: Arc<[Arc<dyn ProjectFormat>]>,
}

impl FileFormats {
    pub fn of(registry: &Registry) -> Self {
        Self {
            splats: registry.formats().into(),
            meshes: registry.mesh_formats().into(),
            projects: registry.project_formats().into(),
        }
    }

    /// The format to read the file `name` with: one that recognizes its
    /// content (project formats first, then mesh, then splat formats), else
    /// one whose extension it has (project, then splat, then mesh formats,
    /// so a `.ply` that nothing recognizes is read as splats). Each format
    /// is asked about the content once: a sandboxed plugin's starts the
    /// plugin to answer.
    pub fn reader_for(&self, name: &str, data: &Arc<Vec<u8>>) -> Option<Reader<'_>> {
        let projects = || self.projects.iter().filter(|f| f.can_read());
        let meshes = || self.meshes.iter().filter(|f| f.can_read());
        let splats = || self.splats.iter().filter(|f| f.can_read());
        let ext = extension(name);
        let has_ext = |exts: &[&str]| exts.contains(&ext.as_str());
        if let Some(project) = projects().find(|f| f.sniff(data)) {
            return Some(Reader::Project(project));
        }
        if let Some(mesh) = meshes().find(|f| f.sniff_shared(data)) {
            return Some(Reader::Mesh(mesh));
        }
        if let Some(format) = splats().find(|f| f.sniff_shared(data)) {
            return Some(Reader::Splats(format));
        }
        if let Some(project) = projects().find(|f| has_ext(f.extensions())) {
            return Some(Reader::Project(project));
        }
        if let Some(format) = splats().find(|f| has_ext(f.extensions())) {
            return Some(Reader::Splats(format));
        }
        meshes().find(|f| has_ext(f.extensions())).map(Reader::Mesh)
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
        fn sniff(&self, data: &[u8]) -> bool {
            self.1.is_some_and(|h| data.starts_with(h))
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
        let kind = |name, data: &[u8]| match formats.reader_for(name, &Arc::new(data.to_vec())) {
            Some(Reader::Project(_)) => Some("project"),
            Some(Reader::Mesh(_)) => Some("mesh"),
            Some(Reader::Splats(_)) => Some("splats"),
            None => None,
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
}
