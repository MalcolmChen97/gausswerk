//! Mesh file formats from plugins, as `format.rs` has splat formats: a
//! [`WasmMeshFormat`] reads and writes files on whichever thread asks, each
//! time in a fresh instance of its plugin (on the web, in its side
//! instance). The `mesh-io` interface is what those calls are lent: the scene
//! being built ([`builder`]), or the one being written ([`scene`]), with their
//! materials ([`material`]).

pub(crate) mod builder;
pub(crate) mod material;
pub(crate) mod scene;

use std::path::Path;
use std::sync::Arc;

use gw_plugin_api::gw_core::mesh::{MeshFile, MeshScene};
use gw_plugin_api::{MeshFormat, Resolver};

use self::builder::Builder;
use self::scene::Catalog;
use crate::bindings::exports::gausswerk::plugin::formats::Guest;
use crate::bindings::gausswerk::plugin::mesh_io::Host;
use crate::engine::{HostResult, Resource};
use crate::files::{Files, file_name};
use crate::format::{FileState, Kind, sniff, too_large};
use crate::host::State;
use crate::{Template, engine};

/// Bytes the host holds (or reads) for a plugin's call, up to a limit.
#[derive(Default)]
pub(crate) struct Budget {
    used: usize,
    limit: usize,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    /// Counts `bytes` more, or says they'd be too many.
    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), String> {
        let used = self.used.saturating_add(bytes);
        if used > self.limit {
            return Err(too_large(self.limit));
        }
        self.used = used;
        Ok(())
    }
}

// `mesh-io` has only resources, but every imported interface gets a trait.
impl Host for State {}

/// One of a plugin's mesh formats, registered like the app's own.
pub(crate) struct WasmMeshFormat {
    info: crate::registry::FormatSpec,
    /// `info.extensions`, as the trait hands them out (see `WasmFormat`).
    extensions: Vec<&'static str>,
    template: Arc<Template>,
}

impl WasmMeshFormat {
    /// `None` (and a log line) if the format can't be used: it reads and
    /// writes nothing, or has no extension to save with.
    pub(crate) fn new(info: crate::registry::FormatSpec, template: Arc<Template>) -> Option<Self> {
        let extensions = crate::format::extensions(&info.extensions);
        if extensions.is_empty() || !(info.reads || info.writes) {
            log::warn!(
                "{}: mesh format {} has no extension, or reads and writes nothing",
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

impl MeshFormat for WasmMeshFormat {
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
            .unwrap_or_else(|| sniff(&self.template, Kind::Meshes, &self.info.id, data))
    }

    fn can_read(&self) -> bool {
        self.info.reads
    }

    fn can_write(&self) -> bool {
        self.info.writes
    }

    fn writes_y_up(&self) -> bool {
        self.info.y_up
    }

    /// Without the file's path, there are no files to fetch. Copies `data`:
    /// the app calls [`Self::read_from`].
    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<MeshFile, String> {
        self.read_from(None, Arc::new(data.to_vec()), resolve)
    }

    /// The app's `_resolve` isn't used: the plugin fetches files from
    /// `path`'s folder alone (see `files.rs`). The call owns the file, as
    /// `WasmFormat::read_from`'s.
    #[cfg(wcmp)]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<MeshFile, String> {
        let call = crate::call::Call::ReadMesh {
            format: self.info.id.clone(),
            path: path.map(Path::to_path_buf),
            data,
        };
        self.template.call(call, None)?.into_mesh()
    }

    #[cfg(not(wcmp))]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<MeshFile, String> {
        let limits = &self.template.limits;
        (self.template).formats_call(limits.file_time, |guest, store| {
            read_mesh_with(guest, store, &self.info.id, path, data, limits.host_memory)
        })
    }

    /// The call owns the scene (`Arc`s of its meshes, copying nothing).
    #[cfg(wcmp)]
    fn write(&self, scene: &MeshScene, out: &mut dyn std::io::Write) -> Result<(), String> {
        let call = crate::call::Call::WriteMesh {
            format: self.info.id.clone(),
            scene: scene.clone(),
        };
        let bytes = self.template.call(call, None)?.into_bytes()?;
        out.write_all(&bytes).map_err(|e| e.to_string())
    }

    #[cfg(not(wcmp))]
    fn write(&self, scene: &MeshScene, out: &mut dyn std::io::Write) -> Result<(), String> {
        let limits = &self.template.limits;
        let bytes = (self.template).formats_call(limits.file_time, |guest, store| {
            write_mesh_with(guest, store, &self.info.id, scene, limits.host_memory)
        })?;
        out.write_all(&bytes).map_err(|e| e.to_string())
    }
}

/// Reads the mesh file `data` (at `path`, if known: the files it refers to
/// are fetched from its folder, up to `room` bytes) with format `id` of
/// `guest`.
pub(crate) fn read_mesh_with(
    guest: &Guest,
    store: &mut engine::Store<State>,
    id: &str,
    path: Option<&Path>,
    data: Arc<Vec<u8>>,
    room: usize,
) -> HostResult<MeshFile> {
    let state = store.data_mut();
    state.files = Files::new(path, room);
    let lent = state.table.push(crate::format::Source::Lent {
        name: file_name(path),
        data,
    })?;
    let builder = Builder::reading(&state.builders);
    let builder = state.table.push(builder)?;
    let (source, files) = (Resource::new_borrow(lent.rep()), Resource::new_borrow(0));
    let out = Resource::new_borrow(builder.rep());
    let result = engine::now(guest.call_read_mesh(&mut *store, id, source, out, files));
    let state = store.data_mut();
    state.table.delete(lent)?;
    let builder = state.table.delete(builder)?;
    Ok(result?.map(|()| builder.finish()))
}

/// Writes `scene` with format `id` of `guest`: the file's bytes, up to
/// `room`.
pub(crate) fn write_mesh_with(
    guest: &Guest,
    store: &mut engine::Store<State>,
    id: &str,
    scene: &MeshScene,
    room: usize,
) -> HostResult<Vec<u8>> {
    let state = store.data_mut();
    state.file = FileState::new(room);
    let scene = state.table.push(Catalog::new(scene))?;
    let (lent, output) = (Resource::new_borrow(scene.rep()), Resource::new_borrow(0));
    let result = engine::now(guest.call_write_mesh(&mut *store, id, lent, output));
    let state = store.data_mut();
    state.table.delete(scene)?;
    let file = std::mem::take(&mut state.file);
    Ok(result?.map(|()| file.output))
}
