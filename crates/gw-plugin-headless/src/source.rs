//! The file a format is given to read ([`SourceFile`]): it stays on the disk,
//! or with the browser, until a format asks for some or all of it.

use std::io::{BufRead, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What a file is read from. (A trait object can have one trait besides marker
/// traits such as `Send`, so this one stands for the three.)
pub trait ReadSeek: Read + Seek + Send {}

impl<T: Read + Seek + Send> ReadSeek for T {}

/// How much of a file is read at least: on the web each read is a request to
/// the browser.
const WINDOW: u64 = 1 << 20;

/// How much [`SourceFile::bytes`] reads at once: the browser hands over each
/// piece in memory of its own.
const PIECE: usize = 16 << 20;

/// A file for a format to read. [`Self::open`] reads it a part at a time, which
/// a format of big files should do: on the web, where a tab has 4 GB, a file
/// held whole takes from what its splats can have. [`Self::bytes`] is all of it.
///
/// Clones are the same file, which can go to another thread.
#[derive(Clone)]
pub struct SourceFile(Arc<Inner>);

struct Inner {
    name: String,
    path: Option<PathBuf>,
    size: u64,
    open: Box<Opener>,
    /// The whole file, once a format asked for it.
    whole: Mutex<Option<Arc<Vec<u8>>>>,
}

type Opener = dyn Fn() -> std::io::Result<Box<dyn ReadSeek>> + Send + Sync;

impl SourceFile {
    /// For the app: the file called `name`, of `size` bytes, which `open` opens
    /// at its start, as often as it's asked to.
    pub fn new(
        name: impl Into<String>,
        size: u64,
        open: impl Fn() -> std::io::Result<Box<dyn ReadSeek>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner {
            name: name.into(),
            path: None,
            size,
            open: Box::new(open),
            whole: Mutex::default(),
        }))
    }

    /// The file at `path` on the disk. Fails if it can't be opened.
    pub fn at(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let path = path.to_path_buf();
        Ok(Self(Arc::new(Inner {
            name: name.into_owned(),
            path: Some(path.clone()),
            size,
            open: Box::new(move || Ok(Box::new(std::fs::File::open(&path)?))),
            whole: Mutex::default(),
        })))
    }

    /// A file called `name` that holds `bytes` (in a plugin's tests, say).
    pub fn from_bytes(name: impl Into<String>, bytes: impl Into<Arc<Vec<u8>>>) -> Self {
        let bytes = bytes.into();
        let never = || Err(std::io::ErrorKind::NotFound.into());
        let file = Self::new(name, bytes.len() as u64, never);
        // Before `open` is asked, so it never is.
        *file.whole() = Some(bytes);
        file
    }

    /// Its name, without its folder.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// Where it is; `None` on the web, or for data that isn't a file's.
    pub fn path(&self) -> Option<&Path> {
        self.0.path.as_deref()
    }

    /// Its size in bytes, when the app opened it.
    pub fn size(&self) -> u64 {
        self.0.size
    }

    fn whole(&self) -> MutexGuard<'_, Option<Arc<Vec<u8>>>> {
        // Only ever set whole, so one left by a panic is as good.
        (self.0.whole.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens it at its start.
    pub fn open(&self) -> Result<SourceReader, String> {
        if let Some(bytes) = &*self.whole() {
            let bytes = Cursor::new(Shared(Arc::clone(bytes)));
            return Ok(SourceReader::new(self.size(), bytes));
        }
        let reader = (self.0.open)().map_err(|e| e.to_string())?;
        Ok(SourceReader::new(self.size(), reader))
    }

    /// All of it, held until the last clone of the file goes.
    pub fn bytes(&self) -> Result<Arc<Vec<u8>>, String> {
        // Held while it's read, so that two threads don't both read it.
        let mut whole = self.whole();
        if let Some(bytes) = &*whole {
            return Ok(Arc::clone(bytes));
        }
        let too_big = "it doesn't fit in memory";
        let size = usize::try_from(self.size()).map_err(|_| too_big)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| too_big)?;
        let mut file = (self.0.open)().map_err(|e| e.to_string())?;
        while bytes.len() < size {
            let start = bytes.len();
            bytes.resize(size.min(start + PIECE), 0);
            file.read_exact(&mut bytes[start..])
                .map_err(|e| e.to_string())?;
        }
        Ok(Arc::clone(whole.insert(Arc::new(bytes))))
    }

    /// Its first `length` bytes, for [`crate::SplatFormat::sniff`]: fewer if
    /// it's shorter, none if it can't be read.
    pub fn head(&self, length: usize) -> Vec<u8> {
        let mut head = Vec::new();
        if let Ok(file) = self.open()
            && file.take(length as u64).read_to_end(&mut head).is_err()
        {
            head.clear();
        }
        head
    }

    /// Whether it starts with `magic`.
    pub fn starts_with(&self, magic: &[u8]) -> bool {
        self.head(magic.len()) == magic
    }
}

impl std::fmt::Debug for SourceFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceFile")
            .field("name", &self.0.name)
            .field("path", &self.0.path)
            .field("size", &self.0.size)
            .finish_non_exhaustive()
    }
}

/// Bytes a [`Cursor`] reads: it takes what lends a slice, which an `Arc` of a
/// `Vec` doesn't by itself.
struct Shared(Arc<Vec<u8>>);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// A file being read, in any order, with [`std::io::Read`], [`BufRead`] and
/// [`Seek`]. Small reads are served from a part of the file it holds, wherever
/// they are, where a [`std::io::BufReader`] drops what it holds at each seek.
pub struct SourceReader {
    reader: Box<dyn ReadSeek>,
    size: u64,
    /// Where the next read starts.
    at: u64,
    /// Bytes of the file from `window_at` on.
    window: Vec<u8>,
    window_at: u64,
}

impl SourceReader {
    /// Reads `reader`, which holds `size` bytes, from its start.
    pub fn new(size: u64, reader: impl ReadSeek + 'static) -> Self {
        Self {
            reader: Box::new(reader),
            size,
            at: 0,
            window: Vec::new(),
            window_at: 0,
        }
    }

    /// The file's size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The bytes held from `at` on.
    fn held(&self) -> &[u8] {
        let from = self.at.checked_sub(self.window_at);
        let from = from.and_then(|from| usize::try_from(from).ok());
        from.and_then(|from| self.window.get(from..))
            .unwrap_or_default()
    }
}

impl Read for SourceReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.held().is_empty() && buf.len() as u64 >= WINDOW {
            self.reader.seek(SeekFrom::Start(self.at))?;
            let read = self.reader.read(buf)?;
            self.at += read as u64;
            return Ok(read);
        }
        let read = self.fill_buf()?.read(buf)?;
        self.consume(read);
        Ok(read)
    }
}

impl BufRead for SourceReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.held().is_empty() && self.at < self.size {
            // From a multiple of its size, so that reading backwards, as
            // finding a zip's directory does, finds it held too.
            let start = self.at - self.at % WINDOW;
            self.window.clear();
            self.window_at = start;
            self.reader.seek(SeekFrom::Start(start))?;
            // Reserved whole, or it would be read in many small parts.
            let length = WINDOW.min(self.size - start);
            self.window.resize(length as usize, 0);
            if let Err(e) = self.reader.read_exact(&mut self.window) {
                self.window.clear();
                return Err(e);
            }
        }
        Ok(self.held())
    }

    fn consume(&mut self, amount: usize) {
        self.at += amount as u64;
    }
}

impl Seek for SourceReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a seek to before the file's start",
            )
        })?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const SIZE: usize = 2 * WINDOW as usize + 100;

    fn content() -> Vec<u8> {
        (0..SIZE).map(|i| (i % 251) as u8).collect()
    }

    /// A file that notes the size of each read of it.
    fn noting() -> (SourceFile, Arc<Mutex<Vec<usize>>>) {
        struct Noting(Cursor<Vec<u8>>, Arc<Mutex<Vec<usize>>>);

        impl Read for Noting {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.1.lock().unwrap().push(buf.len());
                self.0.read(buf)
            }
        }

        impl Seek for Noting {
            fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(to)
            }
        }

        let reads = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&reads);
        let file = SourceFile::new("a.bin", SIZE as u64, move || {
            let file = Noting(Cursor::new(content()), Arc::clone(&noted));
            Ok(Box::new(file))
        });
        (file, reads)
    }

    #[test]
    fn a_file_is_read_in_any_order() {
        let (file, content, window) = (noting().0, content(), WINDOW as usize);
        let mut reader = file.open().unwrap();
        for (start, length) in [
            (0, 10),
            (window - 5, 10),
            (3, 4),
            (window, window + 50),
            (window - 1, window + 50),
            (SIZE - 3, 3),
            (0, SIZE),
        ] {
            let mut bytes = vec![0; length];
            reader.seek(SeekFrom::Start(start as u64)).unwrap();
            reader.read_exact(&mut bytes).unwrap();
            assert!(bytes == content[start..start + length], "{start}, {length}");
        }
        assert_eq!(reader.read(&mut [0; 4]).unwrap(), 0, "at the end");
        assert_eq!(reader.seek(SeekFrom::End(-2)).unwrap(), SIZE as u64 - 2);
        assert!(reader.seek(SeekFrom::Current(-(SIZE as i64))).is_err());
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, content[SIZE - 2..]);
    }

    #[test]
    fn small_reads_near_each_other_read_the_file_once() {
        let (file, reads) = noting();
        let mut reader = file.open().unwrap();
        for at in (0..1000).rev() {
            reader.seek(SeekFrom::Start(at)).unwrap();
            reader.read_exact(&mut [0]).unwrap();
        }
        assert_eq!(*reads.lock().unwrap(), [WINDOW as usize]);
    }

    #[test]
    fn asked_for_whole_a_file_is_read_once() {
        let (file, reads) = noting();
        assert!(*file.bytes().unwrap() == content());
        let once = reads.lock().unwrap().len();
        assert!(Arc::ptr_eq(&file.bytes().unwrap(), &file.bytes().unwrap()));
        assert!(file.starts_with(&content()[..10]));
        assert_eq!(reads.lock().unwrap().len(), once);
    }

    #[test]
    fn a_file_is_known_by_its_first_bytes() {
        let file = SourceFile::from_bytes("a.txt", b"solid".to_vec());
        assert!(file.starts_with(b"sol") && file.starts_with(b""));
        assert!(!file.starts_with(b"solid part"));
        assert_eq!(file.head(100), b"solid");
        assert_eq!((file.name(), file.path(), file.size()), ("a.txt", None, 5));
    }

    #[test]
    fn a_file_on_the_disk_says_where_it_is() {
        let path = std::env::temp_dir().join(format!("gw-source-{}.txt", std::process::id()));
        assert!(SourceFile::at(&path).is_err());
        std::fs::write(&path, "on the disk").unwrap();
        let file = SourceFile::at(&path).unwrap();
        assert_eq!(file.path(), Some(&*path));
        assert_eq!(*file.bytes().unwrap(), b"on the disk");
        std::fs::remove_file(&path).unwrap();
    }
}
