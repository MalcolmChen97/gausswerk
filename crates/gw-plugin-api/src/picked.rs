//! Files and folders the user picked for a plugin to read
//! ([`crate::Request::OpenFiles`], [`crate::Request::OpenFolder`]): named
//! by their path under what was picked, never by where that is.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Lists and opens what the user picked, for [`PickedFiles`]: on the web the
/// app's, over what the browser hands it. The paths it gets are checked and
/// tidied: names joined by `/`, or empty for the top.
pub trait FileSource: Send + Sync {
    /// The names of the files directly in `folder`, in any order.
    fn files(&self, folder: &str) -> Result<Vec<String>, String>;
    /// The names of the folders directly in `folder`.
    fn folders(&self, folder: &str) -> Result<Vec<String>, String>;
    /// The file at `path`, and its size in bytes.
    fn open(&self, path: &str) -> Result<(Box<dyn ReadSeek>, u64), String>;
}

/// What a picked file is read from. (A trait object can have one trait
/// besides marker traits such as `Send`, so this one stands for the three.)
pub trait ReadSeek: Read + Seek + Send {}

impl<T: Read + Seek + Send> ReadSeek for T {}

/// What the user picked in a dialog ([`crate::Answer::Picked`]): a folder
/// with all that's under it, or files. Clones are the same pick, which can go
/// to a job's work.
///
/// Files are named by their path under the pick, with `/` between folders
/// (`images/left/0001.jpg`), and a picked file by its name alone.
#[derive(Clone)]
pub struct PickedFiles {
    name: String,
    source: Arc<dyn FileSource>,
}

impl PickedFiles {
    /// For the app: what the user picked, called `name`, read from `source`.
    pub fn new(name: impl Into<String>, source: impl FileSource + 'static) -> Self {
        Self {
            name: name.into(),
            source: Arc::new(source),
        }
    }

    /// The folder at `path` on the disk, as if the user had picked it (in a
    /// plugin's tests, say). Fails if it isn't there.
    pub fn of_folder(path: &Path) -> Result<Self, String> {
        // As `open` compares it with: links followed.
        let root = path.canonicalize().map_err(|e| said(&e))?;
        if !root.is_dir() {
            return Err("not a folder".into());
        }
        Ok(Self::new(file_name(path), Folder(root)))
    }

    /// The files at `paths` on the disk, as if the user had picked them.
    pub fn of_files(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let files: Vec<_> = (paths.into_iter())
            .map(|path| (file_name(&path), path))
            .collect();
        let name = files.first().map_or_else(String::new, |f| f.0.clone());
        Self::new(name, Files(files))
    }

    /// The folder's name, or the first file's, for messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The names of the files directly in `folder`, a path under the pick
    /// ("" for its top), in order.
    pub fn files(&self, folder: &str) -> Result<Vec<String>, String> {
        self.list(folder, |source, folder| source.files(folder))
    }

    /// The names of the folders directly in `folder`, as [`Self::files`], to
    /// list in turn. Links to folders are left out, so that going through
    /// all of them ends. The web leaves out folders with no files in or under
    /// them, as the browser does.
    pub fn folders(&self, folder: &str) -> Result<Vec<String>, String> {
        self.list(folder, |source, folder| source.folders(folder))
    }

    fn list(
        &self,
        folder: &str,
        names: impl FnOnce(&dyn FileSource, &str) -> Result<Vec<String>, String>,
    ) -> Result<Vec<String>, String> {
        let parts = parts(folder)?.join("/");
        let mut names = names(&*self.source, &parts).map_err(|e| match folder {
            "" => e,
            _ => format!("{folder}: {e}"),
        })?;
        names.sort_unstable();
        Ok(names)
    }

    /// Opens the file at `path` under the pick. It has to be there: a path
    /// with `..`, an absolute one or a link that leads out of the picked
    /// folder is refused.
    ///
    /// On the web, open and read files in a job's work: the page's own
    /// thread can't wait for them.
    pub fn open(&self, path: &str) -> Result<PickedFile, String> {
        let parts = parts(path)?;
        let Some(name) = parts.last() else {
            return Err(format!("{path:?}: names no file"));
        };
        let (reader, size) =
            (self.source.open(&parts.join("/"))).map_err(|e| format!("{path}: {e}"))?;
        Ok(PickedFile {
            name: (*name).to_owned(),
            size,
            reader,
        })
    }
}

impl std::fmt::Debug for PickedFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PickedFiles")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The same pick: clones of one.
impl PartialEq for PickedFiles {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source)
    }
}

/// A file opened with [`PickedFiles::open`], read as any with
/// [`std::io::Read`] and [`std::io::Seek`]. For many small reads, put it in a
/// [`std::io::BufReader`]: on the web each is a request to the browser.
pub struct PickedFile {
    name: String,
    size: u64,
    reader: Box<dyn ReadSeek>,
}

impl PickedFile {
    /// Its name, without its folder.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its size in bytes, when it was opened.
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl Read for PickedFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for PickedFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.reader.seek(to)
    }
}

impl std::fmt::Debug for PickedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PickedFile")
            .field("name", &self.name)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// `path`'s folder and file names (none for the top), if it stays under the
/// pick by its text: relative, without `..`, and on Windows without drives,
/// streams or device names. `/` and `\` both separate (files written on
/// Windows name others with `\`).
fn parts(path: &str) -> Result<Vec<&str>, String> {
    if path.contains('\0') {
        return Err(format!("{path:?}: a path can't hold a NUL"));
    }
    if path.starts_with(['/', '\\']) {
        return Err(format!(
            "{path}: an absolute path (only paths relative to the folder)"
        ));
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err(format!("{path}: `..` leads out of the folder")),
            // `C:` is a drive, `file:name` an NTFS stream. Elsewhere they're
            // names like others (`12:30.jpg`).
            _ if cfg!(windows) && part.contains(':') => {
                return Err(format!("{path}: a drive or stream (`:`) isn't allowed"));
            }
            _ if cfg!(windows) && is_device(part) => {
                return Err(format!("{path}: {part} is a device, not a file"));
            }
            _ => parts.push(part),
        }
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

/// The last name in `path`: a drive's root has none, and goes by its letter.
fn file_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => (path.to_string_lossy())
            .trim_end_matches(['/', '\\'])
            .to_owned(),
    }
}

fn said(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "not found".into(),
        _ => e.to_string(),
    }
}

/// Opens the file at `path` on the disk.
fn open(path: &Path) -> Result<(Box<dyn ReadSeek>, u64), String> {
    let metadata = path.metadata().map_err(|e| said(&e))?;
    // Checked first: opening a folder fails as "access denied" on Windows.
    if !metadata.is_file() {
        return Err("not a file".into());
    }
    let file = std::fs::File::open(path).map_err(|e| said(&e))?;
    Ok((Box::new(file), metadata.len()))
}

/// A folder on the disk, as `canonicalize` gives it.
struct Folder(PathBuf);

impl Folder {
    /// The real path of `path`, if it's still in the folder: a link inside may
    /// lead out of it (and on Windows, a device's path).
    fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        // `extend` on a `PathBuf` pushes each part, with the platform's
        // separator between.
        let mut joined = self.0.clone();
        joined.extend(path.split('/').filter(|part| !part.is_empty()));
        let real = joined.canonicalize().map_err(|e| said(&e))?;
        match real.starts_with(&self.0) {
            true => Ok(real),
            false => Err("leads out of the folder".into()),
        }
    }

    /// The names in `folder` that `keep` says to. One that isn't
    /// Unicode couldn't be asked for by it, so it's left out.
    fn names(
        &self,
        folder: &str,
        keep: impl Fn(&std::fs::DirEntry) -> bool,
    ) -> Result<Vec<String>, String> {
        let entries = (self.resolve(folder)?.read_dir()).map_err(|e| said(&e))?;
        Ok(entries
            .filter_map(Result::ok)
            .filter(keep)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect())
    }
}

impl FileSource for Folder {
    fn files(&self, folder: &str) -> Result<Vec<String>, String> {
        // `metadata` follows a link, where the entry's own doesn't.
        self.names(folder, |entry| {
            (entry.path().metadata()).is_ok_and(|to| to.is_file())
        })
    }

    fn folders(&self, folder: &str) -> Result<Vec<String>, String> {
        self.names(folder, |entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
    }

    fn open(&self, path: &str) -> Result<(Box<dyn ReadSeek>, u64), String> {
        open(&self.resolve(path)?)
    }
}

/// Files on the disk, by name.
struct Files(Vec<(String, PathBuf)>);

impl FileSource for Files {
    fn files(&self, folder: &str) -> Result<Vec<String>, String> {
        match folder {
            "" => Ok(self.0.iter().map(|(name, _)| name.clone()).collect()),
            _ => Err("not found".into()),
        }
    }

    fn folders(&self, folder: &str) -> Result<Vec<String>, String> {
        match folder {
            "" => Ok(Vec::new()),
            _ => Err("not found".into()),
        }
    }

    fn open(&self, path: &str) -> Result<(Box<dyn ReadSeek>, u64), String> {
        let file = self.0.iter().find(|(name, _)| name == path);
        open(&file.ok_or("not found")?.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, empty.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gw-picked-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read(picked: &PickedFiles, path: &str) -> Result<String, String> {
        let mut text = String::new();
        let mut file = picked.open(path)?;
        file.read_to_string(&mut text).map_err(|e| e.to_string())?;
        assert_eq!(file.size(), text.len() as u64);
        Ok(text)
    }

    #[test]
    fn a_folder_is_listed_and_read_however_deep() {
        let root = temp("deep");
        let dir = root.join("house");
        for (path, text) in [
            ("notes.txt", "notes"),
            ("images/b.jpg", "b"),
            ("images/a.jpg", "a"),
            ("images/left/cam 1/0001.jpg", "first"),
            ("sparse/0/cameras.txt", "cameras"),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::write(root.join("secret.txt"), "secret").unwrap();

        let picked = PickedFiles::of_folder(&dir).unwrap();
        assert_eq!(picked.name(), "house");
        assert_eq!(picked.files("").unwrap(), ["notes.txt"]);
        assert_eq!(picked.folders("").unwrap(), ["images", "sparse"]);
        assert_eq!(picked.files("images").unwrap(), ["a.jpg", "b.jpg"]);
        assert_eq!(picked.folders("images/left/").unwrap(), ["cam 1"]);
        assert_eq!(picked.files("images/left/cam 1").unwrap(), ["0001.jpg"]);
        assert_eq!(
            read(&picked, "images/left/cam 1/0001.jpg").unwrap(),
            "first"
        );
        assert_eq!(read(&picked, "sparse\\0\\cameras.txt").unwrap(), "cameras");
        // Part of a file.
        let mut file = picked.open("sparse/0/cameras.txt").unwrap();
        assert_eq!(file.name(), "cameras.txt");
        let mut part = [0; 3];
        file.seek(SeekFrom::Start(3)).unwrap();
        file.read_exact(&mut part).unwrap();
        assert_eq!(&part, b"era");

        for (path, why) in [
            ("images/gone.jpg", "images/gone.jpg: not found"),
            ("images", "images: not a file"),
            (
                "../secret.txt",
                "../secret.txt: `..` leads out of the folder",
            ),
            ("", "\"\": names no file"),
        ] {
            assert_eq!(picked.open(path).unwrap_err(), why);
        }
        assert!(picked.files("..").is_err());
        assert!(picked.folders("gone").is_err());
        assert!(PickedFiles::of_folder(&dir.join("notes.txt")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn picked_files_are_read_by_name_and_nothing_beside_them() {
        let dir = temp("files");
        for name in ["b.txt", "a.txt", "other.txt"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
        let picked = PickedFiles::of_files([dir.join("b.txt"), dir.join("a.txt")]);
        assert_eq!(picked.name(), "b.txt");
        assert_eq!(picked.files("").unwrap(), ["a.txt", "b.txt"]);
        assert!(picked.folders("").unwrap().is_empty());
        assert_eq!(read(&picked, "a.txt").unwrap(), "a.txt");
        assert_eq!(
            picked.open("other.txt").unwrap_err(),
            "other.txt: not found"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paths_that_leave_the_folder_by_their_text_are_refused() {
        assert_eq!(parts("a/b\\c.png").unwrap(), ["a", "b", "c.png"]);
        assert_eq!(parts("./a//b.png").unwrap(), ["a", "b.png"]);
        assert!(parts("./").unwrap().is_empty());
        for bad in [
            "../a.png",
            "a/../../b",
            "/etc/passwd",
            "\\\\server\\share\\a",
            "a\0b",
        ] {
            assert!(parts(bad).is_err(), "{bad:?}");
        }
        for windows in [
            "C:/Windows/win.ini",
            "c:a.png",
            "a.png:stream",
            "nul",
            "textures/COM1.png",
        ] {
            assert_eq!(parts(windows).is_err(), cfg!(windows), "{windows:?}");
        }
        assert!(!is_device("console.png") && !is_device("com10"));
    }
}
