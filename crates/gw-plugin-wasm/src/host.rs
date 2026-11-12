//! What a plugin's store holds, and the functions the plugin may call back
//! into: the `host` interface of `wit/gausswerk.wit`.

use crate::engine::{Resource, ResourceTable, format_err};
use gw_plugin_api::glam;
use gw_plugin_api::gw_core::Snapshot;
#[cfg(not(wcmp))]
use wasmtime::StoreLimits;
#[cfg(not(wcmp))]
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::bindings::gausswerk::plugin::host::{Host, HostDocument};
use crate::bindings::gausswerk::plugin::types;
use crate::edit::EditState;
use crate::engine;
use crate::files::Files;
use crate::format::FileState;
use crate::job::JobState;
use crate::mesh::MeshState;
use crate::tool::ToolState;

// The document lent to the plugin while one of its functions runs.
//
// A `Store<T>` must own its data (`T: 'static`), so it can't hold the
// `&Document` the menu item is handed for one frame. Instead the call is
// made inside `DOCUMENT.set(doc, ..)`, which lends the reference to this
// thread until the closure returns; the host functions below, which run on
// the same thread during the call, read it with `DOCUMENT.with`. Outside a
// call there is no document, and the borrow checker still sees the
// reference end with `set`.
//
// It's a `Snapshot`, which a `&Document` coerces to: a job lends the one it
// was started with, and a call on another thread will lend its own.
scoped_tls::scoped_thread_local!(pub(crate) static DOCUMENT: Snapshot);

/// The host's side of a `document` handle. Plugins only ever get borrowed
/// handles (`borrow<document>`), which name whatever [`DOCUMENT`] is lent.
pub struct LentDocument;

/// A plugin's store data: everything its calls into the host can reach.
pub(crate) struct State {
    /// The plugin's file name, to tag its log lines.
    pub name: String,
    /// WASI, granting nothing but stderr. On wcmp `wasi.rs` stands in.
    #[cfg(not(wcmp))]
    pub wasi: WasiCtx,
    /// Its stderr, logged a line at a time.
    #[cfg(wcmp)]
    pub stderr: crate::wasi::StderrLines,
    pub table: ResourceTable,
    /// The memory limit. wcmp has none yet.
    #[cfg(not(wcmp))]
    pub limits: StoreLimits,
    /// What a format's call reads into or writes (see `format.rs`).
    pub file: FileState,
    /// What a mesh format's call reads into or writes (see `mesh.rs`).
    pub mesh: MeshState,
    /// The files a mesh format's read may fetch (see `files.rs`).
    pub files: Files,
    /// A job asked for, or the one running (see `job.rs`).
    pub job: JobState,
    /// The edits asked for in this call (see `edit.rs`).
    pub edit: EditState,
    /// The picks and preview a tool asked for in this call (see `tool.rs`).
    pub tool: ToolState,
}

#[cfg(not(wcmp))]
impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// `f` with the lent document, or a trap if there is none (a handle used
/// outside the call it was lent for).
pub(crate) fn with_document<R>(f: impl FnOnce(&Snapshot) -> R) -> engine::Result<R> {
    if DOCUMENT.is_set() {
        Ok(DOCUMENT.with(f))
    } else {
        Err(format_err!("the document is only lent during a call"))
    }
}

/// One number for a state of the document: its id (a small counter, one
/// per document opened) in the top bits, so it also changes with the file.
pub(crate) fn revision(doc: &Snapshot) -> u64 {
    (doc.id().0 << 40) ^ doc.revision()
}

/// `start..start + count`, clamped to `len`.
pub(crate) fn span(start: u32, count: u32, len: usize) -> std::ops::Range<usize> {
    let start = (start as usize).min(len);
    start..start.saturating_add(count as usize).min(len)
}

// `types` has no functions, but every imported interface gets a trait.
impl types::Host for State {}

impl Host for State {
    fn log(&mut self, message: String) -> engine::Result<()> {
        log::info!("[{}] {message}", self.name);
        Ok(())
    }
}

impl HostDocument for State {
    fn splat_count(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.splats().len() as u32)
    }

    fn positions(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let positions = &doc.splats().positions;
            positions[span(start, count, positions.len())]
                .as_flattened()
                .to_vec()
        })
    }

    fn world_positions(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let positions = &doc.splats().positions;
            let span = span(start, count, positions.len());
            // Splats come in runs of one layer: its matrix is kept until the
            // layer changes.
            let mut layer = None;
            let mut matrix = glam::Mat4::IDENTITY;
            let mut out = Vec::with_capacity(span.len() * 3);
            for i in span {
                let l = doc.layer_of()[i] as usize;
                if layer != Some(l) {
                    layer = Some(l);
                    matrix = doc.layer_matrix(l);
                }
                let p = matrix.transform_point3(positions[i].into());
                out.extend(p.to_array());
            }
            out
        })
    }

    fn opacities(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let opacities = &doc.splats().opacities;
            opacities[span(start, count, opacities.len())].to_vec()
        })
    }

    fn colors(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let dc = &doc.splats().sh_dc;
            dc[span(start, count, dc.len())].as_flattened().to_vec()
        })
    }

    fn selectable(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<bool>> {
        with_document(|doc| {
            span(start, count, doc.states().len())
                .map(|i| doc.is_selectable(i))
                .collect()
        })
    }

    fn selected_count(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.selected_count() as u32)
    }

    fn revision(&mut self, _: Resource<LentDocument>) -> engine::Result<u64> {
        with_document(revision)
    }

    fn selected(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<bool>> {
        with_document(|doc| {
            span(start, count, doc.states().len())
                .map(|i| doc.is_selected(i))
                .collect()
        })
    }

    fn scales(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let scales = &doc.splats().scales;
            scales[span(start, count, scales.len())]
                .as_flattened()
                .to_vec()
        })
    }

    fn rotations(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let rotations = &doc.splats().rotations;
            rotations[span(start, count, rotations.len())]
                .as_flattened()
                .to_vec()
        })
    }

    fn sh_rest_count(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.splats().sh_rest_count as u32)
    }

    fn sh_rest(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        // A job that didn't ask for them reads none (see `job-options`).
        if !self.job.reads_sh_rest() {
            return Ok(Vec::new());
        }
        with_document(|doc| {
            let cloud = doc.splats();
            let n = cloud.sh_rest_count;
            // A job's copy made without them keeps the count but no values
            // (see `job::snapshot`): there are none to read.
            if cloud.sh_rest.len() != cloud.len() * n {
                return Vec::new();
            }
            // Each splat's are together, as `set-splats` takes them.
            let span = span(start, count, cloud.len());
            cloud.sh_rest[span.start * n..span.end * n].to_vec()
        })
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentDocument>) -> engine::Result<()> {
        Ok(())
    }
}
