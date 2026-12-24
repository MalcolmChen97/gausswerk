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
    Host, HostCloud, HostCloudBuilder, HostOutput, HostSource, Splats,
};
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
pub struct Building;
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Writing;
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Output;

/// The host's side of a `source` handle: plugins only get the borrowed one
/// lent to a format's read, which names [`State::source`].
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentSource;

/// The file a format's read is lent.
pub(crate) struct Source {
    /// Without its folder; empty when the app doesn't say.
    pub name: String,
    pub data: Arc<Vec<u8>>,
}

/// The most bytes one `source.read` hands over.
const MAX_READ: u32 = 64 << 20;

impl HostSource for State {
    fn name(&mut self, _: Resource<LentSource>) -> engine::Result<String> {
        Ok(lent_source(self)?.name.clone())
    }

    fn size(&mut self, _: Resource<LentSource>) -> engine::Result<u64> {
        Ok(lent_source(self)?.data.len() as u64)
    }

    fn read(&mut self, _: Resource<LentSource>, offset: u64, length: u32) -> HostResult<Vec<u8>> {
        if length > MAX_READ {
            return Ok(Err(format!("{length} bytes at once (at most {MAX_READ})")));
        }
        let data = &lent_source(self)?.data;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(data.len());
        let end = start.saturating_add(length as usize).min(data.len());
        Ok(Ok(data[start..end].to_vec()))
    }

    fn drop(&mut self, _: Resource<LentSource>) -> engine::Result<()> {
        Ok(())
    }
}

fn lent_source(state: &State) -> engine::Result<&Source> {
    state
        .source
        .as_ref()
        .ok_or_else(|| format_err!("a `source` is only lent during a format's read"))
}

/// Values per splat besides the higher SH coefficients: position, scale,
/// rotation, opacity and DC color.
const BASE_VALUES: usize = 3 + 3 + 4 + 1 + 3;

/// What a format call reads into or writes to, in its store.
#[derive(Default)]
pub(crate) struct FileState {
    /// The cloud being read, once the plugin has added splats.
    cloud: Option<SplatCloud>,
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

    fn add(&mut self, splats: Splats) -> Result<(), String> {
        let n = splats.opacities.len();
        if n == 0 {
            return Ok(());
        }
        let sh = splats.sh_rest.len() / n;
        let agree = splats.positions.len() == 3 * n
            && splats.scales.len() == 3 * n
            && splats.rotations.len() == 4 * n
            && splats.colors.len() == 3 * n
            && splats.sh_rest.len() == sh * n;
        if !agree {
            return Err("the splats' lists don't agree on how many there are".into());
        }
        if ![0, 9, 24, 45].contains(&sh) {
            return Err(format!(
                "{sh} higher SH coefficients per splat (0, 9, 24 or 45 expected)"
            ));
        }
        let cloud = self
            .cloud
            .get_or_insert_with(|| SplatCloud::with_capacity(0, sh));
        if cloud.sh_rest_count != sh {
            return Err(format!(
                "{sh} higher SH coefficients per splat, after {}",
                cloud.sh_rest_count
            ));
        }
        let bytes = (cloud.len() + n) * (BASE_VALUES + sh) * size_of::<f32>();
        if bytes > self.room {
            return Err(too_large(self.room));
        }
        // `as_chunks` views a flat list as `[f32; N]` items (the rest, here
        // empty, is returned too), which is how `SplatCloud` stores them.
        cloud
            .positions
            .extend_from_slice(splats.positions.as_chunks().0);
        cloud.scales.extend_from_slice(splats.scales.as_chunks().0);
        cloud
            .rotations
            .extend_from_slice(splats.rotations.as_chunks().0);
        cloud.opacities.extend_from_slice(&splats.opacities);
        cloud.sh_dc.extend_from_slice(splats.colors.as_chunks().0);
        cloud.sh_rest.extend_from_slice(&splats.sh_rest);
        Ok(())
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

impl HostCloudBuilder for State {
    fn add(&mut self, _: Resource<Building>, splats: Splats) -> HostResult {
        Ok(self.file.add(splats))
    }

    fn set_antialiased(&mut self, _: Resource<Building>, on: bool) -> engine::Result<()> {
        self.file.antialiased = on;
        Ok(())
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<Building>) -> engine::Result<()> {
        Ok(())
    }
}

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
        let room = self.template.limits.host_memory;
        let (files, name) = (Files::new(path, room), file_name(path));
        let id = self.info.id.clone();
        let file = self
            .template
            .file_call(FileState::new(room), move |guest, store| {
                let state = store.data_mut();
                state.files = files;
                state.source = Some(Source { name, data });
                let (source, out) = (Resource::new_borrow(0), Resource::new_borrow(0));
                let files = Resource::new_borrow(0);
                engine::now(guest.call_read(store, &id, source, out, files))
            })?;
        Ok(SplatFile {
            cloud: file
                .cloud
                .unwrap_or_else(|| SplatCloud::with_capacity(0, 0)),
            antialiased: file.antialiased,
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
        let file = FileState {
            antialiased,
            ..FileState::new(self.template.limits.host_memory)
        };
        let id = self.info.id.clone();
        let file = self.template.file_call(file, move |guest, store| {
            CLOUD.set(&cloud, || {
                let (cloud, output) = (Resource::new_borrow(0), Resource::new_borrow(0));
                engine::now(guest.call_write(store, &id, cloud, output))
            })
        })?;
        out.write_all(&file.output).map_err(|e| e.to_string())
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
    store.data_mut().source = Some(Source { name, data });
    let source = Resource::new_borrow(0);
    let found = match kind {
        Kind::Splats => engine::now(guest.call_sniff(&mut *store, id, source)),
        Kind::Meshes => engine::now(guest.call_sniff_mesh(&mut *store, id, source)),
    };
    store.data_mut().source = None;
    Ok(Ok(found?))
}

/// Reads the file `data` (at `path`, if known: the files it refers to are
/// fetched from its folder) with format `id` of `guest`, holding up to `room`
/// bytes of it in the host.
#[cfg(wcmp)]
pub(crate) fn read_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    id: &str,
    path: Option<&Path>,
    data: &Arc<Vec<u8>>,
    room: usize,
) -> HostResult<SplatFile> {
    let state = store.data_mut();
    state.file = FileState::new(room);
    state.files = Files::new(path, room);
    state.source = Some(Source {
        name: file_name(path),
        data: Arc::clone(data),
    });
    let (source, out) = (Resource::new_borrow(0), Resource::new_borrow(0));
    let files = Resource::new_borrow(0);
    let result = engine::now(guest.call_read(store, id, source, out, files));
    store.data_mut().source = None;
    let result = result?;
    let file = std::mem::take(&mut store.data_mut().file);
    Ok(result.map(|()| SplatFile {
        cloud: file
            .cloud
            .unwrap_or_else(|| SplatCloud::with_capacity(0, 0)),
        antialiased: file.antialiased,
    }))
}

/// Writes `cloud` with format `id` of `guest`, lending it to the plugin:
/// the file's bytes.
#[cfg(wcmp)]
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
        engine::now(guest.call_write(store, id, cloud, output))
    })?;
    let file = std::mem::take(&mut store.data_mut().file);
    Ok(result.map(|()| file.output))
}
