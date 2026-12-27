//! Files the user picks or drops in the browser, as any thread can read them.
//!
//! The browser hands over a JavaScript object of the page's thread, which only
//! that thread can use, while the app reads files on workers. So the page keeps
//! the files, and a worker asks it for a part of one at a time ([`Reader`]),
//! waiting for the answer (which only a worker may do). The page doesn't wait:
//! the browser reads the part and calls back.
//!
//! A worker can read by itself through a URL of the file, with a synchronous
//! `XMLHttpRequest` for a range, but Chrome takes several times as long.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{Error, Read, Seek, SeekFrom};
use std::sync::Arc;

use eframe::wasm_bindgen::JsValue;
use gw_plugin_api::{ReadSeek, SourceFile};
use wasm_bindgen_futures::{JsFuture, spawn_local};

thread_local! {
    /// On the page: the files something may read, by the number in their
    /// [`Kept`].
    static FILES: RefCell<BTreeMap<u32, web_sys::File>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// A file of the browser's. Clones are the same one.
#[derive(Clone)]
pub(crate) struct WebFile {
    kept: Arc<Kept>,
    pub size: u64,
}

/// The number of a file in [`FILES`], which lets it go with this.
struct Kept(u32);

impl Drop for Kept {
    fn drop(&mut self) {
        let number = self.0;
        gw_threads::on_page(move || {
            FILES.with_borrow_mut(|files| files.remove(&number));
        });
    }
}

impl WebFile {
    /// On the page's thread.
    pub(crate) fn new(file: web_sys::File) -> Self {
        let size = file.size() as u64;
        let number = NEXT.replace(NEXT.get() + 1);
        FILES.with_borrow_mut(|files| files.insert(number, file));
        Self {
            kept: Arc::new(Kept(number)),
            size,
        }
    }

    /// Opens it, on a worker.
    pub(crate) fn open(&self) -> std::io::Result<Box<dyn ReadSeek>> {
        if gw_threads::is_page() {
            return Err(Error::other(
                "read it in a job, as the page can't wait for it",
            ));
        }
        Ok(Box::new(Reader {
            file: self.clone(),
            at: 0,
        }))
    }

    /// The file called `name`, for a format to read.
    pub(crate) fn source(self, name: impl Into<String>) -> SourceFile {
        SourceFile::new(name, self.size, move || self.open())
    }

    /// Asks the page for bytes `start..end`, which the queue brings.
    fn ask(&self, start: u64, end: u64) -> gw_threads::Receiver<Result<Vec<u8>, String>> {
        let (answer, answered) = gw_threads::queue();
        let number = self.kept.0;
        gw_threads::on_page(move || {
            let file = FILES.with_borrow(|files| files.get(&number).cloned());
            spawn_local(async move {
                let part = match file {
                    Some(file) => part(&file, start, end).await.map_err(|e| format!("{e:?}")),
                    None => Err("it's gone".into()),
                };
                // Nobody listens once the worker has failed.
                let _ = answer.send(part);
            });
        });
        answered
    }
}

/// Bytes `start..end` of `file`.
async fn part(file: &web_sys::File, start: u64, end: u64) -> Result<Vec<u8>, JsValue> {
    let part = file.slice_with_f64_and_f64(start as f64, end as f64)?;
    let part = JsFuture::from(part.array_buffer()).await?;
    Ok(js_sys::Uint8Array::new(&part).to_vec())
}

struct Reader {
    file: WebFile,
    at: u64,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let end = (self.file.size).min(self.at.saturating_add(buf.len() as u64));
        if end <= self.at {
            return Ok(0);
        }
        let part = self.file.ask(self.at, end).recv();
        let part = part.unwrap_or_else(|| Err("no answer".into()));
        let part = part.map_err(|e| {
            log::error!("a picked file: {e}");
            Error::other("it couldn't be read (it may have changed since it was picked)")
        })?;
        let read = buf.len().min(part.len());
        buf[..read].copy_from_slice(&part[..read]);
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.file.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| Error::other("a seek to before the file's start"))?;
        Ok(self.at)
    }
}
