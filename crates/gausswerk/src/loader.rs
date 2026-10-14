//! Background file loading and saving. Natively, files are parsed and written
//! on worker threads; on the web, file access is async. Either way, results
//! come back through a channel that the app polls each frame.

use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_core::SplatCloud;
use gw_io::Format;

/// What to do with a loaded file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadMode {
    /// Replace the scene.
    Open,
    /// Add as a new layer.
    Import,
}

pub struct Loaded {
    pub name: String,
    pub cloud: SplatCloud,
    pub antialiased: bool,
    pub mode: LoadMode,
}

/// Outcome of a background job. `Err` holds a message for the user; an empty
/// one means the user cancelled.
pub enum JobResult {
    Loaded(Result<Loaded, String>),
    Saved(Result<String, String>),
}

pub struct Loader {
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    pending: usize,
}

impl Default for Loader {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, pending: 0 }
    }
}

const EXTENSIONS: [&str; 3] = ["ply", "spz", "splat"];

fn parse(name: String, bytes: &[u8], mode: LoadMode) -> JobResult {
    JobResult::Loaded(
        gw_io::read_any(&name, bytes)
            .map(|imported| Loaded {
                name: name.clone(),
                cloud: imported.cloud,
                antialiased: imported.antialiased,
                mode,
            })
            .map_err(|e| format!("{name}: {e}")),
    )
}

/// The whole file in memory (on the web it's handed to the browser at once).
#[cfg(target_arch = "wasm32")]
fn encode(format: Format, cloud: &SplatCloud, antialiased: bool) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    gw_io::write(format, cloud, antialiased, &mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

impl Loader {
    pub fn is_busy(&self) -> bool {
        self.pending > 0
    }

    /// Returns a finished job, if any.
    pub fn poll(&mut self) -> Option<JobResult> {
        let result = self.rx.try_recv().ok()?;
        self.pending -= 1;
        Some(result)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        // The native dialog is modal anyway, so blocking the UI thread here is fine.
        let path = rfd::FileDialog::new()
            .add_filter("Gaussian splats", &EXTENSIONS)
            .pick_file();
        if let Some(path) = path {
            self.load_path(ctx, path, mode);
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let dialog = rfd::AsyncFileDialog::new().add_filter("Gaussian splats", &EXTENSIONS);
        // `async move` takes ownership of `tx` and `ctx` so the future can
        // outlive this function call.
        wasm_bindgen_futures::spawn_local(async move {
            let Some(file) = dialog.pick_file().await else {
                // Cancelled; report nothing but still balance `pending`.
                let _ = tx.send(JobResult::Loaded(Err(String::new())));
                ctx.request_repaint();
                return;
            };
            let bytes = file.read().await;
            let _ = tx.send(parse(file.file_name(), &bytes, mode));
            ctx.request_repaint();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_path(&mut self, ctx: &egui::Context, path: std::path::PathBuf, mode: LoadMode) {
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let result = match std::fs::read(&path) {
                Ok(bytes) => parse(name, &bytes, mode),
                Err(e) => JobResult::Loaded(Err(format!("{name}: {e}"))),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// Starts loading any files dropped onto the window.
    pub fn handle_dropped_files(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        for file in dropped {
            #[cfg(not(target_arch = "wasm32"))]
            self.load_path(ctx, file.path().to_owned(), mode);

            #[cfg(target_arch = "wasm32")]
            {
                self.pending += 1;
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let name = file.path().display().to_string();
                    let result = match file.bytes_async().await {
                        Ok(bytes) => parse(name, &bytes, mode),
                        Err(e) => JobResult::Loaded(Err(format!("{name}: {e}"))),
                    };
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Asks where to save, then writes `cloud` in the format matching the
    /// chosen extension (natively on a worker thread).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn save_dialog(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        cloud: SplatCloud,
        antialiased: bool,
    ) {
        let mut dialog = rfd::FileDialog::new().set_file_name(suggested_name);
        for format in Format::ALL {
            dialog = dialog.add_filter(format.description(), &[format.extension()]);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let name = path.display().to_string();
        let Some(format) = Format::from_name(&name) else {
            let _ = self.tx.send(JobResult::Saved(Err(format!(
                "{name}: unknown extension (use .ply, .spz or .splat)"
            ))));
            self.pending += 1;
            return;
        };
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = std::fs::File::create(&path)
                .map_err(|e| e.to_string())
                .and_then(|file| {
                    let mut out = std::io::BufWriter::new(file);
                    gw_io::write(format, &cloud, antialiased, &mut out).map_err(|e| e.to_string())
                })
                .map(|()| name.clone())
                .map_err(|e| format!("{name}: {e}"));
            let _ = tx.send(JobResult::Saved(result));
            ctx.request_repaint();
        });
    }

    /// On the web, "saving" downloads the file under `name`; its extension
    /// picks the format.
    #[cfg(target_arch = "wasm32")]
    pub fn save_dialog(
        &mut self,
        _ctx: &egui::Context,
        name: &str,
        cloud: SplatCloud,
        antialiased: bool,
    ) {
        self.pending += 1;
        let format = Format::from_name(name).unwrap_or(Format::Ply);
        let result = encode(format, &cloud, antialiased)
            .and_then(|bytes| download(name, &bytes))
            .map(|()| name.to_owned());
        let _ = self.tx.send(JobResult::Saved(result));
    }
}

/// Makes the browser download `bytes` as a file called `name`.
#[cfg(target_arch = "wasm32")]
fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    use eframe::wasm_bindgen::JsCast as _;
    let err = |e: eframe::wasm_bindgen::JsValue| format!("download failed: {e:?}");
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array);
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(err)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(err)?;
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let link: web_sys::HtmlAnchorElement = document
        .create_element("a")
        .map_err(err)?
        .dyn_into()
        .map_err(|_| "not an anchor".to_owned())?;
    link.set_href(&url);
    link.set_download(name);
    link.click();
    web_sys::Url::revoke_object_url(&url).map_err(err)?;
    Ok(())
}
