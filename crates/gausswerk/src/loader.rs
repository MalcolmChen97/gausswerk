//! Background file loading. Natively files are parsed on a worker thread; on the
//! web, file access is async, so results come back through the same channel.

use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_core::SplatCloud;

pub struct Loaded {
    pub name: String,
    pub cloud: SplatCloud,
}

/// `Err` holds a message for the user.
pub type LoadResult = Result<Loaded, String>;

pub struct Loader {
    tx: Sender<LoadResult>,
    rx: Receiver<LoadResult>,
    pending: usize,
}

impl Default for Loader {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, pending: 0 }
    }
}

fn parse(name: String, bytes: &[u8]) -> LoadResult {
    gw_io::read_splat_ply(bytes)
        .map(|cloud| Loaded {
            name: name.clone(),
            cloud,
        })
        .map_err(|e| format!("{name}: {e}"))
}

impl Loader {
    pub fn is_busy(&self) -> bool {
        self.pending > 0
    }

    /// Returns a finished load, if any.
    pub fn poll(&mut self) -> Option<LoadResult> {
        let result = self.rx.try_recv().ok()?;
        self.pending -= 1;
        Some(result)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_dialog(&mut self, ctx: &egui::Context) {
        // The native dialog is modal anyway, so blocking the UI thread here is fine.
        let path = rfd::FileDialog::new()
            .add_filter("Gaussian splat PLY", &["ply"])
            .pick_file();
        if let Some(path) = path {
            self.load_path(ctx, path);
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open_dialog(&mut self, ctx: &egui::Context) {
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let dialog = rfd::AsyncFileDialog::new().add_filter("Gaussian splat PLY", &["ply"]);
        // `async move` takes ownership of `tx` and `ctx` so the future can
        // outlive this function call.
        wasm_bindgen_futures::spawn_local(async move {
            let Some(file) = dialog.pick_file().await else {
                // Cancelled; report nothing but still balance `pending`.
                let _ = tx.send(Err(String::new()));
                ctx.request_repaint();
                return;
            };
            let bytes = file.read().await;
            let _ = tx.send(parse(file.file_name(), &bytes));
            ctx.request_repaint();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_path(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let result = match std::fs::read(&path) {
                Ok(bytes) => parse(name, &bytes),
                Err(e) => Err(format!("{name}: {e}")),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// Starts loading any files dropped onto the window.
    pub fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        for file in dropped {
            #[cfg(not(target_arch = "wasm32"))]
            self.load_path(ctx, file.path().to_owned());

            #[cfg(target_arch = "wasm32")]
            {
                self.pending += 1;
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let name = file.path().display().to_string();
                    let result = match file.bytes_async().await {
                        Ok(bytes) => parse(name, &bytes),
                        Err(e) => Err(format!("{name}: {e}")),
                    };
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
            }
        }
    }
}
