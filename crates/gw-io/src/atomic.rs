//! Saving a file whole or not at all. A save is written to a temporary file
//! next to the target (same folder, so the same volume), flushed to the
//! disk, and only then renamed over the target, which replaces it in one
//! step. A save that fails, is cancelled or is cut off by the process ending
//! never leaves a half-written target: at worst a temporary file named
//! `<target name>.gausswerk-<pid>-<n>.tmp` is left behind.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// What a temporary file's name has after the target's name and the
/// process id, to recognize leftovers by.
pub const TEMP_MARKER: &str = ".gausswerk-";

/// The message of a save that was cancelled.
pub const CANCELLED: &str = "save cancelled";

/// A save to `target`, shared by the thread writing it and the one that may
/// cancel it or show how far it got (cloning it is cheap).
#[derive(Clone, Debug)]
pub struct AtomicSave {
    state: Arc<State>,
}

#[derive(Debug)]
struct State {
    target: PathBuf,
    temp: PathBuf,
    cancelled: AtomicBool,
    written: AtomicU64,
}

/// The file a save's `write` gets: the temporary file, buffered, counting
/// what's written and failing once the save is cancelled.
pub type SaveWriter = BufWriter<Counted>;

/// The temporary file under a [`SaveWriter`]'s buffer.
pub struct Counted {
    file: File,
    state: Arc<State>,
}

impl Counted {
    fn check(&self) -> std::io::Result<()> {
        if self.state.cancelled.load(Ordering::Relaxed) {
            Err(std::io::Error::other(CANCELLED))
        } else {
            Ok(())
        }
    }
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.check()?;
        let n = self.file.write(buf)?;
        self.state.written.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for Counted {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.check()?;
        self.file.seek(pos)
    }
}

/// Removes the temporary file when dropped unless the save went through,
/// also when `write` panics.
struct Cleanup<'a>(Option<&'a Path>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if let Some(temp) = self.0 {
            let _ = std::fs::remove_file(temp);
        }
    }
}

impl AtomicSave {
    /// A save to `target`, with its temporary file's name picked: the
    /// process id and a counter keep saves of the same file apart.
    pub fn new(target: PathBuf) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut name = target.file_name().unwrap_or_default().to_owned();
        name.push(format!("{TEMP_MARKER}{}-{n}.tmp", std::process::id()));
        let temp = target.with_file_name(name);
        Self {
            state: Arc::new(State {
                target,
                temp,
                cancelled: AtomicBool::new(false),
                written: AtomicU64::new(0),
            }),
        }
    }

    pub fn target(&self) -> &Path {
        &self.state.target
    }

    /// Where it's written until it's complete.
    pub fn temp(&self) -> &Path {
        &self.state.temp
    }

    /// Bytes written to the temporary file so far.
    pub fn written(&self) -> u64 {
        self.state.written.load(Ordering::Relaxed)
    }

    /// Makes the save fail at its next write (the target stays as it was),
    /// and removes the temporary file now if it can, for when the process
    /// is about to end. If the save is already being renamed into place, it
    /// goes through: the target is then complete.
    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::Relaxed);
        // On Windows the writer's open handle allows deleting: the name
        // goes now or once the handle closes, and the rename then fails.
        let _ = std::fs::remove_file(&self.state.temp);
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Relaxed)
    }

    /// Calls `write` with the temporary file, then puts it in place of the
    /// target. On any error (from `write`, the disk or a cancel) the
    /// temporary file is removed and the target is left as it was.
    pub fn write(
        &self,
        write: impl FnOnce(&mut SaveWriter) -> Result<(), String>,
    ) -> Result<(), String> {
        let temp = self.temp();
        // A file of that name would be someone else's: don't touch it.
        let file = File::create_new(temp).map_err(|e| e.to_string())?;
        let mut cleanup = Cleanup(Some(temp));
        let mut out = BufWriter::with_capacity(
            1 << 16,
            Counted {
                file,
                state: Arc::clone(&self.state),
            },
        );
        write(&mut out)?;
        let counted = out.into_inner().map_err(|e| e.error().to_string())?;
        // On the disk before the rename, so a crash can't leave the target
        // renamed but empty.
        counted.file.sync_all().map_err(|e| e.to_string())?;
        drop(counted);
        if self.is_cancelled() {
            return Err(CANCELLED.into());
        }
        // Replaces an existing target (on Windows too).
        std::fs::rename(temp, self.target()).map_err(|e| e.to_string())?;
        cleanup.0 = None;
        Ok(())
    }
}

/// Writes `path` with `write` whole or not at all (see [`AtomicSave`]).
pub fn write_file(
    path: &Path,
    write: impl FnOnce(&mut SaveWriter) -> Result<(), String>,
) -> Result<(), String> {
    AtomicSave::new(path.to_owned()).write(write)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty folder of its own in the temp folder.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gw_atomic_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_save_replaces_the_target() {
        let dir = folder("replace");
        let target = dir.join("scene.spz");
        std::fs::write(&target, b"old").unwrap();
        let save = AtomicSave::new(target.clone());
        assert_eq!(save.temp().parent(), Some(dir.as_path()));
        assert!(
            save.temp()
                .to_string_lossy()
                .contains(&format!("scene.spz{TEMP_MARKER}"))
        );
        save.write(|out| {
            out.write_all(b"new and longer")
                .map_err(|e| e.to_string())?;
            // Formats seek back to patch headers.
            out.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            out.write_all(b"NEW").map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"NEW and longer");
        assert_eq!(save.written(), 17);
        assert_eq!(files(&dir), ["scene.spz"]);
        // A new file too.
        let other = dir.join("other.ply");
        write_file(&other, |out| out.write_all(b"x").map_err(|e| e.to_string())).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"x");
        assert_eq!(files(&dir), ["other.ply", "scene.spz"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_save_leaves_the_target_and_no_temporary_file() {
        let dir = folder("fail");
        let target = dir.join("scene.ply");
        std::fs::write(&target, b"good").unwrap();
        let result = write_file(&target, |out| {
            // Past the buffer, so some of it is on the disk.
            out.write_all(&[7; 1 << 20]).map_err(|e| e.to_string())?;
            Err("out of splats".into())
        });
        assert_eq!(result, Err("out of splats".into()));
        assert_eq!(std::fs::read(&target).unwrap(), b"good");
        assert_eq!(files(&dir), ["scene.ply"]);

        // A panicking format.
        let panicked = std::panic::catch_unwind(|| {
            write_file(&target, |out| {
                out.write_all(&[7; 1 << 20]).unwrap();
                panic!("format bug");
            })
        });
        assert!(panicked.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"good");
        assert_eq!(files(&dir), ["scene.ply"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cancelled_save_stops_and_leaves_the_target() {
        let dir = folder("cancel");
        let target = dir.join("scene.sog");
        std::fs::write(&target, b"good").unwrap();
        let save = AtomicSave::new(target.clone());
        let canceller = save.clone();
        let result = save.write(|out| {
            out.write_all(&[1; 1 << 20]).map_err(|e| e.to_string())?;
            // From another thread, in the app.
            #[expect(clippy::disallowed_methods, reason = "a native test")]
            std::thread::scope(|s| {
                s.spawn(|| canceller.cancel());
            });
            out.write_all(&[2; 1 << 20]).map_err(|e| e.to_string())?;
            out.write_all(&[3; 1 << 20]).map_err(|e| e.to_string())
        });
        assert_eq!(result, Err(CANCELLED.into()));
        assert_eq!(std::fs::read(&target).unwrap(), b"good");
        assert_eq!(files(&dir), ["scene.sog"]);

        // Cancelled after the last write: still not renamed.
        let save = AtomicSave::new(target.clone());
        let result = save.write(|out| {
            out.write_all(b"late").map_err(|e| e.to_string())?;
            save.cancel();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"good");
        assert_eq!(files(&dir), ["scene.sog"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
