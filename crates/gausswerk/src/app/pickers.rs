//! The app's file dialogs for plugins: folders and files to read
//! ([`gw_plugin_api::Request::OpenFiles`] and its kin), and where to save one.
//!
//! On the web a dialog is an `<input type="file">` of the app's own, as rfd
//! has none for folders there. It hands over files the browser reads when
//! asked, which are JavaScript objects of the page's thread, while plugins
//! read in jobs on other threads. So the page makes each file a URL, a string
//! any thread can hold, and a worker asks the browser for a range of it at a
//! time, waiting for the answer (which only a worker may do).

#[cfg(target_arch = "wasm32")]
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_plugin_api::{Answer, Asker, PickedFiles, RequestId};

use super::GausswerkApp;

/// The native dialogs, which tests replace with their answers.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Pickers {
    /// A folder ([`gw_plugin_api::ToolAction::RunFolderJob`],
    /// [`gw_plugin_api::Request::OpenFolder`]), with a title saying what for.
    pub folder: Box<FolderPicker>,
    /// Files ([`gw_plugin_api::Request::OpenFiles`]).
    pub files: Box<FilesPicker>,
    /// Where to save a file ([`gw_plugin_api::Request::SaveFile`]): with
    /// the name suggested, and the files listed (description, extension).
    pub save: Box<SavePicker>,
}

#[cfg(not(target_arch = "wasm32"))]
type FolderPicker = dyn FnMut(&str) -> Option<std::path::PathBuf>;
#[cfg(not(target_arch = "wasm32"))]
type FilesPicker = dyn FnMut(&FileFilter) -> Vec<std::path::PathBuf>;
#[cfg(not(target_arch = "wasm32"))]
type SavePicker = dyn FnMut(&str, (&str, &str)) -> Option<std::path::PathBuf>;

/// What the browser's dialogs came to, once the user is done with them. (The
/// web downloads files instead of saving them: `Loader::download_file`.)
#[cfg(target_arch = "wasm32")]
pub(super) struct Pickers {
    done: (Sender<Pick>, Receiver<Pick>),
}

#[cfg(target_arch = "wasm32")]
type Pick = (Asker, RequestId, Option<PickedFiles>);

/// The files an open dialog offers.
pub(super) struct FileFilter {
    /// What they are.
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "a browser names them itself")
    )]
    pub description: String,
    /// Without their dots; none for every file.
    pub extensions: Vec<String>,
    /// More than one can be picked.
    pub several: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for Pickers {
    fn default() -> Self {
        Self {
            folder: Box::new(|title| rfd::FileDialog::new().set_title(title).pick_folder()),
            files: Box::new(pick_files),
            save: Box::new(|name, (description, extension)| {
                rfd::FileDialog::new()
                    .set_file_name(name)
                    .add_filter(description, &[extension])
                    .save_file()
            }),
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl Default for Pickers {
    fn default() -> Self {
        Self { done: channel() }
    }
}

/// The native open dialog.
#[cfg(not(target_arch = "wasm32"))]
fn pick_files(filter: &FileFilter) -> Vec<std::path::PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if !filter.extensions.is_empty() {
        dialog = dialog.add_filter(&filter.description, &filter.extensions);
    }
    match filter.several {
        true => dialog.pick_files().unwrap_or_default(),
        false => dialog.pick_file().into_iter().collect(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl GausswerkApp {
    /// Asks the user for files to read ([`gw_plugin_api::Request::OpenFiles`]).
    pub(super) fn open_files(
        &mut self,
        _: &egui::Context,
        (asker, id): (Asker, RequestId),
        filter: &FileFilter,
    ) {
        let paths = (self.pickers.files)(filter);
        let picked = (!paths.is_empty()).then(|| PickedFiles::of_files(paths));
        self.answer(asker, id, Answer::Picked(picked));
    }

    /// Asks the user for a folder to read
    /// ([`gw_plugin_api::Request::OpenFolder`]).
    pub(super) fn open_folder(
        &mut self,
        _: &egui::Context,
        (asker, id): (Asker, RequestId),
        title: &str,
    ) {
        let picked = (self.pickers.folder)(title).and_then(|path| {
            PickedFiles::of_folder(&path)
                .inspect_err(|why| {
                    let message = format!("Couldn't open {}: {why}", path.display());
                    self.notify(super::toasts::Notice::Error, message);
                })
                .ok()
        });
        self.answer(asker, id, Answer::Picked(picked));
    }
}

#[cfg(target_arch = "wasm32")]
impl GausswerkApp {
    /// Asks the user for files to read ([`gw_plugin_api::Request::OpenFiles`]).
    pub(super) fn open_files(
        &mut self,
        ctx: &egui::Context,
        asked: (Asker, RequestId),
        filter: &FileFilter,
    ) {
        self.show_dialog(ctx, asked, &web::Dialog::Files(filter));
    }

    /// Asks the user for a folder to read
    /// ([`gw_plugin_api::Request::OpenFolder`]); the browser titles the dialog.
    pub(super) fn open_folder(&mut self, ctx: &egui::Context, asked: (Asker, RequestId), _: &str) {
        self.show_dialog(ctx, asked, &web::Dialog::Folder);
    }

    fn show_dialog(
        &mut self,
        ctx: &egui::Context,
        (asker, id): (Asker, RequestId),
        dialog: &web::Dialog<'_>,
    ) {
        let (tx, ctx) = (self.pickers.done.0.clone(), ctx.clone());
        let shown = web::show(dialog, move |picked| {
            // The app has gone if this fails.
            let _ = tx.send((asker, id, picked));
            ctx.request_repaint();
        });
        if let Err(why) = shown {
            self.notify(super::toasts::Notice::Error, why);
            self.answer(asker, id, Answer::Picked(None));
        }
    }

    /// Answers the plugins whose dialogs the user is done with.
    pub(super) fn answer_picks(&mut self) {
        while let Ok((asker, id, picked)) = self.pickers.done.1.try_recv() {
            self.answer(asker, id, Answer::Picked(picked));
        }
    }
}

/// Lists `folder` in `paths`, which are in order: its files' names if
/// `files`, else its folders'.
#[cfg(any(target_arch = "wasm32", test))]
fn list<'a>(
    paths: impl Iterator<Item = &'a str>,
    folder: &str,
    files: bool,
) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    let mut found = folder.is_empty();
    for path in paths {
        let under = match folder {
            "" => Some(path),
            _ => (path.strip_prefix(folder)).and_then(|rest| rest.strip_prefix('/')),
        };
        let Some(under) = under else { continue };
        found = true;
        match under.split_once('/') {
            None if files => names.push(under.to_owned()),
            Some((name, _)) if !files && names.last().is_none_or(|last| last != name) => {
                names.push(name.to_owned());
            }
            _ => {}
        }
    }
    found.then_some(names).ok_or_else(|| "not found".into())
}

#[cfg(target_arch = "wasm32")]
mod web {
    use std::collections::BTreeMap;
    use std::io::{Error, Read, Seek, SeekFrom};
    use std::sync::Arc;

    use eframe::wasm_bindgen::{JsCast as _, JsValue};
    use gw_plugin_api::{FileSource, PickedFiles, ReadSeek};
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{HtmlInputElement, Url, XmlHttpRequest, XmlHttpRequestResponseType};

    use super::FileFilter;

    pub(super) enum Dialog<'a> {
        Files(&'a FileFilter),
        Folder,
    }

    /// Shows `dialog`, then calls `done` with what was picked (`None` if
    /// it was cancelled). Fails if the browser wouldn't show it.
    pub(super) fn show(
        dialog: &Dialog<'_>,
        done: impl FnOnce(Option<PickedFiles>) + 'static,
    ) -> Result<(), String> {
        let failed = |e: JsValue| format!("Couldn't show the file dialog: {e:?}");
        let window = web_sys::window().ok_or("no window")?;
        // Without a click or key just before, the browser ignores the request
        // and says nothing, so its answer would never come.
        if !window.navigator().user_activation().is_active() {
            return Err(
                "The browser only shows a file dialog right after a click: try again.".into(),
            );
        }
        let document = window.document().ok_or("no document")?;
        let input: HtmlInputElement = (document.create_element("input").map_err(failed)?)
            .dyn_into()
            .map_err(|_| "not an input".to_owned())?;
        input.set_type("file");
        input.set_hidden(true);
        match dialog {
            Dialog::Folder => input.set_webkitdirectory(true),
            Dialog::Files(filter) => {
                input.set_multiple(filter.several);
                let accept: Vec<_> = filter.extensions.iter().map(|e| format!(".{e}")).collect();
                input.set_accept(&accept.join(","));
            }
        }
        // In the page while the dialog shows: Safari may drop one that isn't.
        let body = document.body().ok_or("no body")?;
        body.append_child(&input).map_err(failed)?;
        // The promise's `resolve` hears both events, whichever comes.
        let mut listening = Ok(());
        let ended = js_sys::Promise::new(&mut |resolve, _| {
            listening = ["change", "cancel"]
                .into_iter()
                .try_for_each(|event| input.add_event_listener_with_callback(event, &resolve));
        });
        listening.map_err(failed)?;
        input.click();
        spawn_local(async move {
            let event = JsFuture::from(ended).await.ok();
            let changed = event.is_some_and(|event| {
                (event.dyn_into::<web_sys::Event>()).is_ok_and(|event| event.type_() == "change")
            });
            input.remove();
            done(changed.then(|| picked(&input)));
        });
        Ok(())
    }

    /// The files `input` holds.
    fn picked(input: &HtmlInputElement) -> PickedFiles {
        let mut name = None;
        let mut files = BTreeMap::new();
        let list = input.files();
        for file in (0..).map_while(|i| list.as_ref()?.get(i)) {
            // From a folder: its path from the folder's own name on.
            let path = js_sys::Reflect::get(&file, &"webkitRelativePath".into());
            let path = path.ok().and_then(|p| p.as_string()).unwrap_or_default();
            let (top, path) = match path.split_once('/') {
                Some((folder, path)) => (folder.to_owned(), path.to_owned()),
                None => (file.name(), file.name()),
            };
            name.get_or_insert(top);
            match Url::create_object_url_with_blob(&file) {
                Ok(url) => {
                    let size = file.size() as u64;
                    files.insert(path, Entry { url, size });
                }
                Err(e) => log::error!("{path}: {e:?}"),
            }
        }
        PickedFiles::new(name.unwrap_or_default(), Source(Arc::new(Files(files))))
    }

    struct Entry {
        url: String,
        size: u64,
    }

    /// The picked files by path. Their URLs hold them until revoked.
    struct Files(BTreeMap<String, Entry>);

    impl Drop for Files {
        fn drop(&mut self) {
            let files = std::mem::take(&mut self.0);
            // Only the page that made them can.
            gw_threads::on_page(move || {
                for file in files.values() {
                    let _ = Url::revoke_object_url(&file.url);
                }
            });
        }
    }

    /// The files, which those opened hold on to as well.
    struct Source(Arc<Files>);

    impl Source {
        fn list(&self, folder: &str, files: bool) -> Result<Vec<String>, String> {
            super::list(self.0.0.keys().map(String::as_str), folder, files)
        }
    }

    impl FileSource for Source {
        fn files(&self, folder: &str) -> Result<Vec<String>, String> {
            self.list(folder, true)
        }

        fn folders(&self, folder: &str) -> Result<Vec<String>, String> {
            self.list(folder, false)
        }

        fn open(&self, path: &str) -> Result<(Box<dyn ReadSeek>, u64), String> {
            if gw_threads::is_page() {
                return Err("read it in a job, as the page can't wait for it".into());
            }
            let file = self.0.0.get(path).ok_or("not found")?;
            let reader = Reader {
                url: file.url.clone(),
                size: file.size,
                at: 0,
                _files: Arc::clone(&self.0),
            };
            Ok((Box::new(reader), file.size))
        }
    }

    struct Reader {
        url: String,
        size: u64,
        at: u64,
        _files: Arc<Files>,
    }

    impl Read for Reader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let end = self.size.min(self.at.saturating_add(buf.len() as u64));
            if end <= self.at {
                return Ok(0);
            }
            let bytes = range(&self.url, self.at, end).map_err(|e| {
                log::error!("a picked file: {e:?}");
                Error::other("it couldn't be read (it may have changed since it was picked)")
            })?;
            let read = buf.len().min(bytes.length() as usize);
            bytes.subarray(0, read as u32).copy_to(&mut buf[..read]);
            self.at += read as u64;
            Ok(read)
        }
    }

    impl Seek for Reader {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            let at = match to {
                SeekFrom::Start(at) => Some(at),
                SeekFrom::End(by) => self.size.checked_add_signed(by),
                SeekFrom::Current(by) => self.at.checked_add_signed(by),
            };
            self.at = at.ok_or_else(|| Error::other("a seek to before the file's start"))?;
            Ok(self.at)
        }
    }

    /// Bytes `start..end` of the file at `url`, waited for. (Asking for the
    /// file as a `Blob` to slice makes Chrome copy all of it first.)
    fn range(url: &str, start: u64, end: u64) -> Result<js_sys::Uint8Array, JsValue> {
        let request = XmlHttpRequest::new()?;
        request.open_with_async("GET", url, false)?;
        request.set_response_type(XmlHttpRequestResponseType::Arraybuffer);
        request.set_request_header("Range", &format!("bytes={start}-{}", end - 1))?;
        request.send()?;
        match request.status()? {
            206 => Ok(js_sys::Uint8Array::new(&request.response()?)),
            status => Err(format!("status {status}").into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::list;

    #[test]
    fn a_folder_is_listed_from_its_files_paths() {
        let paths = [
            "images/a.jpg",
            "images/left/0001.jpg",
            "images/left/deep/x.png",
            "images/right/0001.jpg",
            "imagesets.txt",
            "sparse/0/cameras.txt",
        ];
        let ls = |folder, files| list(paths.into_iter(), folder, files);
        assert_eq!(ls("", true).unwrap(), ["imagesets.txt"]);
        assert_eq!(ls("", false).unwrap(), ["images", "sparse"]);
        assert_eq!(ls("images", true).unwrap(), ["a.jpg"]);
        assert_eq!(ls("images", false).unwrap(), ["left", "right"]);
        assert_eq!(ls("images/left", false).unwrap(), ["deep"]);
        assert_eq!(ls("images/left/deep", true).unwrap(), ["x.png"]);
        assert!(ls("sparse", true).unwrap().is_empty());
        assert!(ls("image", true).is_err());
    }
}
