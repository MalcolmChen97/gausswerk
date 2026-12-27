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
use gw_core::environment::HdrImage;
use gw_core::mesh::{MeshFile, MeshScene};
use gw_core::{Base, SplatCloud};
pub(crate) use gw_plugin_api::FileFormats as Formats;
use gw_plugin_api::{
    FileFormat, MeshFormat, Message, ProjectFormat, Scene, SplatFormat, WriteSeek,
};
use gw_plugin_kit::files::{base_name, file_error};

/// What to do with a loaded file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadMode {
    /// Replace the scene.
    Open,
    /// Add as a new layer.
    Import,
    /// Use as the environment map (lighting and background).
    Environment,
    /// Run as a recipe on the scene.
    Recipe,
}

/// What a loaded file holds.
pub(crate) enum Content {
    Splats {
        cloud: SplatCloud,
        /// The file says it was trained with anti-aliasing (Mip-Splatting).
        antialiased: bool,
    },
    /// A mesh file's meshes, and any splats it places among them.
    Mesh(MeshFile),
    Environment(HdrImage),
    /// A recipe's text.
    Recipe(String),
    /// A whole scene, from a project format.
    Project {
        scene: Box<Scene>,
        /// It's a Gausswerk project (`.gwproj`), which Save Project writes
        /// back to.
        native: bool,
    },
}

pub(crate) struct Loaded {
    pub name: String,
    /// Where the file is, natively (projects are saved back there).
    pub path: Option<std::path::PathBuf>,
    pub content: Content,
    pub mode: LoadMode,
}

/// At most this many things left out of a file are listed in its warning.
const MAX_LEFT_OUT: usize = 100;

impl Loaded {
    /// The warning with what the format left out of the file, if anything:
    /// one thing in the headline, several in the details.
    pub(crate) fn take_left_out(&mut self) -> Option<Message> {
        let mut lines = match &mut self.content {
            Content::Mesh(file) => std::mem::take(&mut file.left_out),
            Content::Project { scene, .. } => std::mem::take(&mut scene.left_out),
            Content::Splats { .. } | Content::Environment(_) | Content::Recipe(_) => return None,
        };
        let name = &self.name;
        match lines.len() {
            0 => None,
            1 => Some(Message::new(format!("{name}: {}.", lines[0]))),
            n => {
                lines.truncate(MAX_LEFT_OUT);
                if n > MAX_LEFT_OUT {
                    lines.push(format!("and {} more", n - MAX_LEFT_OUT));
                }
                let headline = format!("{name}: {n} things were left out.");
                Some(Message::new(headline).with_details(lines.join("\n")))
            }
        }
    }
}

/// How a file's read or write ended. `Err` holds a message for the user; an
/// empty one means the user cancelled.
pub(crate) enum FileResult {
    // Boxed: a `Loaded` is big, and results wait in a channel.
    Loaded(Result<Box<Loaded>, Message>),
    Saved(Result<String, Message>),
    /// A project was saved (natively, the full path), of the document as it
    /// was then.
    ProjectSaved(Base, Result<String, Message>),
}

/// What a file being written holds, which says how its end is told.
#[derive(Clone, Copy)]
pub(crate) enum SaveOf {
    /// An export: the scene has other changes to save, still.
    Export,
    /// The project itself, of the document as it is now.
    Project(Base),
}

impl SaveOf {
    /// The end of the save, for [`Loader::poll`] to return.
    fn done(self, result: Result<String, Message>) -> FileResult {
        match self {
            Self::Export => FileResult::Saved(result),
            Self::Project(base) => FileResult::ProjectSaved(base, result),
        }
    }
}

/// A file being written: natively whole or not at all, to a temporary file
/// renamed over the target once it's complete (`gw_io::atomic`); on the web
/// to memory, then downloaded.
pub(crate) struct Saving {
    id: u64,
    /// The file's name, without its folder.
    pub name: String,
    #[cfg(not(target_arch = "wasm32"))]
    save: gw_io::atomic::AtomicSave,
}

impl Saving {
    /// Bytes written so far.
    pub(crate) fn written(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        return self.save.written();
        #[cfg(target_arch = "wasm32")]
        0
    }
}

pub(crate) struct Loader {
    /// Results, with the id of the save they finish.
    tx: Sender<(Option<u64>, FileResult)>,
    rx: Receiver<(Option<u64>, FileResult)>,
    /// Jobs started and not polled yet, saves included.
    pending: usize,
    saves: Vec<Saving>,
    next_save: u64,
    formats: Formats,
    /// Files written to memory, for `poll` to download.
    #[cfg(target_arch = "wasm32")]
    downloads: (Sender<Download>, Receiver<Download>),
    /// Plugins' files written to memory ([`Loader::download_file`]): their
    /// names and contents, for `poll` to download.
    #[cfg(target_arch = "wasm32")]
    files: (Sender<PluginFile>, Receiver<PluginFile>),
}

/// A plugin's file written to memory on the web: its name and contents.
#[cfg(target_arch = "wasm32")]
type PluginFile = (String, Vec<u8>);

/// A file written to memory on the web, to be downloaded on the UI thread.
#[cfg(target_arch = "wasm32")]
struct Download {
    /// The [`Saving`] it finishes.
    id: u64,
    name: String,
    bytes: Result<Vec<u8>, String>,
    of: SaveOf,
}

/// Image formats that can be environment maps (besides the HDR ones).
const PANORAMA_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

/// Whether `format` is Gausswerk's own projects.
pub(crate) fn is_native(format: &dyn ProjectFormat) -> bool {
    format.extensions().contains(&gw_io::project::EXTENSION)
}

/// Whether `name` is a file to load by itself, rather than one that another
/// file refers to (like an OBJ's `.mtl` or a texture).
fn is_primary(name: &str, formats: &Formats) -> bool {
    let ext = extension(name);
    formats.readable_extensions().contains(&ext.as_str())
        || gw_io::mesh::ENVIRONMENT_EXTENSIONS.contains(&ext.as_str())
}

/// Reads splats, a mesh or a whole scene with the format that recognizes
/// the file (see [`Formats::reader_for`]). `path`: where the file is, if
/// it was read from disk.
///
/// Splats are put in Morton order of where they are in the scene
/// (`SplatCloud::morton_order`), so that they draw fast whatever order the
/// file kept them in: nothing refers to them by index yet.
fn read_with_formats(
    name: &str,
    path: Option<&std::path::Path>,
    bytes: &Arc<Vec<u8>>,
    resolve: gw_io::Resolver,
    formats: &Formats,
) -> Result<Content, Message> {
    match formats.reader_for(name, bytes) {
        Some(FileFormat::Splats(format)) => {
            let mut file = format.read_from(path, Arc::clone(bytes), resolve)?;
            let order = file.cloud.morton_order();
            file.cloud.permute(&order);
            Ok(Content::Splats {
                cloud: file.cloud,
                antialiased: file.antialiased,
            })
        }
        Some(FileFormat::Mesh(format)) => {
            let mut file = format.read_from(path, Arc::clone(bytes), resolve)?;
            for placed in &mut file.splats {
                let order = placed.cloud.morton_order();
                placed.cloud.permute(&order);
            }
            Ok(Content::Mesh(file))
        }
        Some(FileFormat::Project(format)) => {
            let mut scene = format.read(bytes, resolve)?;
            // A format that kept a share of the document leaves it as it
            // is (`open_project` then refuses it).
            if let Some(doc) = Arc::get_mut(&mut scene.document) {
                let order = doc.morton_order();
                doc.permute_splats(&order);
            }
            Ok(Content::Project {
                scene: Box::new(scene),
                native: is_native(&**format),
            })
        }
        None => {
            let supported: Vec<String> = formats
                .readable_extensions()
                .iter()
                .map(|e| format!(".{e}"))
                .collect();
            let supported = format!("Supported: {}", supported.join(", "));
            Err(Message::new("unknown file type").with_details(supported))
        }
    }
}

fn parse(
    name: String,
    path: Option<&std::path::Path>,
    bytes: &Arc<Vec<u8>>,
    mode: LoadMode,
    resolve: gw_io::Resolver,
    formats: &Formats,
) -> FileResult {
    let content = if mode == LoadMode::Recipe {
        String::from_utf8(bytes.to_vec())
            .map(Content::Recipe)
            .map_err(|_| "it isn't text".into())
    } else if mode == LoadMode::Environment || gw_io::is_environment(&name) {
        gw_io::read_environment(&name, bytes)
            .map(Content::Environment)
            .map_err(|e| e.to_string().into())
    } else {
        read_with_formats(&name, path, bytes, resolve, formats)
    };
    // Environment maps don't replace or add to the scene.
    let mode = match content {
        Ok(Content::Environment(_)) => LoadMode::Environment,
        _ => mode,
    };
    let whole = path.map_or_else(|| name.clone(), |p| p.display().to_string());
    FileResult::Loaded(
        content
            .map(|content| {
                Box::new(Loaded {
                    name,
                    path: None,
                    content,
                    mode,
                })
            })
            .map_err(|e| file_error("open", &whole, e)),
    )
}

/// Parses every primary file among `files` (name, bytes), resolving the
/// files they refer to among the others by name.
#[cfg(target_arch = "wasm32")]
fn parse_batch(
    files: &[(String, Arc<Vec<u8>>)],
    mode: LoadMode,
    formats: &Formats,
) -> Vec<FileResult> {
    let resolve = |path: &str| {
        let wanted = base_name(path);
        files
            .iter()
            .find(|(name, _)| base_name(name).eq_ignore_ascii_case(wanted))
            .map(|(_, bytes)| bytes.to_vec())
    };
    files
        .iter()
        .filter(|(name, _)| {
            is_primary(name, formats) || matches!(mode, LoadMode::Environment | LoadMode::Recipe)
        })
        .map(|(name, bytes)| parse(name.clone(), None, bytes, mode, &resolve, formats))
        .collect()
}

/// Parses `files` with [`parse_batch`] and sends what `finish` makes of the
/// results (as many as the caller counted in `pending`: `count`), on a
/// worker; if parsing crashes there, `count` errors are sent instead.
#[cfg(target_arch = "wasm32")]
fn parse_in_background(
    ctx: &egui::Context,
    tx: Sender<(Option<u64>, FileResult)>,
    files: Vec<(String, Vec<u8>)>,
    mode: LoadMode,
    formats: Formats,
    count: usize,
    finish: impl FnOnce(Vec<FileResult>) -> Vec<FileResult> + Send + 'static,
) {
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    let crash_message = Message::new(format!(
        "Couldn't open {}: the reader crashed.",
        names.join(", ")
    ));
    let crash_tx = tx.clone();
    // Shared with the formats: a sandboxed plugin's may read on its own
    // worker, and keep a file after this stops waiting for it.
    let files: Vec<_> = files
        .into_iter()
        .map(|(name, bytes)| (name, Arc::new(bytes)))
        .collect();
    let parse = move || {
        for result in finish(parse_batch(&files, mode, &formats)) {
            let _ = tx.send((None, result));
        }
    };
    crate::threads::spawn(ctx, parse, move || {
        for _ in 0..count {
            let _ = crash_tx.send((None, FileResult::Loaded(Err(crash_message.clone()))));
        }
    });
}

impl Loader {
    pub(crate) fn new(formats: Formats) -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            pending: 0,
            saves: Vec::new(),
            next_save: 0,
            formats,
            #[cfg(target_arch = "wasm32")]
            downloads: channel(),
            #[cfg(target_arch = "wasm32")]
            files: channel(),
        }
    }

    /// Reads and writes with `formats` from now on: the registry's, after a
    /// plugin registered late (a sandboxed one the user allowed).
    #[cfg_attr(
        not(feature = "wasm-plugins"),
        expect(dead_code, reason = "only sandboxed plugins register formats late")
    )]
    pub(crate) fn set_formats(&mut self, formats: Formats) {
        self.formats = formats;
    }

    /// Whether a file is being read or written (tests wait for that).
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests wait for it"))]
    pub(crate) fn is_busy(&self) -> bool {
        self.pending > 0
    }

    /// Whether a file is being read.
    pub(crate) fn is_loading(&self) -> bool {
        self.pending > self.saves.len()
    }

    /// The files being written, oldest first.
    pub(crate) fn saves(&self) -> &[Saving] {
        &self.saves
    }

    /// Gives up on the files being written, for quitting without waiting:
    /// their targets stay as they were, and their temporary files are
    /// removed if they can be.
    pub(crate) fn abandon_saves(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        for saving in &self.saves {
            saving.save.cancel();
        }
    }

    /// Returns a finished job, if any.
    pub(crate) fn poll(&mut self) -> Option<FileResult> {
        // Only the UI thread can make the browser download a file.
        #[cfg(target_arch = "wasm32")]
        while let Ok(Download {
            id,
            name,
            bytes,
            of,
        }) = self.downloads.1.try_recv()
        {
            let result = bytes
                .and_then(|bytes| download(&name, &bytes))
                .map(|()| name.clone())
                .map_err(|e| file_error("save", &name, e));
            let _ = self.tx.send((Some(id), of.done(result)));
        }
        #[cfg(target_arch = "wasm32")]
        while let Ok((name, bytes)) = self.files.1.try_recv() {
            // Written already: only a download that fails has more to say.
            if let Err(e) = download(&name, &bytes) {
                self.pending += 1;
                let _ = self
                    .tx
                    .send((None, FileResult::Saved(Err(file_error("save", &name, e)))));
            }
        }
        let (save, result) = self.rx.try_recv().ok()?;
        self.pending -= 1;
        if let Some(id) = save {
            self.saves.retain(|s| s.id != id);
        }
        Some(result)
    }

    /// Reports `message` as a failed load.
    fn fail(&mut self, message: Message) {
        self.pending += 1;
        let _ = self.tx.send((None, FileResult::Loaded(Err(message))));
    }

    fn filter(&self, mode: LoadMode) -> (&'static str, Vec<&str>) {
        match mode {
            LoadMode::Environment => {
                let mut exts = gw_io::mesh::ENVIRONMENT_EXTENSIONS.to_vec();
                exts.extend(PANORAMA_EXTENSIONS);
                ("Environment maps", exts)
            }
            LoadMode::Recipe => ("Recipes", vec!["json"]),
            LoadMode::Open | LoadMode::Import => (
                "Scenes, splats and meshes",
                self.formats.readable_extensions(),
            ),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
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
    pub(crate) fn open_dialog(&mut self, ctx: &egui::Context, mode: LoadMode) {
        let (label, mut extensions) = self.filter(mode);
        // Files that the chosen ones refer to can be picked along with them.
        if matches!(mode, LoadMode::Open | LoadMode::Import) {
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
                let _ = tx.send((None, FileResult::Loaded(Err(Message::default()))));
                ctx.request_repaint();
                return;
            };
            let mut files = Vec::new();
            for file in picked {
                let name = file.file_name();
                match read_file(file.inner()).await {
                    Ok(bytes) => files.push((name, bytes)),
                    Err(e) => {
                        let error = file_error("open", &name, e);
                        let _ = tx.send((None, FileResult::Loaded(Err(error))));
                        ctx.request_repaint();
                        return;
                    }
                }
            }
            parse_in_background(&ctx, tx, files, mode, formats, 1, |results| {
                vec![Self::batch_result(results)]
            });
        });
    }

    /// Several results as one job: the first one is sent, plus extra jobs
    /// for the rest (counted by the caller's single `pending`).
    #[cfg(target_arch = "wasm32")]
    fn batch_result(mut results: Vec<FileResult>) -> FileResult {
        if results.is_empty() {
            return FileResult::Loaded(Err(
                "No splat, mesh or environment file among those.".into()
            ));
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

    /// Reads `path` on another thread. A reader that panics ends the load
    /// with an error, so the app doesn't wait for it forever.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn load_path(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        mode: LoadMode,
    ) {
        self.pending += 1;
        let tx = self.tx.clone();
        let crash_tx = self.tx.clone();
        let formats = self.formats.clone();
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let whole = path.display().to_string();
        let crash_message = file_error("open", &whole, "the reader crashed");
        let read = move || {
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
            let result = match std::fs::read(&path).map(Arc::new) {
                Ok(bytes) => {
                    match parse(name.clone(), Some(&path), &bytes, mode, &resolve, &formats) {
                        FileResult::Loaded(Ok(mut loaded)) => {
                            loaded.path = Some(path.clone());
                            FileResult::Loaded(Ok(loaded))
                        }
                        result => result,
                    }
                }
                Err(e) => FileResult::Loaded(Err(file_error("open", &whole, e.to_string()))),
            };
            let _ = tx.send((None, result));
        };
        crate::threads::spawn(ctx, read, move || {
            let _ = crash_tx.send((None, FileResult::Loaded(Err(crash_message))));
        });
    }

    /// Starts loading any files dropped onto the window. Files that others
    /// refer to (materials, textures) are found by those, not loaded alone.
    pub(crate) fn handle_dropped_files(&mut self, ctx: &egui::Context, mode: LoadMode) {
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
                self.fail("No splat, mesh or environment file among the dropped files.".into());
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
                self.fail("No splat, mesh or environment file among the dropped files.".into());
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
                    let bytes = match file.web_file() {
                        Some(file) => read_file(file).await,
                        None => file.bytes_async().await,
                    };
                    match bytes {
                        Ok(bytes) => files.push((name, bytes)),
                        Err(e) => log::warn!("{name}: {e}"),
                    }
                }
                parse_in_background(
                    &ctx,
                    tx,
                    files,
                    mode,
                    formats,
                    primaries,
                    move |mut results| {
                        // Balance `pending` if some file had no data.
                        results
                            .resize_with(primaries, || FileResult::Loaded(Err(Message::default())));
                        results
                    },
                );
            });
        }
    }

    /// Asks where to save, then writes `cloud` as `format`. Returns whether
    /// it's being saved (not if the user cancelled).
    pub(crate) fn save_dialog(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        cloud: SplatCloud,
        antialiased: bool,
        format: Arc<dyn SplatFormat>,
    ) -> bool {
        let extension = format.extensions().first().copied().unwrap_or_default();
        let filters = [(format.name(), extension)];
        let write = {
            let (format, cloud) = (Arc::clone(&format), Arc::new(cloud));
            move |_: &str, out: &mut dyn WriteSeek| format.write_shared(cloud, antialiased, out)
        };
        self.save_with(ctx, suggested_name, &filters, SaveOf::Export, write)
    }

    /// Asks where to save, then writes `scene` as `format`. Returns whether
    /// it's being saved.
    pub(crate) fn save_mesh_dialog(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        format: Arc<dyn MeshFormat>,
        scene: MeshScene,
    ) -> bool {
        let extension = format.extensions().first().copied().unwrap_or("mesh");
        let filters = [(format.name(), extension)];
        let write = {
            let format = Arc::clone(&format);
            move |_: &str, out: &mut dyn WriteSeek| format.write(&scene, out)
        };
        self.save_with(ctx, suggested_name, &filters, SaveOf::Export, write)
    }

    /// Writes `scene` as `format`: natively to `path` if there is one, else
    /// where the user picks (on the web it's downloaded). Returns whether
    /// it's being saved (not if the user cancelled): its end follows then, as
    /// `of` says.
    pub(crate) fn save_scene(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        path: Option<std::path::PathBuf>,
        format: Arc<dyn ProjectFormat>,
        scene: Scene,
        of: SaveOf,
    ) -> bool {
        let extension = format.extensions().first().copied().unwrap_or("scene");
        let filters = [(format.name(), extension)];
        let write = {
            let format = Arc::clone(&format);
            move |_: &str, out: &mut dyn WriteSeek| format.write(&scene, out)
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = path {
            self.write_to(ctx, path, of, write);
            return true;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = path;
        self.save_with(ctx, suggested_name, &filters, of, write)
    }

    /// Asks where to save (offering `filters`: description, extension), then
    /// calls `write` with the chosen name and the file, natively on a worker
    /// thread, and sends the outcome as `of` says. Returns whether it's
    /// being saved (not if the user cancelled).
    #[cfg(not(target_arch = "wasm32"))]
    fn save_with(
        &mut self,
        ctx: &egui::Context,
        suggested_name: &str,
        filters: &[(&str, &str)],
        of: SaveOf,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) -> bool {
        let mut dialog = rfd::FileDialog::new().set_file_name(suggested_name);
        for (description, extension) in filters {
            dialog = dialog.add_filter(*description, &[*extension]);
        }
        let Some(path) = dialog.save_file() else {
            return false;
        };
        self.write_to(ctx, path, of, write);
        true
    }

    /// Calls `write` with `path`'s name and the file, on a worker thread, and
    /// sends the outcome as `of` says. `write` is dropped before that. The
    /// file is written whole or not at all (see [`Saving`]), and is listed in
    /// [`Loader::saves`] meanwhile.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn write_to(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        of: SaveOf,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) {
        let name = path.display().to_string();
        let save = gw_io::atomic::AtomicSave::new(path);
        let id = self.next_save;
        self.next_save += 1;
        self.saves.push(Saving {
            id,
            name: base_name(&name).to_owned(),
            save: save.clone(),
        });
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        #[expect(clippy::disallowed_methods, reason = "desktop only")]
        std::thread::spawn(move || {
            // A format that panics still ends the save (quitting waits for
            // it); the temporary file is removed either way.
            let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                save.write(|out| write(&name, out))
            }));
            let result = written
                .unwrap_or_else(|_| Err("the format failed (it panicked)".into()))
                .map(|()| name.clone())
                .map_err(|e| file_error("save", &name, e));
            let _ = tx.send((Some(id), of.done(result)));
            ctx.request_repaint();
        });
    }

    /// On the web, "saving" downloads the file under `name`: `write` writes
    /// it to memory (on a worker), then `poll`
    /// downloads it.
    #[cfg(target_arch = "wasm32")]
    fn save_with(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        _filters: &[(&str, &str)],
        of: SaveOf,
        write: impl FnOnce(&str, &mut dyn WriteSeek) -> Result<(), String> + Send + 'static,
    ) -> bool {
        let id = self.next_save;
        self.next_save += 1;
        self.saves.push(Saving {
            id,
            name: name.to_owned(),
        });
        self.pending += 1;
        let tx = self.downloads.0.clone();
        // A closure is `Clone` when what it captures is (a `Sender`, a `u64`,
        // a `SaveOf`): the work and the crash report each get one.
        let send = move |name: String, bytes| {
            let _ = tx.send(Download {
                id,
                name,
                bytes,
                of,
            });
        };
        let name = name.to_owned();
        let encode = {
            let send = send.clone();
            let name = name.clone();
            move || {
                let mut bytes = std::io::Cursor::new(Vec::new());
                let written = write(&name, &mut bytes).map(|()| bytes.into_inner());
                send(name, written);
            }
        };
        crate::threads::spawn(ctx, encode, move || {
            send(name, Err("the format failed (it crashed)".into()));
        });
        true
    }
}

/// A plugin's file ([`gw_plugin_api::Request::SaveFile`]) at `path`,
/// written whole or not at all (`gw_io::atomic`), on the thread that
/// writes it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn disk_file(path: std::path::PathBuf) -> gw_plugin_api::FileTarget {
    struct Disk(std::path::PathBuf);

    impl gw_plugin_api::FileSink for Disk {
        fn write(
            self: Box<Self>,
            write: &mut dyn FnMut(&mut dyn WriteSeek) -> Result<(), String>,
        ) -> Result<(), String> {
            gw_io::atomic::write_file(&self.0, |out| write(out))
        }
    }

    let name = base_name(&path.display().to_string()).to_owned();
    gw_plugin_api::FileTarget::new(name, Box::new(Disk(path)))
}

#[cfg(target_arch = "wasm32")]
impl Loader {
    /// A plugin's file ([`gw_plugin_api::Request::SaveFile`]) downloaded as
    /// `name`: written to memory (on a worker), then
    /// downloaded by `poll`, as only the UI thread can.
    pub(crate) fn download_file(&self, name: &str) -> gw_plugin_api::FileTarget {
        struct Memory {
            name: String,
            tx: Sender<PluginFile>,
        }

        impl gw_plugin_api::FileSink for Memory {
            fn write(
                self: Box<Self>,
                write: &mut dyn FnMut(&mut dyn WriteSeek) -> Result<(), String>,
            ) -> Result<(), String> {
                let mut bytes = std::io::Cursor::new(Vec::new());
                write(&mut bytes)?;
                self.tx
                    .send((self.name, bytes.into_inner()))
                    .map_err(|_| "The app has closed.".to_owned())
            }
        }

        let sink = Memory {
            name: name.to_owned(),
            tx: self.files.0.clone(),
        };
        gw_plugin_api::FileTarget::new(name, Box::new(sink))
    }
}

/// The bytes of `file`, read a piece at a time: the browser hands over each in
/// memory of its own, which it may keep for long after it's copied from.
#[cfg(target_arch = "wasm32")]
async fn read_file(file: &web_sys::File) -> Result<Vec<u8>, String> {
    use eframe::wasm_bindgen::JsValue;
    const PIECE: usize = 16 << 20;
    let err = |e: JsValue| format!("the browser couldn't read it: {e:?}");
    let too_big = |_| "it doesn't fit in the browser's memory".to_owned();
    // Past `usize`, the cast gives its highest value, which doesn't fit either.
    let size = file.size() as usize;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(too_big)?;
    while bytes.len() < size {
        let start = bytes.len();
        let end = size.min(start + PIECE);
        let piece = file.slice_with_f64_and_f64(start as f64, end as f64);
        let piece = wasm_bindgen_futures::JsFuture::from(piece.map_err(err)?.array_buffer());
        let piece = js_sys::Uint8Array::new(&piece.await.map_err(err)?);
        if piece.length() as usize != end - start {
            return Err("it changed while it was read".into());
        }
        bytes.resize(end, 0);
        piece.copy_to(&mut bytes[start..]);
    }
    Ok(bytes)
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
        let registry = crate::app::plugins::registry();
        let formats = registry.file_formats().clone();
        let primary = |name| is_primary(name, &formats);
        assert!(primary("a/scene.PLY") && primary("sky.hdr") && primary("m.glb"));
        assert!(primary("m.gltf") && primary("m.obj"));
        assert!(primary("x.spz") && primary("x.gwproj"));
        assert!(formats.projects.iter().any(|f| is_native(&**f)));
        assert!(!primary("m.mtl") && !primary("tex.png"));
        assert_eq!(base_name("C:\\models\\tex\\wood.png"), "wood.png");
        assert_eq!(base_name("tex/wood.png"), "wood.png");
    }

    #[test]
    fn what_a_file_goes_without_is_one_warning() {
        let warning = |left_out: &[String]| {
            let file = MeshFile {
                left_out: left_out.to_vec(),
                ..MeshFile::default()
            };
            let mut loaded = Loaded {
                name: "chair.obj".into(),
                path: None,
                content: Content::Mesh(file),
                mode: LoadMode::Open,
            };
            loaded.take_left_out()
        };
        let lines: Vec<String> = (0..150)
            .map(|i| format!("texture {i}.png not found"))
            .collect();
        assert!(warning(&[]).is_none());
        let one = warning(&lines[..1]).unwrap();
        assert_eq!(one.text, "chair.obj: texture 0.png not found.");
        assert!(one.details.is_none());
        let many = warning(&lines).unwrap();
        assert_eq!(many.text, "chair.obj: 150 things were left out.");
        let details = many.details.unwrap();
        assert_eq!(details.lines().count(), MAX_LEFT_OUT + 1);
        assert!(details.ends_with("\nand 50 more"), "{details}");
    }

    /// A mesh format that names its mesh after the path it was read from.
    struct WherePath;

    impl MeshFormat for WherePath {
        fn name(&self) -> &str {
            "where"
        }
        fn extensions(&self) -> &[&str] {
            &["where"]
        }
        fn can_read(&self) -> bool {
            true
        }
        fn read_from(
            &self,
            path: Option<&std::path::Path>,
            _: Arc<Vec<u8>>,
            _: gw_io::Resolver,
        ) -> Result<MeshFile, String> {
            let name = path.map_or("none".into(), |p| p.display().to_string());
            let mesh = gw_core::mesh::Mesh::new(name, Vec::new());
            Ok(MeshFile::new(MeshScene::single(mesh)))
        }
    }

    #[test]
    fn mesh_formats_are_told_where_the_file_is() {
        let mut registry = gw_plugin_api::Registry::default();
        registry.register_mesh_format(WherePath);
        let formats = registry.file_formats().clone();
        let read = |path: Option<&std::path::Path>| {
            let empty = Arc::new(Vec::new());
            let content =
                read_with_formats("m.where", path, &empty, &gw_io::mesh::no_files, &formats);
            match content {
                Ok(Content::Mesh(file)) => file.scene.nodes[0].name.clone(),
                _ => panic!("not read as a mesh"),
            }
        };
        let path = std::path::Path::new("models").join("m.where");
        assert_eq!(read(Some(&path)), path.display().to_string());
        assert_eq!(read(None), "none");
    }

    /// A mesh format whose reader panics.
    struct Panics;

    impl MeshFormat for Panics {
        fn name(&self) -> &str {
            "panics"
        }
        fn extensions(&self) -> &[&str] {
            &["panics"]
        }
        fn can_read(&self) -> bool {
            true
        }
        fn read_from(
            &self,
            _: Option<&std::path::Path>,
            _: Arc<Vec<u8>>,
            _: gw_io::Resolver,
        ) -> Result<MeshFile, String> {
            panic!("a reader's bug")
        }
    }

    #[test]
    fn a_reader_that_panics_ends_its_load_with_an_error() {
        let dir = std::env::temp_dir().join(format!("gw_loader_panics_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.panics");
        std::fs::write(&path, b"").unwrap();
        let whole = path.display().to_string();
        let mut registry = gw_plugin_api::Registry::default();
        registry.register_mesh_format(Panics);
        let mut loader = Loader::new(registry.file_formats().clone());
        loader.load_path(&egui::Context::default(), path, LoadMode::Import);
        match wait(&mut loader) {
            FileResult::Loaded(Err(message)) => {
                assert_eq!(message.text, "Couldn't open m.panics: the reader crashed.");
                // Where it is.
                assert_eq!(message.details, Some(whole));
            }
            _ => panic!("not an error"),
        }
        assert!(!loader.is_busy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Polls `loader` until a result arrives.
    fn wait(loader: &mut Loader) -> FileResult {
        for _ in 0..1000 {
            if let Some(result) = loader.poll() {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("nothing came back");
    }

    #[test]
    fn saves_are_listed_while_they_run_and_written_whole() {
        let dir = std::env::temp_dir().join(format!("gw_loader_saves_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("scene.spz");
        std::fs::write(&target, b"good").unwrap();
        let ctx = egui::Context::default();
        let mut loader = Loader::new(Formats::default());

        // A save that waits to be let go: listed meanwhile, not loading.
        let (go, wait_for_go) = std::sync::mpsc::channel::<bool>();
        loader.write_to(&ctx, target.clone(), SaveOf::Export, move |_, out| {
            out.write_all(&[1; 100_000]).map_err(|e| e.to_string())?;
            if wait_for_go.recv().unwrap() {
                Ok(())
            } else {
                Err("disk full".into())
            }
        });
        assert_eq!(loader.saves().len(), 1);
        assert_eq!(loader.saves()[0].name, "scene.spz");
        assert!(loader.is_busy() && !loader.is_loading());
        go.send(false).unwrap();
        let FileResult::Saved(Err(msg)) = wait(&mut loader) else {
            panic!("not a failed save");
        };
        assert_eq!(msg.text, "Couldn't save scene.spz: disk full.");
        assert!(loader.saves().is_empty() && !loader.is_busy());
        assert_eq!(std::fs::read(&target).unwrap(), b"good");

        // A panicking format ends its save too.
        loader.write_to(&ctx, target.clone(), SaveOf::Export, |_, _| {
            panic!("format bug")
        });
        assert!(matches!(wait(&mut loader), FileResult::Saved(Err(_))));
        assert!(loader.saves().is_empty());

        // Abandoned (quitting without waiting): the target stays.
        let (go, wait_for_go) = std::sync::mpsc::channel::<()>();
        loader.write_to(&ctx, target.clone(), SaveOf::Export, move |_, out| {
            wait_for_go.recv().unwrap();
            out.write_all(&[2; 100_000]).map_err(|e| e.to_string())
        });
        loader.abandon_saves();
        go.send(()).unwrap();
        assert!(matches!(wait(&mut loader), FileResult::Saved(Err(_))));
        assert_eq!(std::fs::read(&target).unwrap(), b"good");

        // A save that works replaces the file, and only it is left.
        let base = Base::of(&gw_core::Document::new(SplatCloud::default(), "s"));
        loader.write_to(&ctx, target.clone(), SaveOf::Project(base), |_, out| {
            out.write_all(b"new").map_err(|e| e.to_string())
        });
        let FileResult::ProjectSaved(of, Ok(path)) = wait(&mut loader) else {
            panic!("not saved");
        };
        assert_eq!(of, base);
        assert_eq!(path, target.display().to_string());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
