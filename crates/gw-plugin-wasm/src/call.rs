//! On wcmp a plugin's formats' and jobs' calls are values ([`Call`]), run on
//! its side instance ([`Call::run`]): on the page's thread (`side.rs`), or in
//! the threaded web build on a worker apart (`lane.rs`), which gets them,
//! and gives back what they came to ([`Return`]), as bytes (`wire.rs`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::SplatFile;
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::gw_core::{Snapshot, SplatCloud};
#[cfg(wire)]
use gw_plugin_api::{ActiveObject, glam};

use crate::bindings::exports::gausswerk::plugin::formats;
#[cfg(wire)]
use crate::bindings::gausswerk::plugin::types::ObjectRef;
use crate::edit::Labeled;
use crate::engine::{self, Store};
#[cfg(wire)]
use crate::host::Copied;
use crate::host::{Seen, State};
use crate::job::Reporting;
use crate::side::Side;
#[cfg(wire)]
use crate::wire::{In, Out, Result as WireResult, Wire, get_cloud, put_cloud};
use crate::{Action, Limits};

/// A call to a plugin's formats or jobs, with what it reads.
pub(crate) enum Call {
    /// Reads the splat file `data` with `format`.
    Read {
        format: String,
        data: Arc<Vec<u8>>,
    },
    Write {
        format: String,
        cloud: Arc<SplatCloud>,
        antialiased: bool,
    },
    ReadMesh {
        format: String,
        /// Where the file is, if known, for the files it refers to.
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
        /// It reads the higher SH coefficients.
        sh_rest: bool,
        /// What the app says about the scene.
        seen: Seen,
        doc: JobDoc,
    },
}

/// The document a job reads.
pub(crate) enum JobDoc {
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
    Mesh(MeshScene),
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
    ) -> engine::Result<Result<Return, String>> {
        Ok(match self {
            Self::Read { format, data } => with_formats(side, |guest, store| {
                crate::format::read_with(guest, store, &format, &data, room)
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
            .map(Return::Mesh),
            Self::WriteMesh { format, scene } => with_formats(side, |guest, store| {
                crate::mesh::write_mesh_with(guest, store, &format, &scene, room)
            })?
            .map(Return::Bytes),
            Self::Job {
                job,
                input,
                sh_rest,
                seen,
                doc,
            } => crate::job::run_on(side, &job, &input, sh_rest, seen, &doc, reporting)?
                .map(|(actions, edits, result)| Return::Job(actions, edits, result)),
        })
    }
}

/// `f` with `side`'s `formats` exports and its store.
fn with_formats<R>(
    side: &mut Side,
    f: impl FnOnce(&formats::Guest, &mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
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

    pub(crate) fn into_mesh(self) -> Result<MeshScene, String> {
        match self {
            Self::Mesh(scene) => Ok(scene),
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
    use std::path::Path;

    use gw_plugin_api::gw_core::SelectionMode;

    use super::*;
    use crate::Shader;

    impl Wire for Call {
        fn put(&self, out: &mut Out) {
            match self {
                Self::Read { format, data } => {
                    out.u8(0);
                    out.str(format);
                    out.pod(data);
                }
                Self::Write {
                    format,
                    cloud,
                    antialiased,
                } => {
                    out.u8(1);
                    out.str(format);
                    put_cloud(out, cloud, true);
                    out.bool(*antialiased);
                }
                Self::ReadMesh { format, path, data } => {
                    out.u8(2);
                    out.str(format);
                    out.some(path.as_ref(), |out, path| {
                        out.str(&path.to_string_lossy());
                    });
                    out.pod(data);
                }
                Self::WriteMesh { format, scene } => {
                    out.u8(3);
                    out.str(format);
                    out.put(scene);
                }
                Self::Job {
                    job,
                    input,
                    sh_rest,
                    seen,
                    doc,
                } => {
                    out.u8(4);
                    out.str(job);
                    out.pod(input);
                    out.bool(*sh_rest);
                    out.pod(&seen.up.to_array());
                    let active = crate::object::to_wit(seen.active);
                    out.str(&active.kind);
                    out.pod(&active.at);
                    match doc {
                        JobDoc::Shared(doc) => Copied::put_snapshot(out, doc, *sh_rest),
                        JobDoc::Copied(doc) => out.put(&**doc),
                    }
                }
            }
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            Ok(match input.u8()? {
                0 => Self::Read {
                    format: input.str()?,
                    data: Arc::new(input.pod()?),
                },
                1 => Self::Write {
                    format: input.str()?,
                    cloud: Arc::new(get_cloud(input, false)?),
                    antialiased: input.bool()?,
                },
                2 => Self::ReadMesh {
                    format: input.str()?,
                    path: input.some(|input| Ok(Path::new(&input.str()?).to_path_buf()))?,
                    data: Arc::new(input.pod()?),
                },
                3 => Self::WriteMesh {
                    format: input.str()?,
                    scene: input.get()?,
                },
                4 => Self::Job {
                    job: input.str()?,
                    input: input.pod()?,
                    sh_rest: input.bool()?,
                    seen: Seen {
                        up: match input.pod::<f32>()?[..] {
                            [x, y, z] => glam::Vec3::new(x, y, z),
                            _ => return Err("an up direction of other than 3 numbers".into()),
                        },
                        // A kind this host can't name back is no object the
                        // job can ask about: the scene.
                        active: crate::object::from_wit(&ObjectRef {
                            kind: input.str()?,
                            at: input.pod()?,
                        })
                        .unwrap_or(ActiveObject::Scene),
                    },
                    doc: JobDoc::Copied(Box::new(input.get()?)),
                },
                n => return Err(format!("call {n}")),
            })
        }
    }

    impl Wire for Return {
        fn put(&self, out: &mut Out) {
            match self {
                Self::Splats(file) => {
                    out.u8(0);
                    put_cloud(out, &file.cloud, true);
                    out.bool(file.antialiased);
                }
                Self::Bytes(bytes) => {
                    out.u8(1);
                    out.pod(bytes);
                }
                Self::Mesh(scene) => {
                    out.u8(2);
                    out.put(scene);
                }
                Self::Job(actions, edits, result) => {
                    out.u8(3);
                    out.put(actions);
                    out.put(edits);
                    out.pod(result);
                }
            }
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            Ok(match input.u8()? {
                0 => Self::Splats(SplatFile {
                    cloud: get_cloud(input, false)?,
                    antialiased: input.bool()?,
                }),
                1 => Self::Bytes(input.pod()?),
                2 => Self::Mesh(input.get()?),
                3 => Self::Job(input.get()?, input.get()?, input.pod()?),
                n => return Err(format!("result {n}")),
            })
        }
    }

    fn mode(m: SelectionMode) -> u8 {
        match m {
            SelectionMode::Set => 0,
            SelectionMode::Add => 1,
            SelectionMode::Subtract => 2,
            SelectionMode::Intersect => 3,
        }
    }

    fn get_mode(input: &mut In<'_>) -> WireResult<SelectionMode> {
        Ok(match input.u8()? {
            0 => SelectionMode::Set,
            1 => SelectionMode::Add,
            2 => SelectionMode::Subtract,
            3 => SelectionMode::Intersect,
            n => return Err(format!("selection mode {n}")),
        })
    }

    impl Wire for Shader {
        fn put(&self, out: &mut Out) {
            out.str(&self.source);
            let params: Vec<[f32; 4]> = self
                .params
                .iter()
                .map(|&(a, b, c, d)| [a, b, c, d])
                .collect();
            out.pod(&params);
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            let source = input.str()?;
            let params: Vec<[f32; 4]> = input.pod()?;
            Ok(Self {
                source,
                params: params
                    .into_iter()
                    .map(|[a, b, c, d]| (a, b, c, d))
                    .collect(),
            })
        }
    }

    impl Wire for Action {
        fn put(&self, out: &mut Out) {
            match self {
                Self::SelectByFilter(shader, m, label) => {
                    out.u8(1);
                    out.put(shader);
                    out.u8(mode(*m));
                    out.str(label);
                }
                Self::SetSplatColors(shader) => {
                    out.u8(2);
                    out.some(shader.as_ref(), Out::put);
                }
                Self::Status(message) => {
                    out.u8(3);
                    out.str(message);
                }
            }
        }

        fn get(input: &mut In<'_>) -> WireResult<Self> {
            Ok(match input.u8()? {
                1 => Self::SelectByFilter(input.get()?, get_mode(input)?, input.str()?),
                2 => Self::SetSplatColors(input.some(In::get)?),
                3 => Self::Status(input.str()?),
                n => return Err(format!("action {n}")),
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
