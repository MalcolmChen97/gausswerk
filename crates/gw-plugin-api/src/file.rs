//! Files a plugin writes where the user says ([`crate::Request::SaveFile`]):
//! natively through the save dialog, on the web as a download.

use std::sync::{Arc, Mutex, TryLockError};

use crate::WriteSeek;

/// Writes a file for the app: natively whole or not at all, where the user
/// picked; on the web into memory, then downloaded. Made by the app;
/// plugins write through [`FileTarget`].
pub trait FileSink: Send {
    /// Calls `write` once with the file, then finishes it.
    ///
    /// `self: Box<Self>` lets a boxed trait object be consumed, as a file
    /// is written once.
    fn write(
        self: Box<Self>,
        write: &mut dyn FnMut(&mut dyn WriteSeek) -> Result<(), String>,
    ) -> Result<(), String>;
}

/// A file the user picked to save to ([`crate::Answer::SaveFile`]),
/// written once with [`FileTarget::write`], from a job's work or the UI
/// thread. Clones are the same file.
#[derive(Clone)]
pub struct FileTarget {
    name: String,
    /// Taken by the one write. A lock that's only ever tried, never waited
    /// for: the web's UI thread can't wait for one.
    sink: Arc<Mutex<Option<Box<dyn FileSink>>>>,
}

impl FileTarget {
    /// For the app: the file `name` (without its folder), written by
    /// `sink`.
    pub fn new(name: impl Into<String>, sink: Box<dyn FileSink>) -> Self {
        Self {
            name: name.into(),
            sink: Arc::new(Mutex::new(Some(sink))),
        }
    }

    /// The file's name, without its folder, for messages ("Saved
    /// render.png.").
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Writes the file with `write`, natively whole or not at all. Fails
    /// with what `write` or the disk says, or if the file is written
    /// already (or being written).
    pub fn write(
        &self,
        write: impl FnOnce(&mut dyn WriteSeek) -> Result<(), String>,
    ) -> Result<(), String> {
        let sink = match self.sink.try_lock() {
            Ok(mut sink) => sink.take(),
            // A write that panicked leaves nothing to take but its sink.
            Err(TryLockError::Poisoned(e)) => e.into_inner().take(),
            Err(TryLockError::WouldBlock) => None,
        };
        let Some(sink) = sink else {
            return Err(format!("{} is written already.", self.name));
        };
        // `FnOnce` called through `FnMut`: it's taken out on the first call.
        let mut write = Some(write);
        sink.write(&mut |out| match write.take() {
            Some(write) => write(out),
            None => Err("The file was written twice.".into()),
        })
    }
}

impl std::fmt::Debug for FileTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileTarget")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The same file: clones of one target.
impl PartialEq for FileTarget {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.sink, &other.sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps what's written to it in memory.
    struct Memory(std::sync::mpsc::Sender<Vec<u8>>);

    impl FileSink for Memory {
        fn write(
            self: Box<Self>,
            write: &mut dyn FnMut(&mut dyn WriteSeek) -> Result<(), String>,
        ) -> Result<(), String> {
            let mut out = std::io::Cursor::new(Vec::new());
            write(&mut out)?;
            self.0.send(out.into_inner()).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn a_file_is_written_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let target = FileTarget::new("a.txt", Box::new(Memory(tx)));
        let copy = target.clone();
        assert_eq!(target, copy);
        target
            .write(|out| out.write_all(b"hi").map_err(|e| e.to_string()))
            .unwrap();
        assert_eq!(rx.recv().unwrap(), b"hi");
        assert!(copy.write(|_| Ok(())).is_err());
    }
}
