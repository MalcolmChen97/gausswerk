//! The files plugins read and write besides the one a format is lent (the
//! `files` interface): those a file refers to (an OBJ's materials, a glTF's
//! textures), as a format's read is lent them, only from the folder of the
//! file being read or the folders under it; and those the user picked in a
//! dialog the plugin asked for (`requests.rs`).
//!
//! The app's own formats fetch the files a file refers to through its
//! resolver, which also looks elsewhere (`../textures`, an absolute path an
//! exporter wrote, a file by its name alone). A plugin's reads its folder
//! itself instead, as if the user had picked it: [`PickedFiles`] keeps to it,
//! by a path's text and through any links.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

use gw_plugin_api::{FileTarget, PickedFile, PickedFiles, SourceFile, SourceReader};

use crate::bindings::gausswerk::plugin::files::{
    Host, HostPickedFiles, HostResolver, HostSaveTarget,
};
use crate::engine;
use crate::engine::{HostResult, Resource};
use crate::format::Source;
use crate::host::State;
use crate::mesh::Budget;
use crate::room::{Room, Share};
use crate::views::DrawnViews;

/// The most files one read may fetch.
pub const MAX_FILES: usize = 1000;

/// The most picked files a plugin may have open at once.
const MAX_OPEN: usize = 64;

/// The host's side of a `resolver` handle. Plugins only get borrowed ones.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Lent;

/// What a read may fetch, in its store.
#[derive(Default)]
pub(crate) struct Files {
    /// The folder of the file being read; `None` if it isn't in one, when
    /// nothing can be fetched.
    folder: Option<PickedFiles>,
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
            .and_then(|folder| PickedFiles::of_folder(folder).ok());
        Self {
            folder,
            fetched: 0,
            read: Budget::new(room),
        }
    }

    /// The file at `path` (relative to the folder), or why not.
    fn fetch(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let Some(folder) = &self.folder else {
            return Err(format!(
                "{path}: the file being read isn't in a folder, so it has nothing to fetch"
            ));
        };
        if self.fetched >= MAX_FILES {
            return Err(format!("{path}: more than {MAX_FILES} files"));
        }
        let mut file = folder.open(path)?;
        // Checked before reading, so a huge file isn't read only to be
        // turned away.
        let len = usize::try_from(file.size()).unwrap_or(usize::MAX);
        self.read.take(len).map_err(|e| format!("{path}: {e}"))?;
        let mut bytes = Vec::with_capacity(len);
        file.read_to_end(&mut bytes)
            .map_err(|e| format!("{path}: {e}"))?;
        // It may have grown since.
        self.read
            .take(bytes.len().saturating_sub(len))
            .map_err(|e| format!("{path}: {e}"))?;
        self.fetched += 1;
        Ok(bytes)
    }
}

/// A file a plugin reads: a few bytes at a time, if it likes, wherever they are
/// ([`SourceReader`] holds a part of the file for that).
#[expect(
    unreachable_pub,
    reason = "`Source`, which `bindgen!` re-exports, has it"
)]
pub struct Opened {
    /// Without its folder; empty when the app doesn't say.
    name: String,
    file: SourceReader,
}

impl Opened {
    /// `file`, which the plugin is told is called `name`.
    pub(crate) fn of(file: &SourceFile, name: &str) -> Result<Self, String> {
        Ok(Self {
            name: name.to_owned(),
            file: file.open()?,
        })
    }

    fn picked(file: PickedFile) -> Self {
        Self {
            name: file.name().to_owned(),
            file: SourceReader::new(file.size(), file),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn size(&self) -> u64 {
        self.file.size()
    }

    /// Bytes `offset..offset + length`, fewer past the end.
    pub(crate) fn read(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, String> {
        let start = offset.min(self.size());
        let end = start.saturating_add(length.into()).min(self.size());
        // In one read: into a buffer that grows, it would be many small ones.
        let mut bytes = vec![0; (end - start) as usize];
        (self.file.seek(SeekFrom::Start(start)))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .map_err(|e| match &*self.name {
                "" => e.to_string(),
                name => format!("{name}: {e}"),
            })?;
        Ok(bytes)
    }
}

/// The host's side of a `save-target` handle: the file, and what's written of
/// it so far.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Saving {
    target: FileTarget,
    bytes: Vec<u8>,
    held: Share,
}

impl Saving {
    pub(crate) fn new(target: FileTarget, room: &Room) -> Self {
        Self {
            target,
            bytes: Vec::new(),
            held: room.share(),
        }
    }

    /// The file, for a job to write; fails once it's been written to.
    pub(crate) fn unwritten(self) -> Result<FileTarget, String> {
        match self.bytes.is_empty() {
            true => Ok(self.target),
            false => Err(format!("{} has been written to", self.target.name())),
        }
    }
}

/// What a job is given of what the plugin has: what the user picked
/// (`job.give`, `job.give-target`) and views (`job.give-views`).
#[derive(Clone, Debug)]
pub(crate) enum Given {
    Files(PickedFiles),
    Target(FileTarget),
    Views(DrawnViews),
}

impl Given {
    /// Why the job, given it as `name`, can't read it as something else.
    pub(crate) fn not_that(&self, name: &str) -> String {
        let is = match self {
            Self::Files(_) => "files to read (`given`)",
            Self::Target(_) => "a file to save (`given-target`)",
            Self::Views(_) => "views (`given-views`)",
        };
        format!("{name:?} is {is}")
    }
}

impl Host for State {
    fn save(&mut self, target: Resource<Saving>) -> HostResult {
        let Saving { target, bytes, .. } = self.table.delete(target)?;
        Ok(target.write(|out| out.write_all(&bytes).map_err(|e| e.to_string())))
    }
}

impl HostResolver for State {
    fn resolve(&mut self, _: Resource<Lent>, path: String) -> HostResult<Vec<u8>> {
        Ok(self.files.fetch(&path))
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<Lent>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostPickedFiles for State {
    fn name(&mut self, files: Resource<PickedFiles>) -> engine::Result<String> {
        Ok(self.table.get(&files)?.name().to_owned())
    }

    fn files(&mut self, files: Resource<PickedFiles>, folder: String) -> HostResult<Vec<String>> {
        Ok(self.table.get(&files)?.files(&folder))
    }

    fn folders(&mut self, files: Resource<PickedFiles>, folder: String) -> HostResult<Vec<String>> {
        Ok(self.table.get(&files)?.folders(&folder))
    }

    fn open(&mut self, files: Resource<PickedFiles>, path: String) -> HostResult<Resource<Source>> {
        if self.open_files >= MAX_OPEN {
            return Ok(Err(format!(
                "{path}: more than {MAX_OPEN} files open at once (drop those read)"
            )));
        }
        let file = match self.table.get(&files)?.open(&path) {
            Ok(file) => file,
            Err(why) => return Ok(Err(why)),
        };
        let opened = self.table.push(Source::Picked(Opened::picked(file)))?;
        self.open_files += 1;
        Ok(Ok(opened))
    }

    fn drop(&mut self, files: Resource<PickedFiles>) -> engine::Result<()> {
        self.table.delete(files)?;
        Ok(())
    }
}

impl HostSaveTarget for State {
    fn name(&mut self, target: Resource<Saving>) -> engine::Result<String> {
        Ok(self.table.get(&target)?.target.name().to_owned())
    }

    fn write(&mut self, target: Resource<Saving>, bytes: Vec<u8>) -> HostResult {
        let saving = self.table.get_mut(&target)?;
        Ok(saving.held.take(bytes.len()).map(|()| {
            saving.bytes.extend_from_slice(&bytes);
        }))
    }

    fn drop(&mut self, target: Resource<Saving>) -> engine::Result<()> {
        self.table.delete(target)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_file_is_read_in_any_order_and_no_further_than_its_end() {
        let path = std::env::temp_dir().join(format!("gw-window-{}", std::process::id()));
        // More than a `SourceReader` holds at once.
        let window = 1 << 20;
        let size = 2 * window + 100;
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let picked = PickedFiles::of_files([path.clone()]);
        let mut opened = Opened::picked(picked.open(picked.name()).unwrap());
        assert_eq!(opened.size(), size as u64);
        for (start, length) in [
            (0, 10),
            (window - 5, 10),
            (3, 4),
            (window, 2 * window),
            (size - 3, 10),
            (size + 9, 10),
            (0, size),
        ] {
            let read = opened.read(start as u64, length as u32).unwrap();
            let end = (start + length).min(size);
            assert!(read == bytes[start.min(size)..end], "{start}, {length}");
        }
        let _ = std::fs::remove_file(&path);
    }
}
