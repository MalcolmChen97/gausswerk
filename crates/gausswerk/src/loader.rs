//! Background file loading and saving. Natively, files are parsed and written
//! on worker threads; on the web, file access is async. Either way, results
//! come back through a channel that the app polls each frame.
//!
//! Some files refer to others (an OBJ to its materials and textures, a glTF
//! to its buffers). Natively those are read from next to the file; on the
//! web they must be picked or dropped together with it.

use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_core::SplatCloud;
use gw_core::environment::HdrImage;
use gw_core::mesh::MeshScene;
use gw_io::Format;

/// What to do with a loaded file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadMode {
    /// Replace the scene.
    Open,
    /// Add as a new layer.
    Import,
    /// Use as the environment map (lighting and background).
    Environment,
}

/// What a loaded file holds.
pub enum Content {
    Splats {
        cloud: SplatCloud,
        /// The file says it was trained with anti-aliasing (Mip-Splatting).
        antialiased: bool,
    },
    Mesh(MeshScene),
    Environment(HdrImage),
}

pub struct Loaded {
    pub name: String,
    pub content: Content,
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

/// Image formats that can be environment maps (besides the HDR ones).
const PANORAMA_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

/// Whether `name` is a file to load by itself, rather than one that another
/// file refers to (like an OBJ's `.mtl` or a texture).
fn is_primary(name: &str) -> bool {
    let ext = extension(name);
    gw_io::ALL_EXTENSIONS.contains(&ext.as_str())
        || gw_io::mesh::ENVIRONMENT_EXTENSIONS.contains(&ext.as_str())
}

/// The last component of a path (`/` or `\` separated).
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn parse(name: String, bytes: &[u8], mode: LoadMode, resolve: gw_io::Resolver) -> JobResult {
    let content = if mode == LoadMode::Environment || gw_io::is_environment(&name) {
        gw_io::read_environment(&name, bytes).map(Content::Environment)
    } else {
        gw_io::read_file(&name, bytes, resolve).map(|c| match c {
            gw_io::Content::Splats(imported) => Content::Splats {
                cloud: imported.cloud,
                antialiased: imported.antialiased,
            },
            gw_io::Content::Mesh(scene) => Content::Mesh(scene),
        })
    };
    // Environment maps don't replace or add to the scene.
    let mode = match content {
        Ok(Content::Environment(_)) => LoadMode::Environment,
        _ => mode,
    };
    JobResult::Loaded(
        content
            .map(|content| Loaded {
                name: name.clone(),
                content,
                mode,
            })
            .map_err(|e| format!("{name}: {e}")),
    )
}

/// Parses every primary file among `files` (name, bytes), resolving the
/// files they refer to among the others by name.
#[cfg(target_arch = "wasm32")]
fn parse_batch(files: &[(String, Vec<u8>)], mode: LoadMode) -> Vec<JobResult> {
    let resolve = |path: &str| {
        let wanted = base_name(path);
        files
            .iter()
            .find(|(name, _)| base_name(name).eq_ignore_ascii_case(wanted))
            .map(|(_, bytes)| bytes.clone())
    };
    files
        .iter()
        .filter(|(name, _)| is_primary(name) || mode == LoadMode::Environment)
        .map(|(name, bytes)| parse(name.clone(), bytes, mode, &resolve))
        .collect()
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

    /// Reports `message` as a failed load.
    fn fail(&mut self, message: String) {
        self.pending += 1;
        let _ = self.tx.send(JobResult::Loaded(Err(message)));
    }

    fn filter(mode: LoadMode) -> (&'static str, Vec<&'static str>) {
        match mode {
            LoadMode::Environment => {
                let mut exts = gw_io::mesh::ENVIRONMENT_EXTENSIONS.to_vec();
                exts.extend(PANORAMA_EXTENSIONS);
                ("Environment maps", exts)
            }
            _ => ("Splats and meshes", gw_io::ALL_EXTENSIONS.to_vec()),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let (label, extensions) = Self::filter(mode);
        // The native dialog is modal anyway, so blocking the UI thread here is fine.
        let path = rfd::FileDialog::new()
            .add_filter(label, &extensions)
            .pick_file();
        if let Some(path) = path {
            self.load_path(ctx, path, mode);
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let (label, mut extensions) = Self::filter(mode);
        // Files that the chosen ones refer to can be picked along with them.
        if mode != LoadMode::Environment {
            extensions.extend(["mtl", "bin", "png", "jpg", "jpeg"]);
        }
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let dialog = rfd::AsyncFileDialog::new().add_filter(label, &extensions);
        // `async move` takes ownership of `tx` and `ctx` so the future can
        // outlive this function call.
        wasm_bindgen_futures::spawn_local(async move {
            let Some(picked) = dialog.pick_files().await else {
                // Cancelled; report nothing but still balance `pending`.
                let _ = tx.send(JobResult::Loaded(Err(String::new())));
                ctx.request_repaint();
                return;
            };
            let mut files = Vec::new();
            for file in picked {
                files.push((file.file_name(), file.read().await));
            }
            let _ = tx.send(Self::batch_result(parse_batch(&files, mode)));
            ctx.request_repaint();
        });
    }

    /// Several results as one job: the first one is sent, plus extra jobs
    /// for the rest (counted by the caller's single `pending`).
    #[cfg(target_arch = "wasm32")]
    fn batch_result(mut results: Vec<JobResult>) -> JobResult {
        if results.is_empty() {
            return JobResult::Loaded(Err("No splat, mesh or environment file among those".into()));
        }
        // Only one result fits the job counted for the dialog; the others
        // are rare (several scenes picked at once) and reported as one.
        let first = results.remove(0);
        if !results.is_empty() {
            log::warn!(
                "{} more files picked; only the first is loaded",
                results.len()
            );
        }
        first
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
            let dir = path
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            // Referenced files: by their relative path, or else by name next
            // to the file (exporters often write absolute paths of the
            // machine they ran on).
            let resolve = |rel: &str| {
                std::fs::read(dir.join(rel))
                    .or_else(|_| std::fs::read(dir.join(base_name(rel))))
                    .ok()
            };
            let result = match std::fs::read(&path) {
                Ok(bytes) => parse(name, &bytes, mode, &resolve),
                Err(e) => JobResult::Loaded(Err(format!("{name}: {e}"))),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// Starts loading any files dropped onto the window. Files that others
    /// refer to (materials, textures) are found by those, not loaded alone.
    pub fn handle_dropped_files(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if dropped.is_empty() {
            return;
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut any = false;
            for file in dropped {
                let path = file.path().to_owned();
                if is_primary(&path.to_string_lossy()) {
                    any = true;
                    self.load_path(ctx, path, mode);
                }
            }
            if !any {
                self.fail("No splat, mesh or environment file among the dropped files".into());
            }
        }

        #[cfg(target_arch = "wasm32")]
        {
            let name = |f: &egui::DroppedFileHandle| f.path().display().to_string();
            let primaries = dropped.iter().filter(|f| is_primary(&name(f))).count();
            if primaries == 0 {
                self.fail("No splat, mesh or environment file among the dropped files".into());
                return;
            }
            self.pending += primaries;
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let mut files = Vec::new();
                for file in dropped {
                    let name = name(&file);
                    match file.bytes_async().await {
                        Ok(bytes) => files.push((name, bytes)),
                        Err(e) => log::warn!("{name}: {e}"),
                    }
                }
                let mut results = parse_batch(&files, mode);
                // Balance `pending` if some file had no data.
                results.resize_with(primaries, || JobResult::Loaded(Err(String::new())));
                for result in results {
                    let _ = tx.send(result);
                }
                ctx.request_repaint();
            });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_files_and_names() {
        assert!(is_primary("a/scene.PLY") && is_primary("sky.hdr") && is_primary("m.glb"));
        assert!(!is_primary("m.mtl") && !is_primary("tex.png"));
        assert_eq!(base_name("C:\\models\\tex\\wood.png"), "wood.png");
        assert_eq!(base_name("tex/wood.png"), "wood.png");
    }
}
