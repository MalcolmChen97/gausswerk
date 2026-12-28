//! Paths written in files: an OBJ's textures, a glTF's buffers, the photos of
//! a capture. Whoever made the file chose them, and it may be a stranger, so
//! none may lead to another computer: Windows signs in to a server that a
//! path names, handing it the user's name and a hash of their password,
//! before it knows whether the file is there.

use std::path::Path;

/// Whether `path`, as written in a file, may lead to another computer
/// (`\\server\share\wood.png`, with slashes of either kind). Also true for
/// Windows' other paths that start so (`\\?\`, `\\.\`), which reach servers and
/// devices.
pub fn is_network_path(path: &str) -> bool {
    let mut start = path.chars();
    let mut separator = || matches!(start.next(), Some('/' | '\\'));
    (separator() && separator()) || path.starts_with(r"\??\")
}

/// Reads the file that `file` calls `name`: by its path from `file`'s folder,
/// unless that [`is_network_path`], or else by its name alone in that folder
/// (exporters often write absolute paths of the machine they ran on).
/// `None` if it's in neither place.
pub fn read_named(file: &Path, name: &str) -> Option<Vec<u8>> {
    let dir = file.parent().unwrap_or(Path::new(""));
    let by_path = (!is_network_path(name))
        .then(|| std::fs::read(dir.join(name)).ok())
        .flatten();
    by_path.or_else(|| {
        let alone = name.rsplit(['/', '\\']).next()?;
        std::fs::read(dir.join(alone)).ok()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A path to `path`, which is on this computer, that [`is_network_path`] but
    /// opens all the same: a test sees whether it was opened, without a server.
    pub(crate) fn as_network_path(path: &Path) -> String {
        let path = path.display();
        if cfg!(windows) {
            format!(r"\\?\{path}")
        } else {
            format!("/{path}")
        }
    }

    #[test]
    fn paths_to_other_computers_are_told_apart() {
        for path in [
            r"\\server\share\wood.png",
            "//server/share/wood.png",
            r"\/server\share\wood.png",
            r"/\server/share/wood.png",
            r"\\?\UNC\server\share\wood.png",
            r"\\.\pipe\wood",
            r"\??\UNC\server\share\wood.png",
        ] {
            assert!(is_network_path(path), "{path}");
        }
        for path in [
            "",
            "/",
            "wood.png",
            "tex//wood.png",
            r"..\tex\wood.png",
            "/home/me/wood.png",
            r"C:\models\wood.png",
        ] {
            assert!(!is_network_path(path), "{path}");
        }
    }

    #[test]
    fn named_files_are_read_from_this_computer_only() {
        let dir = std::env::temp_dir().join(format!("gw_named_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tex")).unwrap();
        std::fs::create_dir_all(dir.join("model")).unwrap();
        let wood = dir.join("tex").join("wood.png");
        std::fs::write(&wood, b"elsewhere").unwrap();
        let file = dir.join("model").join("chair.obj");

        let absolute = wood.display().to_string();
        let network = as_network_path(&wood);
        assert!(std::fs::read(&network).is_ok(), "{network} opens");
        let read = |name: &str| read_named(&file, name);
        assert_eq!(read("../tex/wood.png").unwrap(), b"elsewhere");
        assert_eq!(read(&absolute).unwrap(), b"elsewhere");
        assert_eq!(read(&network), None);

        // By its name alone, next to the file.
        std::fs::write(dir.join("model").join("wood.png"), b"beside").unwrap();
        assert_eq!(read(&network).unwrap(), b"beside");
        assert_eq!(read(r"D:\gone\wood.png").unwrap(), b"beside");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
