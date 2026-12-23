//! On wcmp a plugin's formats' and jobs' calls are values ([`Call`]), run on
//! its side instance ([`Call::run`]): on the page's thread (`side.rs`), or in
//! the threaded web build on a worker apart (`lane.rs`), which gets them,
//! and gives back what they came to ([`Return`]), as bytes (`wire.rs`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[cfg(wire)]
use gw_plugin_api::ActiveObject;
use gw_plugin_api::SplatFile;
use gw_plugin_api::gw_core::mesh::{MeshFile, MeshScene};
use gw_plugin_api::gw_core::{Snapshot, SplatCloud};

use crate::bindings::exports::gausswerk::plugin::formats;
#[cfg(wire)]
use crate::bindings::gausswerk::plugin::types::ObjectRef;
use crate::edit::Labeled;
use crate::engine::{HostResult, Store};
#[cfg(wire)]
use crate::host::Copied;
use crate::host::{Seen, State};
use crate::job::Reporting;
use crate::side::Side;
#[cfg(wire)]
use crate::wire::{In, Out, Result as WireResult, Wire, wire};
use crate::{Action, Limits};

/// A call to a plugin's formats or jobs, with what it reads.
pub(crate) enum Call {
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
        seen: Seen,
        doc: JobDoc,
    },
}

/// The document a job reads.
pub(crate) struct JobDoc {
    /// It reads the higher SH coefficients.
    pub sh_rest: bool,
    pub splats: JobSplats,
}

/// A job's document, its splats with what the rest of it comes to.
pub(crate) enum JobSplats {
    /// The app's, on its side.
    Shared(Snapshot),
    /// What the job reads of it, on a worker apart.
    #[cfg(wire)]
    Copied(Box<Copied>),
}

/// What a [`Call`] came to.
pub(crate) enum Return {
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
            _ => Some(limits.file_time),
        }
    }

    /// Runs it on `side`, which may hold `room` bytes for the plugin, with
    /// a job's progress going to `reporting`.
    pub(crate) fn run(
        self,
        side: &mut Side,
        room: usize,
        reporting: Option<Reporting>,
    ) -> HostResult<Return> {
        Ok(match self {
            Self::Read { format, path, data } => with_formats(side, |guest, store| {
                crate::format::read_with(guest, store, &format, path.as_deref(), &data, room)
            })?
            .map(Return::Splats),
            Self::Write {
                format,
                cloud,
                antialiased,
            } => with_formats(side, |guest, store| {
                crate::format::write_with(guest, store, &format, &cloud, antialiased, room)
            })?
            .map(Return::Bytes),
            Self::ReadMesh { format, path, data } => with_formats(side, |guest, store| {
                crate::mesh::read_mesh_with(guest, store, &format, path.as_deref(), &data, room)
            })?
            // It has no splats: the contract's builder takes none.
            .map(|file| Return::Mesh(file.scene, file.left_out)),
            Self::WriteMesh { format, scene } => with_formats(side, |guest, store| {
                crate::mesh::write_mesh_with(guest, store, &format, &scene, room)
            })?
            .map(Return::Bytes),
            Self::Job {
                job,
                input,
                seen,
                doc,
            } => crate::job::run_on(side, &job, &input, seen, &doc, reporting)?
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

/// The encodings of calls and what they come to, for a worker apart.
#[cfg(wire)]
mod encodings {
    use gw_plugin_api::Message;

    use super::*;
    use crate::Shader;

    wire!(enum Call {
        0 Read { format, path, data },
        1 Write { format, cloud, antialiased },
        2 ReadMesh { format, path, data },
        3 WriteMesh { format, scene },
        4 Job { job, input, seen, doc },
    });
    wire!(struct Seen { active, view });
    wire!(struct ObjectRef { kind, at });

    impl Wire for ActiveObject {
        fn put(&self, out: &mut Out) {
            out.put(&crate::object::to_wit(*self));
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            // A kind this host can't name back is no object the job can ask
            // about: the scene.
            Ok(crate::object::from_wit(&input.get()?).unwrap_or(Self::Scene))
        }
    }

    impl Wire for JobDoc {
        fn put(&self, out: &mut Out) {
            out.put(&self.sh_rest);
            match &self.splats {
                JobSplats::Shared(doc) => Copied::put(out, doc, self.sh_rest),
                JobSplats::Copied(_) => unreachable!("a document crosses once"),
            }
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            Ok(Self {
                sh_rest: input.get()?,
                splats: JobSplats::Copied(Box::new(Copied::get(input)?)),
            })
        }
    }

    wire!(enum Return {
        0 Splats(file),
        1 Bytes(bytes),
        2 Mesh(scene, left_out),
        3 Job(actions, edits, result),
    });
    wire!(struct SplatFile { cloud, antialiased });
    wire!(enum Action {
        0 SelectByFilter(shader, mode, label),
        1 SetSplatColors(shader),
        2 Status(message),
        3 Warn(message),
    });
    wire!(struct Message { text, details });

    impl Wire for Shader {
        fn put(&self, out: &mut Out) {
            out.put(&self.source);
            let params = self.params.iter().map(|&(a, b, c, d)| [a, b, c, d]);
            out.put(&params.collect::<Vec<_>>());
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            let source = input.get()?;
            let params: Vec<[f32; 4]> = input.get()?;
            Ok(Self {
                source,
                params: params.into_iter().map(<_>::from).collect(),
            })
        }
    }
}

/// `call` as it would reach a worker apart, read back: natively (the tests
/// on wcmp) every call goes through the encoding, so the tests cover it.
#[cfg(all(wire, not(target_arch = "wasm32")))]
pub(crate) fn through_wire(call: Call) -> Result<Call, String> {
    crate::wire::decode(&crate::wire::encode(&call))
        .map_err(|why| format!("a call didn't come back: {why}"))
}

/// What a call came to, as it would come back from a worker apart.
#[cfg(all(wire, not(target_arch = "wasm32")))]
pub(crate) fn back_through_wire(made: Return) -> Result<Return, String> {
    crate::wire::decode(&crate::wire::encode(&made))
        .map_err(|why| format!("a call's result didn't come back: {why}"))
}
