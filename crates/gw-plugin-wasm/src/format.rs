//! Splat file formats from plugins. A [`WasmFormat`] reads and writes files on
//! whichever thread asks (the app's loader and saver run on worker threads),
//! each time in a fresh instance of its plugin started from the plugin's
//! [`Template`] (on the web, in its side instance, `side.rs`). The `splat-io`
//! interface is what those calls are lent: the cloud being built or written,
//! and the file being written.

use std::path::Path;
use std::sync::Arc;

use gw_plugin_api::gw_core::SplatCloud;
use gw_plugin_api::{Resolver, SplatFile, SplatFormat};

use crate::bindings::gausswerk::plugin::splat_io::{
    Host, HostCloud, HostOutput, HostSource, Splats,
};
use crate::cloud_builder::CloudBuilder;
use crate::engine::{HostResult, Resource, format_err};
use crate::files::{Files, file_name};
use crate::host::{State, span};
use crate::registry::FormatSpec;
use crate::{Template, engine};

// The cloud being written, lent to the call like the document (see
// `host::DOCUMENT`).
scoped_tls::scoped_thread_local!(static CLOUD: SplatCloud);

/// The host's side of the `splat-io` handles. Plugins only get borrowed
/// ones, which name whatever the call is reading into or writing.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Writing;
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Output;

/// The host's side of a `source` handle.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub enum Source {
    /// The file a format's read is lent, which the app holds.
    Lent {
        /// Without its folder; empty when the app doesn't say.
        name: String,
        data: Arc<Vec<u8>>,
    },
    /// One the plugin opened of those the user picked.
    Picked(crate::files::Opened),
}

/// The most bytes one `source.read` hands over.
const MAX_READ: u32 = 64 << 20;

impl HostSource for State {
    fn name(&mut self, source: Resource<Source>) -> engine::Result<String> {
        Ok(match self.table.get(&source)? {
            Source::Lent { name, .. } => name.clone(),
            Source::Picked(file) => file.name().to_owned(),
        })
    }

    fn size(&mut self, source: Resource<Source>) -> engine::Result<u64> {
        Ok(match self.table.get(&source)? {
            Source::Lent { data, .. } => data.len() as u64,
            Source::Picked(file) => file.size(),
        })
    }

    fn read(&mut self, source: Resource<Source>, offset: u64, length: u32) -> HostResult<Vec<u8>> {
        if length > MAX_READ {
            return Ok(Err(format!("{length} bytes at once (at most {MAX_READ})")));
        }
        let data = match self.table.get_mut(&source)? {
            Source::Lent { data, .. } => data,
            Source::Picked(file) => return Ok(file.read(offset, length)),
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(data.len());
        let end = start.saturating_add(length as usize).min(data.len());
        Ok(Ok(data[start..end].to_vec()))
    }

    // Plugins own only those they opened.
    fn drop(&mut self, source: Resource<Source>) -> engine::Result<()> {
        if let Source::Picked(_) = self.table.delete(source)? {
            self.open_files -= 1;
        }
        Ok(())
    }
}

/// What a format call writes to, in its store.
#[derive(Default)]
pub(crate) struct FileState {
    /// Whether the cloud being written was trained with anti-aliasing.
    antialiased: bool,
    /// The file being written.
    pub(crate) output: Vec<u8>,
    /// How many bytes the plugin may have the host hold: the store's
    /// memory limit only covers the plugin's own memory.
    room: usize,
}

impl FileState {
    pub(crate) fn new(room: usize) -> Self {
        Self {
            room,
            ..Self::default()
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.output.len() + bytes.len() > self.room {
            return Err(too_large(self.room));
        }
        self.output.extend_from_slice(bytes);
        Ok(())
    }
}

pub(crate) fn too_large(room: usize) -> String {
    format!(
        "larger than the {} MB the host holds for a plugin",
        room >> 20
    )
}

/// `f` with the cloud being written, or a trap if there is none.
fn with_cloud<R>(f: impl FnOnce(&SplatCloud) -> R) -> engine::Result<R> {
    if CLOUD.is_set() {
        Ok(CLOUD.with(f))
    } else {
        Err(format_err!(
            "the cloud is only lent during a call to `write`"
        ))
    }
}

impl Host for State {}

impl HostCloud for State {
    fn splat_count(&mut self, _: Resource<Writing>) -> engine::Result<u32> {
        with_cloud(|cloud| cloud.len() as u32)
    }

    fn sh_rest_count(&mut self, _: Resource<Writing>) -> engine::Result<u32> {
        with_cloud(|cloud| cloud.sh_rest_count as u32)
    }

    fn antialiased(&mut self, _: Resource<Writing>) -> engine::Result<bool> {
        with_cloud(|_| self.file.antialiased)
    }

    fn splats(&mut self, _: Resource<Writing>, start: u32, count: u32) -> engine::Result<Splats> {
        with_cloud(|cloud| {
            let span = span(start, count, cloud.len());
            let sh = cloud.sh_rest_count;
            Splats {
                positions: cloud.positions[span.clone()].as_flattened().to_vec(),
                scales: cloud.scales[span.clone()].as_flattened().to_vec(),
                rotations: cloud.rotations[span.clone()].as_flattened().to_vec(),
                opacities: cloud.opacities[span.clone()].to_vec(),
                colors: cloud.sh_dc[span.clone()].as_flattened().to_vec(),
                sh_rest: cloud.sh_rest[span.start * sh..span.end * sh].to_vec(),
            }
        })
    }

    fn drop(&mut self, _: Resource<Writing>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostOutput for State {
    fn write(&mut self, _: Resource<Output>, bytes: Vec<u8>) -> HostResult {
        Ok(self.file.write(&bytes))
    }

    fn drop(&mut self, _: Resource<Output>) -> engine::Result<()> {
        Ok(())
    }
}

/// One of a plugin's formats, registered like the app's own.
pub(crate) struct WasmFormat {
    info: FormatSpec,
    /// `info.extensions` as the trait hands them out (`&[&str]`). Leaked: a
    /// format lives as long as the app, and `&str`s borrowed from `info`
    /// would make the struct borrow from itself, which safe Rust can't
    /// express.
    extensions: Vec<&'static str>,
    template: Arc<Template>,
}

impl WasmFormat {
    /// `None` (and a log line) if the format can't be used: it reads and
    /// writes nothing, or has no extension to save with.
    pub(crate) fn new(info: FormatSpec, template: Arc<Template>) -> Option<Self> {
        let extensions = extensions(&info.extensions);
        if extensions.is_empty() || !(info.reads || info.writes) {
            log::warn!(
                "{}: format {} has no extension, or reads and writes nothing",
                template.name,
                info.name
            );
            return None;
        }
        Some(Self {
            info,
            extensions,
            template,
        })
    }
}

/// A format's extensions as the format traits hand them out: lower case,
/// without the dot, leaked (see `WasmFormat::extensions`).
pub(crate) fn extensions(given: &[String]) -> Vec<&'static str> {
    given
        .iter()
        .map(|e| e.trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty())
        .map(|e| &*Box::leak(e.into_boxed_str()))
        .collect()
}

impl SplatFormat for WasmFormat {
    fn name(&self) -> &str {
        &self.info.name
    }

    fn extensions(&self) -> &[&str] {
        &self.extensions
    }

    /// Copies `data` if the plugin is asked: the app calls
    /// [`Self::sniff_shared`].
    fn sniff(&self, data: &[u8]) -> bool {
        (self.info.by_magic(data)).unwrap_or_else(|| self.sniff_shared(&Arc::new(data.to_vec())))
    }

    fn sniff_shared(&self, data: &Arc<Vec<u8>>) -> bool {
        (self.info.by_magic(data))
            .unwrap_or_else(|| sniff(&self.template, Kind::Splats, &self.info.id, data))
    }

    fn can_read(&self) -> bool {
        self.info.reads
    }

    fn can_write(&self) -> bool {
        self.info.writes
    }

    /// Without the file's path, there are no files to fetch. Copies `data`:
    /// the app calls [`Self::read_from`].
    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<SplatFile, String> {
        self.read_from(None, Arc::new(data.to_vec()), resolve)
    }

    /// The app's `_resolve` isn't used: the plugin fetches files from
    /// `path`'s folder alone (see `files.rs`). The call owns the file: on
    /// wcmp it's a value ([`crate::call::Call`]), which on the web goes
    /// to the plugin's worker for them.
    #[cfg(wcmp)]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<SplatFile, String> {
        let call = crate::call::Call::Read {
            format: self.info.id.clone(),
            path: path.map(Path::to_path_buf),
            data,
        };
        self.template.call(call, None)?.into_splats()
    }

    #[cfg(not(wcmp))]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<SplatFile, String> {
        let limits = &self.template.limits;
        (self.template).formats_call(limits.file_time, |guest, store| {
            read_with(guest, store, &self.info.id, path, &data, limits.host_memory)
        })
    }

    /// Copies `cloud`: the app calls [`Self::write_shared`].
    fn write(
        &self,
        cloud: &SplatCloud,
        antialiased: bool,
        out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        self.write_shared(Arc::new(cloud.clone()), antialiased, out)
    }

    /// The call owns `cloud`, as [`Self::read_from`]'s the file.
    #[cfg(wcmp)]
    fn write_shared(
        &self,
        cloud: Arc<SplatCloud>,
        antialiased: bool,
        out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        let call = crate::call::Call::Write {
            format: self.info.id.clone(),
            cloud,
            antialiased,
        };
        let bytes = self.template.call(call, None)?.into_bytes()?;
        out.write_all(&bytes).map_err(|e| e.to_string())
    }

    #[cfg(not(wcmp))]
    fn write_shared(
        &self,
        cloud: Arc<SplatCloud>,
        antialiased: bool,
        out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        let limits = &self.template.limits;
        let bytes = (self.template).formats_call(limits.file_time, |guest, store| {
            let id = &self.info.id;
            write_with(guest, store, id, &cloud, antialiased, limits.host_memory)
        })?;
        out.write_all(&bytes).map_err(|e| e.to_string())
    }
}

/// Which of a plugin's formats an id names: its splat and its mesh formats
/// have ids of their own.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Splats,
    Meshes,
}

/// Whether the file `data` is in format `id` by its content, as the plugin
/// says. One that fails to say, or takes longer than a menu item may,
/// doesn't recognize it (the log says why).
pub(crate) fn sniff(template: &Template, kind: Kind, id: &str, data: &Arc<Vec<u8>>) -> bool {
    let data = Arc::clone(data);
    #[cfg(wcmp)]
    let answer = {
        let format = id.to_owned();
        let call = crate::call::Call::Sniff { kind, format, data };
        (template.call(call, None)).and_then(crate::call::Return::into_sniffed)
    };
    #[cfg(not(wcmp))]
    let answer = template.formats_call(template.limits.time, |guest, store| {
        sniff_with(guest, store, kind, id, data)
    });
    answer.unwrap_or(false)
}

/// Asks `guest` whether the file `data` is in its format `id`.
pub(crate) fn sniff_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    kind: Kind,
    id: &str,
    data: Arc<Vec<u8>>,
) -> HostResult<bool> {
    // By content alone: the file's name isn't given.
    let name = String::new();
    let lent = store.data_mut().table.push(Source::Lent { name, data })?;
    let source = Resource::new_borrow(lent.rep());
    let found = match kind {
        Kind::Splats => engine::now(guest.call_sniff(&mut *store, id, source)),
        Kind::Meshes => engine::now(guest.call_sniff_mesh(&mut *store, id, source)),
    };
    store.data_mut().table.delete(lent)?;
    Ok(Ok(found?))
}

/// Reads the file `data` (at `path`, if known: the files it refers to are
/// fetched from its folder) with format `id` of `guest`, holding up to `room`
/// bytes of it in the host.
pub(crate) fn read_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    id: &str,
    path: Option<&Path>,
    data: &Arc<Vec<u8>>,
    room: usize,
) -> HostResult<SplatFile> {
    let state = store.data_mut();
    state.files = Files::new(path, room);
    let lent = state.table.push(Source::Lent {
        name: file_name(path),
        data: Arc::clone(data),
    })?;
    let builder = CloudBuilder::reading(&state.builders);
    let builder = state.table.push(builder)?;
    let (source, files) = (Resource::new_borrow(lent.rep()), Resource::new_borrow(0));
    let out = Resource::new_borrow(builder.rep());
    let result = engine::now(guest.call_read(&mut *store, id, source, out, files));
    let state = store.data_mut();
    state.table.delete(lent)?;
    let builder = state.table.delete(builder)?;
    Ok(result?.map(|()| builder.finish()))
}

/// Writes `cloud` with format `id` of `guest`, lending it to the plugin:
/// the file's bytes.
pub(crate) fn write_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    id: &str,
    cloud: &SplatCloud,
    antialiased: bool,
    room: usize,
) -> HostResult<Vec<u8>> {
    store.data_mut().file = FileState {
        antialiased,
        ..FileState::new(room)
    };
    let result = CLOUD.set(cloud, || {
        let (cloud, output) = (Resource::new_borrow(0), Resource::new_borrow(0));
        engine::now(guest.call_write(&mut *store, id, cloud, output))
    })?;
    let file = std::mem::take(&mut store.data_mut().file);
    Ok(result.map(|()| file.output))
}
