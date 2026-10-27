//! Background file loading and saving. Natively, files are parsed and written
//! on worker threads; on the web, file access is async. Either way, results
//! come back through a channel that the app polls each frame.
//!
//! Some files refer to others (an OBJ to its materials and textures, a glTF
//! to its buffers). Natively those are read from next to the file; on the
//! web they must be picked or dropped together with it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use gw_core::SplatCloud;
use gw_core::environment::HdrImage;
use gw_core::mesh::MeshScene;
use gw_io::project::{Project, ProjectSave};
use gw_plugin_api::{MeshFormat, Reader, Registry, SplatFormat};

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
    Project(Box<Project>),
}

pub struct Loaded {
    pub name: String,
    /// Where the file is, natively (projects are saved back there).
    pub path: Option<std::path::PathBuf>,
    pub content: Content,
    pub mode: LoadMode,
}

/// Outcome of a background job. `Err` holds a message for the user; an empty
/// one means the user cancelled.
pub enum JobResult {
    // Boxed: a `Loaded` is big, and results wait in a channel.
    Loaded(Result<Box<Loaded>, String>),
    Saved(Result<String, String>),
    /// A project was saved (natively, the full path).
    ProjectSaved(Result<String, String>),
}

/// The file formats the plugins registered, shared with the threads that
/// read and write files. Clones share them.
#[derive(Clone)]
pub struct Formats {
    pub splats: Arc<[Arc<dyn SplatFormat>]>,
    pub meshes: Arc<[Arc<dyn MeshFormat>]>,
}

impl Formats {
    pub fn of(registry: &Registry) -> Self {
        Self {
            splats: registry.formats().into(),
            meshes: registry.mesh_formats().into(),
        }
    }
}

pub struct Loader {
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    pending: usize,
    formats: Formats,
}

/// Image formats that can be environment maps (besides the HDR ones).
const PANORAMA_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

/// Every extension that opens as a scene or a layer: projects, and the
/// readable splat and mesh formats'.
fn scene_extensions(formats: &Formats) -> Vec<&str> {
    let mut exts = vec![gw_io::project::EXTENSION];
    let splats = formats.splats.iter().filter(|f| f.can_read());
    let splats = splats.flat_map(|f| f.extensions().iter().copied());
    let meshes = formats.meshes.iter().filter(|f| f.can_read());
    let meshes = meshes.flat_map(|f| f.extensions().iter().copied());
    for ext in splats.chain(meshes) {
        if !exts.contains(&ext) {
            exts.push(ext);
        }
    }
    exts
}

/// Whether `name` is a file to load by itself, rather than one that another
/// file refers to (like an OBJ's `.mtl` or a texture).
fn is_primary(name: &str, formats: &Formats) -> bool {
    let ext = extension(name);
    scene_extensions(formats).contains(&ext.as_str())
        || gw_io::mesh::ENVIRONMENT_EXTENSIONS.contains(&ext.as_str())
}

/// Reads splats or a mesh with the format that recognizes the file (see
/// [`gw_plugin_api::reader_for`]).
fn read_with_formats(
    name: &str,
    bytes: &[u8],
    resolve: gw_io::Resolver,
    formats: &Formats,
) -> Result<Content, String> {
    match gw_plugin_api::reader_for(&formats.splats, &formats.meshes, name, bytes) {
        Some(Reader::Splats(format)) => {
            let file = format.read(bytes)?;
            Ok(Content::Splats {
                cloud: file.cloud,
                antialiased: file.antialiased,
            })
        }
        Some(Reader::Mesh(format)) => format.read(bytes, resolve).map(Content::Mesh),
        None => {
            let supported: Vec<String> = scene_extensions(formats)
                .iter()
                .map(|e| format!(".{e}"))
                .collect();
            Err(format!(
                "unknown file type (supported: {})",
                supported.join(", ")
            ))
        }
    }
}

/// The last component of a path (`/` or `\` separated).
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn parse(
    name: String,
    bytes: &[u8],
    mode: LoadMode,
    resolve: gw_io::Resolver,
    formats: &Formats,
) -> JobResult {
    let content = if mode == LoadMode::Environment || gw_io::is_environment(&name) {
        gw_io::read_environment(&name, bytes)
            .map(Content::Environment)
            .map_err(|e| e.to_string())
    } else if extension(&name) == gw_io::project::EXTENSION || gw_io::project::is_project(bytes) {
        gw_io::project::read_project(bytes)
            .map(|project| Content::Project(Box::new(project)))
            .map_err(|e| e.to_string())
    } else {
        read_with_formats(&name, bytes, resolve, formats)
    };
    // Environment maps don't replace or add to the scene.
    let mode = match content {
        Ok(Content::Environment(_)) => LoadMode::Environment,
        _ => mode,
    };
    JobResult::Loaded(
        content
            .map(|content| {
                Box::new(Loaded {
                    name: name.clone(),
                    path: None,
                    content,
                    mode,
                })
            })
            .map_err(|e| format!("{name}: {e}")),
    )
}

/// Parses every primary file among `files` (name, bytes), resolving the
/// files they refer to among the others by name.
#[cfg(target_arch = "wasm32")]
fn parse_batch(files: &[(String, Vec<u8>)], mode: LoadMode, formats: &Formats) -> Vec<JobResult> {
    let resolve = |path: &str| {
        let wanted = base_name(path);
        files
            .iter()
            .find(|(name, _)| base_name(name).eq_ignore_ascii_case(wanted))
            .map(|(_, bytes)| bytes.clone())
    };
    files
        .iter()
        .filter(|(name, _)| is_primary(name, formats) || mode == LoadMode::Environment)
        .map(|(name, bytes)| parse(name.clone(), bytes, mode, &resolve, formats))
        .collect()
}

impl Loader {
    pub fn new(formats: Formats) -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            pending: 0,
            formats,
        }
    }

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

    fn filter(&self, mode: LoadMode) -> (&'static str, Vec<&str>) {
        match mode {
            LoadMode::Environment => {
                let mut exts = gw_io::mesh::ENVIRONMENT_EXTENSIONS.to_vec();
                exts.extend(PANORAMA_EXTENSIONS);
                ("Environment maps", exts)
            }
            _ => ("Splats and meshes", scene_extensions(&self.formats)),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let (label, extensions) = self.filter(mode);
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
        let (label, mut extensions) = self.filter(mode);
        // Files that the chosen ones refer to can be picked along with them.
        if mode != LoadMode::Environment {
            extensions.extend(["mtl", "bin", "png", "jpg", "jpeg"]);
        }
        // Made before `pending` changes: `extensions` borrows `self`.
        let dialog = rfd::AsyncFileDialog::new().add_filter(label, &extensions);
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let formats = self.formats.clone();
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
            let _ = tx.send(Self::batch_result(parse_batch(&files, mode, &formats)));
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
        let formats = self.formats.clone();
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
                Ok(bytes) => match parse(name, &bytes, mode, &resolve, &formats) {
                    JobResult::Loaded(Ok(mut loaded)) => {
                        loaded.path = Some(path.clone());
                        JobResult::Loaded(Ok(loaded))
                    }
                    result => result,
                },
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
                if is_primary(&path.to_string_lossy(), &self.formats) {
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
            let primaries = dropped
                .iter()
                .filter(|f| is_primary(&name(f), &self.formats))
                .count();
            if primaries == 0 {
                self.fail("No splat, mesh or environment file among the dropped files".into());
                return;
            }
            self.pending += primaries;
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            let formats = self.formats.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let mut files = Vec::new();
                for file in dropped {
                    let name = name(&file);
                    match file.bytes_async().await {
                        Ok(bytes) => files.push((name, bytes)),
                        Err(e) => log::warn!("{name}: {e}"),
                    }
                }
                let mut results = parse_batch(&files, mode, &formats);
                // Balance `pending` if some file had no data.
                results.resize_with(primaries, || JobResult::Loaded(Err(String::new())));
                for result in results {
                    let _ = tx.send(result);
                }
                ctx.request_repaint();
            });
        }
    }

    /// Asks where to save, then writes `cloud` as `format`.
    pub fn save_dialog(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        cloud: SplatCloud,
        antialiased: bool,
        format: Arc<dyn SplatFormat>,
    ) {
        let extension = format.extensions().first().copied().unwrap_or_default();
        let filters = [(format.name(), extension)];
        let write = {
            let format = Arc::clone(&format);
            move |_: &str, out: &mut dyn WriteSeek| format.write(&cloud, antialiased, out)
        };
        self.save_with(ctx, suggested_name, &filters, JobResult::Saved, write);
    }

    /// Asks where to save, then writes `scene` as `format`.
    pub fn save_mesh_dialog(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        format: Arc<dyn MeshFormat>,
        scene: MeshScene,
    ) {
        let extension = format.extensions().first().copied().unwrap_or("mesh");
        let filters = [(format.name(), extension)];
        let write = {
            let format = Arc::clone(&format);
            move |_: &str, out: &mut dyn WriteSeek| format.write(&scene, out)
        };
        self.save_with(ctx, suggested_name, &filters, JobResult::Saved, write);
    }

    /// Writes a project: natively to `path` if there is one, else where the
    /// user picks (on the web it's downloaded). Returns whether it's being
    /// saved (not if the user cancelled); a [`JobResult::ProjectSaved`]
    /// follows then.
    pub fn save_project(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        path: Option<std::path::PathBuf>,
        project: ProjectSave,
    ) -> bool {
        let filters = [("Gausswerk project", gw_io::project::EXTENSION)];
        let write =
            move |_: &str, out: &mut dyn WriteSeek| project.write(out).map_err(|e| e.to_string());
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = path {
            self.write_to(ctx, path, JobResult::ProjectSaved, write);
            return true;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = path;
        self.save_with(
            ctx,
            suggested_name,
            &filters,
            JobResult::ProjectSaved,
            write,
        )
    }

    /// Asks where to save (offering `filters`: description, extension), then
    /// calls `write` with the chosen name and the file, natively on a worker
    /// thread, and sends the outcome as `done(..)`. Returns whether it's
    /// being saved (not if the user cancelled).
    #[cfg(not(target_arch = "wasm32"))]
    fn save_with(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        filters: &[(&str, &str)],
        done: fn(Result<String, String>) -> JobResult,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) -> bool {
        let mut dialog = rfd::FileDialog::new().set_file_name(suggested_name);
        for (description, extension) in filters {
            dialog = dialog.add_filter(*description, &[*extension]);
        }
        let Some(path) = dialog.save_file() else {
            return false;
        };
        self.write_to(ctx, path, done, write);
        true
    }

    /// Calls `write` with `path`'s name and the file, on a worker thread, and
    /// sends the outcome as `done(..)`. `write` is dropped before that.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_to(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        done: fn(Result<String, String>) -> JobResult,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) {
        let name = path.display().to_string();
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = std::fs::File::create(&path)
                .map_err(|e| e.to_string())
                .and_then(|file| {
                    let mut out = std::io::BufWriter::new(file);
                    write(&name, &mut out)?;
                    std::io::Write::flush(&mut out).map_err(|e| e.to_string())
                })
                .map(|()| name.clone())
                .map_err(|e| format!("{name}: {e}"));
            let _ = tx.send(done(result));
            ctx.request_repaint();
        });
    }

    /// On the web, "saving" downloads the file under `name`.
    #[cfg(target_arch = "wasm32")]
    fn save_with(
        &mut self,
        _ctx: &egui::Context,
        name: &str,
        _filters: &[(&str, &str)],
        done: fn(Result<String, String>) -> JobResult,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) -> bool {
        self.pending += 1;
        let mut bytes = std::io::Cursor::new(Vec::new());
        let result = write(name, &mut bytes)
            .and_then(|()| download(name, bytes.get_ref()))
            .map(|()| name.to_owned())
            .map_err(|e| format!("{name}: {e}"));
        let _ = self.tx.send(done(result));
        true
    }
}

/// A file being written: writers like zip's need to seek back and forth.
pub trait WriteSeek: std::io::Write + std::io::Seek {}

impl<T: std::io::Write + std::io::Seek> WriteSeek for T {}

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
        let mut registry = gw_plugin_api::Registry::default();
        registry.register(gw_tools::BuiltIn);
        let formats = Formats::of(&registry);
        let primary = |name| is_primary(name, &formats);
        assert!(primary("a/scene.PLY") && primary("sky.hdr") && primary("m.glb"));
        assert!(primary("m.gltf") && primary("m.obj"));
        assert!(primary("x.spz") && primary("x.gwproj"));
        assert!(!primary("m.mtl") && !primary("tex.png"));
        assert_eq!(base_name("C:\\models\\tex\\wood.png"), "wood.png");
        assert_eq!(base_name("tex/wood.png"), "wood.png");
    }
}
