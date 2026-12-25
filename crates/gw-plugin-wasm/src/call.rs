//! On wcmp a plugin's formats' and jobs' calls are values ([`Call`]), run on
//! its side instance ([`Call::run`]): on the web on the plugin's worker for
//! them (`lane.rs`), which they're sent to, and which hands back what they
//! came to ([`Return`]); natively, for the tests, in place (`side.rs`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::SplatFile;
use gw_plugin_api::gw_core::mesh::{MeshFile, MeshScene};
use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::gw_core::{Snapshot, SplatCloud};

use crate::bindings::exports::gausswerk::plugin::formats;
use crate::edit::Labeled;
use crate::engine::{HostResult, Store};
use crate::files::Given;
use crate::format::Kind;
use crate::host::State;
use crate::job::Reads;
use crate::seen::Seen;
use crate::side::Side;
use crate::{Action, Limits};

/// A call to a plugin's formats or jobs, with what it reads.
pub(crate) enum Call {
    /// Asks whether the file `data` is in `format`.
    Sniff {
        kind: Kind,
        format: String,
        data: Arc<Vec<u8>>,
    },
    /// Reads the splat file `data` with `format`.
    Read {
        format: String,
        /// Where the file is, if known, for the files it refers to.
        path: Option<PathBuf>,
        data: Arc<Vec<u8>>,
    },
    Write {
        format: String,
        cloud: Arc<SplatCloud>,
        antialiased: bool,
    },
    /// As `Read`, a mesh file.
    ReadMesh {
        format: String,
        path: Option<PathBuf>,
        data: Arc<Vec<u8>>,
    },
    WriteMesh {
        format: String,
        scene: MeshScene,
    },
    /// Runs job `job` on `doc`.
    Job {
        job: String,
        input: Vec<u8>,
        /// What the app says about the scene.
        seen: Box<Seen>,
        /// What the user picked for it.
        given: BTreeMap<String, Given>,
        doc: JobDoc,
    },
}

/// The document a job reads.
pub(crate) struct JobDoc {
    pub reads: Reads,
    pub doc: Snapshot,
}

/// What a [`Call`] came to.
pub(crate) enum Return {
    /// Whether the file is in the format.
    Sniffed(bool),
    Splats(SplatFile),
    /// A file written.
    Bytes(Vec<u8>),
    /// The scene read, and [`MeshFile::left_out`].
    Mesh(MeshScene, Vec<String>),
    /// A job's actions and edits, and the result it handed back.
    Job(Vec<Action>, Vec<Labeled>, Vec<u8>),
}

impl Call {
    /// How long it may run.
    pub(crate) fn limit(&self, limits: &Limits) -> Option<Duration> {
        match self {
            Self::Job { .. } => None,
            Self::Sniff { .. } => Some(limits.time),
            _ => Some(limits.file_time),
        }
    }

    /// Runs it on `side`, which may hold `room` bytes for the plugin, with
    /// a job's going to `progress`.
    pub(crate) fn run(
        &self,
        side: &mut Side,
        room: usize,
        progress: Option<Progress>,
    ) -> HostResult<Return> {
        Ok(match self {
            Self::Sniff { kind, format, data } => with_formats(side, |guest, store| {
                crate::format::sniff_with(guest, store, *kind, format, Arc::clone(data))
            })?
            .map(Return::Sniffed),
            Self::Read { format, path, data } => with_formats(side, |guest, store| {
                crate::format::read_with(guest, store, format, path.as_deref(), data, room)
            })?
            .map(Return::Splats),
            Self::Write {
                format,
                cloud,
                antialiased,
            } => with_formats(side, |guest, store| {
                crate::format::write_with(guest, store, format, cloud, *antialiased, room)
            })?
            .map(Return::Bytes),
            Self::ReadMesh { format, path, data } => with_formats(side, |guest, store| {
                let data = Arc::clone(data);
                crate::mesh::read_mesh_with(guest, store, format, path.as_deref(), data, room)
            })?
            // It has no splats: the contract's builder takes none.
            .map(|file| Return::Mesh(file.scene, file.left_out)),
            Self::WriteMesh { format, scene } => with_formats(side, |guest, store| {
                crate::mesh::write_mesh_with(guest, store, format, scene, room)
            })?
            .map(Return::Bytes),
            Self::Job {
                job,
                input,
                seen,
                given,
                doc,
            } => crate::job::run_on(side, job, input, **seen, given, doc, progress)?
                .map(|(actions, edits, result)| Return::Job(actions, edits, result)),
        })
    }
}

/// `f` with `side`'s `formats` exports and its store.
fn with_formats<R>(
    side: &mut Side,
    f: impl FnOnce(&formats::Guest, &mut Store<State>) -> HostResult<R>,
) -> HostResult<R> {
    let Side { store, formats, .. } = side;
    match formats {
        Some(guest) => f(guest, store),
        None => Ok(Err("the plugin has no formats".into())),
    }
}

/// What a [`Return`] is not, when a call came to another.
fn unexpected() -> String {
    "the plugin's call came to something else than it asked".into()
}

impl Return {
    pub(crate) fn into_sniffed(self) -> Result<bool, String> {
        match self {
            Self::Sniffed(found) => Ok(found),
            _ => Err(unexpected()),
        }
    }

    pub(crate) fn into_splats(self) -> Result<SplatFile, String> {
        match self {
            Self::Splats(file) => Ok(file),
            _ => Err(unexpected()),
        }
    }

    pub(crate) fn into_bytes(self) -> Result<Vec<u8>, String> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            _ => Err(unexpected()),
        }
    }

    pub(crate) fn into_mesh(self) -> Result<MeshFile, String> {
        match self {
            Self::Mesh(scene, left_out) => Ok(MeshFile {
                left_out,
                ..MeshFile::new(scene)
            }),
            _ => Err(unexpected()),
        }
    }

    pub(crate) fn into_job(self) -> Result<crate::job::Asked, String> {
        match self {
            Self::Job(actions, edits, result) => Ok((actions, edits, result)),
            _ => Err(unexpected()),
        }
    }
}
