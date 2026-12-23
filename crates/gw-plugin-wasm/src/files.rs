//! The files a file refers to (an OBJ's materials, a glTF's textures), as
//! the `files` interface lends them to a format's read: only from the folder
//! of the file being read, or the folders under it.
//!
//! The app's own formats fetch them through its resolver, which also looks
//! elsewhere (`../textures`, an absolute path an exporter wrote, a file by
//! its name alone). A plugin's reads its folder itself instead, with rules
//! of its own: a path is checked by its text first (relative, no `..`), then
//! followed to the real file (`canonicalize`, through any links), which
//! must still be inside the folder.

use std::path::{Path, PathBuf};

use crate::bindings::gausswerk::plugin::files::{Host, HostResolver};
use crate::engine;
use crate::engine::{HostResult, Resource};
use crate::host::State;
use crate::mesh::Budget;

/// The most files one read may fetch.
pub const MAX_FILES: usize = 1000;

/// The host's side of a `resolver` handle. Plugins only get borrowed ones.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Lent;

/// What a read may fetch, in its store.
#[derive(Default)]
pub(crate) struct Files {
    /// The folder of the file being read, as `canonicalize` gives it (links
    /// followed); `None` if it isn't in one, when nothing can be fetched.
    folder: Option<PathBuf>,
    /// How many files were fetched.
    fetched: usize,
    /// The bytes fetched, up to the host's limit.
    read: Budget,
}

impl Files {
    /// For a read of the file at `path`, with `room` bytes to fetch.
    pub(crate) fn new(path: Option<&Path>, room: usize) -> Self {
        let folder = path
            .and_then(Path::parent)
            .and_then(|folder| folder.canonicalize().ok());
        Self {
            folder,
            fetched: 0,
            read: Budget::new(room),
        }
    }

    /// The file at `path` (relative to the folder), or why not.
    fn fetch(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let parts = parts(path)?;
        let Some(folder) = &self.folder else {
            return Err(format!(
                "{path}: the file being read isn't in a folder, so it has nothing to fetch"
            ));
        };
        if self.fetched >= MAX_FILES {
            return Err(format!("{path}: more than {MAX_FILES} files"));
        }
        // `extend` on a `PathBuf` pushes each part, with the platform's
        // separator between.
        let mut joined = folder.clone();
        joined.extend(&parts);
        // Follows links (and on Windows, `\\?\` and device paths) to the
        // file itself: a link inside the folder may lead out of it.
        let real = joined
            .canonicalize()
            .map_err(|e| format!("{path}: {}", not_found(e)))?;
        if !real.starts_with(folder) {
            return Err(format!("{path}: leads out of the file's folder"));
        }
        let metadata = real.metadata().map_err(|e| format!("{path}: {e}"))?;
        if !metadata.is_file() {
            return Err(format!("{path}: not a file"));
        }
        // Checked before reading, so a huge file isn't read only to be
        // turned away.
        let len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        self.read.take(len).map_err(|e| format!("{path}: {e}"))?;
        let bytes = std::fs::read(&real).map_err(|e| format!("{path}: {e}"))?;
        // It may have grown since.
        self.read
            .take(bytes.len().saturating_sub(len))
            .map_err(|e| format!("{path}: {e}"))?;
        self.fetched += 1;
        Ok(bytes)
    }
}

/// `path`'s file name, as `source.name` gives it; empty without one.
pub(crate) fn file_name(path: Option<&Path>) -> String {
    let name = path.and_then(Path::file_name);
    name.map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn not_found(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "not found".into(),
        _ => e.to_string(),
    }
}

/// `path`'s folder and file names, if it stays in the folder by its text:
/// relative, without `..`, drive letters or device names. `/` and `\` both
/// separate (OBJ files written on Windows use `\`).
fn parts(path: &str) -> Result<Vec<&str>, String> {
    if path.contains('\0') {
        return Err(format!("{path:?}: a path can't hold a NUL"));
    }
    if path.starts_with(['/', '\\']) {
        return Err(format!(
            "{path}: an absolute path (only paths relative to the file's folder)"
        ));
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err(format!("{path}: `..` leads out of the file's folder")),
            // `C:` is a drive, `file:name` an NTFS stream.
            _ if part.contains(':') => {
                return Err(format!("{path}: a drive or stream (`:`) isn't allowed"));
            }
            _ if is_device(part) => {
                return Err(format!("{path}: {part} is a device, not a file"));
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(format!("{path:?}: names no file"));
    }
    Ok(parts)
}

/// Whether Windows takes `name` for a device (`nul`, `con`, `com1`, also
/// with an extension: `nul.txt`), wherever it is.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_lowercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    };
    matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || numbered("com")
        || numbered("lpt")
}

impl Host for State {}

impl HostResolver for State {
    fn resolve(&mut self, _: Resource<Lent>, path: String) -> HostResult<Vec<u8>> {
        Ok(self.files.fetch(&path))
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<Lent>) -> engine::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_leave_the_folder_by_their_text_are_refused() {
        assert_eq!(parts("a/b\\c.png").unwrap(), ["a", "b", "c.png"]);
        assert_eq!(parts("./a//b.png").unwrap(), ["a", "b.png"]);
        for bad in [
            "../a.png",
            "a/../../b",
            "/etc/passwd",
            "\\\\server\\share\\a",
            "C:/Windows/win.ini",
            "c:a.png",
            "a.png:stream",
            "nul",
            "textures/COM1.png",
            "",
            "./",
            "a\0b",
        ] {
            assert!(parts(bad).is_err(), "{bad:?}");
        }
        assert!(!is_device("console.png") && !is_device("com10"));
    }
}
