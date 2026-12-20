//! What a plugin's store holds, and the functions the plugin may call back
//! into: the `host` interface of `wit/gausswerk.wit`.

use gw_plugin_api::gw_core::lighting::LightingSettings;
use gw_plugin_api::gw_core::measure::Measurement;
use gw_plugin_api::gw_core::plugin_data::PluginData;
use gw_plugin_api::gw_core::{Base, LayerContent, Snapshot, SplatCloud, SplatState};
use gw_plugin_api::{ActiveObject, glam};
#[cfg(not(wcmp))]
use wasmtime::StoreLimits;

use crate::bindings::gausswerk::plugin::host::{
    Host, HostAppEvent, HostDocument, HostLayer, LayerKind, Measurement as WitMeasurement,
    SettingValue, SplatState as States,
};
use crate::bindings::gausswerk::plugin::types::ObjectRef;
use crate::edit::EditState;
use crate::engine;
use crate::engine::{Resource, ResourceTable, format_err};
use crate::files::Files;
use crate::format::FileState;
use crate::job::JobState;
use crate::mesh::MeshState;
use crate::tool::ToolState;

// The document lent to the plugin while one of its functions runs.
//
// A `Store<T>` must own its data (`T: 'static`), so it can't hold a borrowed
// document. Instead the call is made inside `DOCUMENT.set(doc, ..)`, which
// lends the reference to this thread until the closure returns; the host
// functions below, which run on the same thread during the call, read it with
// `DOCUMENT.with`. Outside a call there is no document, and the borrow checker
// still sees the reference end with `set`.
//
// It's a `Snapshot`: each call and job lends the one it took.
scoped_tls::scoped_thread_local!(pub(crate) static DOCUMENT: Snapshot);

// Or, for a job on a worker apart (`lane.rs`), what it reads of one, copied
// there.
#[cfg(wire)]
scoped_tls::scoped_thread_local!(pub(crate) static COPIED: Copied);

/// The document lent to a call, with what the app says about the scene
/// besides.
#[derive(Clone)]
pub(crate) struct Lent {
    pub doc: Snapshot,
    pub seen: Seen,
}

/// What the app says about the scene besides the document: its state of
/// the editor rather than of the scene, lent to calls and jobs with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seen {
    /// The scene's up direction, from the app's up axis.
    pub up: glam::Vec3,
    pub active: ActiveObject,
}

impl Default for Seen {
    fn default() -> Self {
        Self {
            up: glam::Vec3::Y,
            active: ActiveObject::Scene,
        }
    }
}

/// What a plugin reads of the document lent to it: a [`Snapshot`] of the
/// app's, or a `Copied` one.
pub(crate) trait Doc {
    fn splats(&self) -> &SplatCloud;
    /// Each splat's layer.
    fn layer_of(&self) -> &[u16];
    fn layer_matrix(&self, layer: usize) -> glam::Mat4;
    fn is_selectable(&self, i: usize) -> bool;
    fn is_selected(&self, i: usize) -> bool;
    fn selected_count(&self) -> usize;
    /// See [`revision`].
    fn tag(&self) -> u64;
    /// Splat `i`'s state flags, as [`SplatState::bits`].
    fn state_bits(&self, i: usize) -> u8;
    fn layer_facts(&self) -> Vec<LayerFacts>;
    fn active_layer(&self) -> usize;
    /// The layers' indices, bottom to top.
    fn layer_order(&self) -> Vec<u32>;
    fn units_per_meter(&self) -> Option<f32>;
    /// The scene's plugin data (`None`), or layer `layer`'s.
    fn plugin_data(&self, layer: Option<usize>) -> Option<&PluginData>;
    fn lighting(&self) -> &LightingSettings;
    fn measurements(&self) -> &[Measurement];
}

/// What a plugin reads of a layer besides its transform.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerFacts {
    pub name: String,
    pub meshes: bool,
    pub visible: bool,
    pub removed: bool,
    /// It has a crop that is on.
    pub cropped: bool,
    pub plugin_data: PluginData,
}

/// `doc`'s layers' facts.
fn facts_of(doc: &Snapshot) -> Vec<LayerFacts> {
    doc.layers()
        .iter()
        .map(|l| LayerFacts {
            name: l.name.clone(),
            meshes: matches!(l.content, LayerContent::Mesh(_)),
            visible: l.visible,
            removed: l.removed,
            cropped: l.crop.as_ref().is_some_and(|c| c.is_on()),
            plugin_data: l.plugin_data.clone(),
        })
        .collect()
}

impl Doc for Snapshot {
    fn splats(&self) -> &SplatCloud {
        Snapshot::splats(self)
    }

    fn layer_of(&self) -> &[u16] {
        Snapshot::layer_of(self)
    }

    fn layer_matrix(&self, layer: usize) -> glam::Mat4 {
        Snapshot::layer_matrix(self, layer)
    }

    fn is_selectable(&self, i: usize) -> bool {
        Snapshot::is_selectable(self, i)
    }

    fn is_selected(&self, i: usize) -> bool {
        Snapshot::is_selected(self, i)
    }

    fn selected_count(&self) -> usize {
        Snapshot::selected_count(self)
    }

    fn tag(&self) -> u64 {
        revision(self)
    }

    fn state_bits(&self, i: usize) -> u8 {
        self.states()[i].bits()
    }

    fn layer_facts(&self) -> Vec<LayerFacts> {
        facts_of(self)
    }

    fn active_layer(&self) -> usize {
        Snapshot::active_layer(self)
    }

    fn layer_order(&self) -> Vec<u32> {
        Snapshot::layer_order(self)
            .iter()
            .map(|&l| l as u32)
            .collect()
    }

    fn units_per_meter(&self) -> Option<f32> {
        Snapshot::units_per_meter(self)
    }

    fn plugin_data(&self, layer: Option<usize>) -> Option<&PluginData> {
        match layer {
            None => Some(Snapshot::plugin_data(self)),
            Some(l) => self.layers().get(l).map(|l| &l.plugin_data),
        }
    }

    fn lighting(&self) -> &LightingSettings {
        Snapshot::lighting(self)
    }

    fn measurements(&self) -> &[Measurement] {
        Snapshot::measurements(self)
    }
}

/// What a job reads of a document, copied to a worker apart in the
/// threaded web build: its splats, and what the rest of the document (its
/// layers, their transforms, crops and visibility) comes to for each.
#[cfg(wire)]
pub(crate) struct Copied {
    splats: SplatCloud,
    layer_of: Vec<u16>,
    matrices: Vec<glam::Mat4>,
    /// Per splat: [`SELECTABLE`], [`SELECTED`] (only if selectable).
    flags: Vec<u8>,
    selected: usize,
    tag: u64,
    /// Per splat, as [`SplatState::bits`].
    states: Vec<u8>,
    layers: Vec<LayerFacts>,
    active_layer: u32,
    layer_order: Vec<u32>,
    units_per_meter: Option<f32>,
    plugin_data: PluginData,
    lighting: LightingSettings,
    measurements: Vec<Measurement>,
}

#[cfg(wire)]
fn put_data(out: &mut crate::wire::Out, data: &PluginData) {
    out.len(data.len());
    for (key, value) in data {
        out.str(key);
        out.str(value);
    }
}

#[cfg(wire)]
fn get_data(input: &mut crate::wire::In<'_>) -> crate::wire::Result<PluginData> {
    let n = input.len()?;
    (0..n).map(|_| Ok((input.str()?, input.str()?))).collect()
}

#[cfg(wire)]
fn put_layers(out: &mut crate::wire::Out, layers: &[LayerFacts]) {
    out.len(layers.len());
    for l in layers {
        out.str(&l.name);
        out.bool(l.meshes);
        out.bool(l.visible);
        out.bool(l.removed);
        out.bool(l.cropped);
        put_data(out, &l.plugin_data);
    }
}

#[cfg(wire)]
fn get_layers(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Vec<LayerFacts>> {
    let n = input.len()?;
    (0..n)
        .map(|_| {
            Ok(LayerFacts {
                name: input.str()?,
                meshes: input.bool()?,
                visible: input.bool()?,
                removed: input.bool()?,
                cropped: input.bool()?,
                plugin_data: get_data(input)?,
            })
        })
        .collect()
}

/// The lighting and the measurements.
#[cfg(wire)]
fn put_scene(
    out: &mut crate::wire::Out,
    lighting: &LightingSettings,
    measurements: &[Measurement],
) {
    put_lighting(out, lighting);
    out.len(measurements.len());
    for m in measurements {
        crate::measure::put(out, m);
    }
}

/// The lighting as JSON, as projects save it: its fields cross without a
/// line here for each.
#[cfg(wire)]
pub(crate) fn put_lighting(out: &mut crate::wire::Out, lighting: &LightingSettings) {
    out.str(&serde_json::to_string(lighting).expect("lighting is plain data"));
}

#[cfg(wire)]
pub(crate) fn get_lighting(
    input: &mut crate::wire::In<'_>,
) -> crate::wire::Result<LightingSettings> {
    serde_json::from_str(&input.str()?).map_err(|e| format!("lighting: {e}"))
}

#[cfg(wire)]
const SELECTABLE: u8 = 1;
#[cfg(wire)]
const SELECTED: u8 = 2;

#[cfg(wire)]
impl Copied {
    /// Writes what a [`Copied`] of `doc` holds; with `sh_rest`, the higher
    /// SH coefficients too (else only their count). Works out each splat's
    /// flags, on this thread.
    pub(crate) fn put_snapshot(out: &mut crate::wire::Out, doc: &Snapshot, sh_rest: bool) {
        crate::wire::put_cloud(out, doc.splats(), sh_rest);
        out.pod(doc.layer_of());
        let matrices: Vec<[f32; 16]> = (0..doc.layers().len())
            .map(|l| doc.layer_matrix(l).to_cols_array())
            .collect();
        out.pod(&matrices);
        let flags: Vec<u8> = (0..doc.states().len())
            .map(|i| match doc.is_selectable(i) {
                true if doc.states()[i].is_selected() => SELECTABLE | SELECTED,
                true => SELECTABLE,
                false => 0,
            })
            .collect();
        out.len(flags.iter().filter(|&&f| f & SELECTED != 0).count());
        out.pod(&flags);
        out.u64(revision(doc));
        // A `SplatState` is its byte (`repr(transparent)`).
        out.pod(doc.states());
        put_layers(out, &facts_of(doc));
        out.u32(doc.active_layer() as u32);
        out.pod(&Doc::layer_order(doc));
        out.some(doc.units_per_meter().as_ref(), |out, u| out.f32(*u));
        put_data(out, doc.plugin_data());
        put_scene(out, Doc::lighting(doc), Doc::measurements(doc));
    }
}

#[cfg(wire)]
impl crate::wire::Wire for Copied {
    fn put(&self, out: &mut crate::wire::Out) {
        crate::wire::put_cloud(out, &self.splats, true);
        out.pod(&self.layer_of);
        let matrices: Vec<[f32; 16]> = self.matrices.iter().map(|m| m.to_cols_array()).collect();
        out.pod(&matrices);
        out.len(self.selected);
        out.pod(&self.flags);
        out.u64(self.tag);
        out.pod(&self.states);
        put_layers(out, &self.layers);
        out.u32(self.active_layer);
        out.pod(&self.layer_order);
        out.some(self.units_per_meter.as_ref(), |out, u| out.f32(*u));
        put_data(out, &self.plugin_data);
        put_scene(out, &self.lighting, &self.measurements);
    }

    fn get(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Self> {
        let splats = crate::wire::get_cloud(input, true)?;
        let layer_of: Vec<u16> = input.pod()?;
        let matrices: Vec<[f32; 16]> = input.pod()?;
        let selected = input.len()?;
        let flags: Vec<u8> = input.pod()?;
        let tag = input.u64()?;
        let states: Vec<u8> = input.pod()?;
        let layers = get_layers(input)?;
        let active_layer = input.u32()?;
        let layer_order: Vec<u32> = input.pod()?;
        let units_per_meter = input.some(crate::wire::In::f32)?;
        let plugin_data = get_data(input)?;
        let lighting = get_lighting(input)?;
        let measurements = (0..input.len()?)
            .map(|_| crate::measure::get(input))
            .collect::<crate::wire::Result<_>>()?;
        let n = splats.len();
        if layer_of.len() != n || flags.len() != n || states.len() != n {
            return Err("a document whose splats and states don't agree".into());
        }
        if layers.len() != matrices.len() || active_layer as usize >= layers.len().max(1) {
            return Err("a document whose layers don't agree".into());
        }
        let mut ordered = layer_order.clone();
        ordered.sort_unstable();
        if !ordered.iter().copied().eq(0..layers.len() as u32) {
            return Err("a document whose layer order doesn't list each layer once".into());
        }
        if layer_of.iter().any(|&l| l as usize >= matrices.len()) {
            return Err("a document with splats in layers it hasn't".into());
        }
        Ok(Self {
            splats,
            layer_of,
            matrices: matrices.iter().map(glam::Mat4::from_cols_array).collect(),
            flags,
            selected,
            tag,
            states,
            layers,
            active_layer,
            layer_order,
            units_per_meter,
            plugin_data,
            lighting,
            measurements,
        })
    }
}

#[cfg(wire)]
impl Doc for Copied {
    fn splats(&self) -> &SplatCloud {
        &self.splats
    }

    fn layer_of(&self) -> &[u16] {
        &self.layer_of
    }

    fn layer_matrix(&self, layer: usize) -> glam::Mat4 {
        self.matrices[layer]
    }

    fn is_selectable(&self, i: usize) -> bool {
        self.flags[i] & SELECTABLE != 0
    }

    fn is_selected(&self, i: usize) -> bool {
        self.flags[i] & SELECTED != 0
    }

    fn selected_count(&self) -> usize {
        self.selected
    }

    fn tag(&self) -> u64 {
        self.tag
    }

    fn state_bits(&self, i: usize) -> u8 {
        self.states[i]
    }

    fn layer_facts(&self) -> Vec<LayerFacts> {
        self.layers.clone()
    }

    fn active_layer(&self) -> usize {
        self.active_layer as usize
    }

    fn layer_order(&self) -> Vec<u32> {
        self.layer_order.clone()
    }

    fn units_per_meter(&self) -> Option<f32> {
        self.units_per_meter
    }

    fn plugin_data(&self, layer: Option<usize>) -> Option<&PluginData> {
        match layer {
            None => Some(&self.plugin_data),
            Some(l) => self.layers.get(l).map(|l| &l.plugin_data),
        }
    }

    fn lighting(&self) -> &LightingSettings {
        &self.lighting
    }

    fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }
}

/// The host's side of a `document` handle. Plugins only ever get borrowed
/// handles (`borrow<document>`), which name whatever [`DOCUMENT`] is lent.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentDocument;

/// A plugin's store data: everything its calls into the host can reach.
pub(crate) struct State {
    /// The plugin's file name, to tag its log lines.
    pub name: String,
    /// Its stderr, logged a line at a time (`wasi.rs` writes it).
    pub stderr: crate::stderr::StderrLines,
    pub table: ResourceTable,
    /// The memory limit; on wcmp it's written into the component instead
    /// (`memory.rs`).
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
    /// What the call asked of the app (see `app_control.rs`).
    pub app: crate::app_control::AppState,
    /// The GPU work a panel's call asked for, and the answer lent to
    /// `answered` (see `requests.rs`).
    pub requests: crate::requests::RequestState,
    /// What `register` adds, and the changes made through its handles
    /// since (see `registry.rs`).
    pub registry: crate::registry::Registering,
    /// The widgets a view draws, the event lent, the pictures kept (see
    /// `widget.rs`).
    pub ui: crate::widget::Building,
    /// The camera, input and painter lent (see `viewport.rs`).
    pub view: crate::viewport::Lent,
    /// The file a format's read is lent (see `format.rs`).
    pub source: Option<crate::format::Source>,
    /// The app event lent to `on-event`.
    pub event: Option<(String, Option<String>)>,
    /// What the app says about the scene during the call (see [`Lent`]).
    pub seen: Seen,
}

/// The host's side of a `layer` handle: its layer's index in the lent
/// document, valid as long as the document is.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentLayer;

/// The host's side of an `app-event` handle: plugins only get the borrowed
/// one lent to `on-event`, which names [`State::event`].
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentAppEvent;

impl State {
    fn app_event(&self) -> engine::Result<&(String, Option<String>)> {
        self.event
            .as_ref()
            .ok_or_else(|| format_err!("an `app-event` is only lent during `on-event`"))
    }
}

/// `f` with layer `layer`'s facts and index in the lent document.
fn with_layer<R>(
    layer: &Resource<LentLayer>,
    f: impl FnOnce(&dyn Doc, LayerFacts, usize) -> R,
) -> engine::Result<R> {
    let i = layer.rep() as usize;
    with_document(|doc| {
        let facts = doc.layer_facts().into_iter().nth(i);
        facts.map(|facts| f(doc, facts, i))
    })?
    .ok_or_else(|| format_err!("no layer {i}"))
}

impl HostLayer for State {
    fn name(&mut self, layer: Resource<LentLayer>) -> engine::Result<String> {
        with_layer(&layer, |_, facts, _| facts.name)
    }

    fn kind(&mut self, layer: Resource<LentLayer>) -> engine::Result<LayerKind> {
        with_layer(&layer, |_, facts, _| match facts.meshes {
            true => LayerKind::Meshes,
            false => LayerKind::Splats,
        })
    }

    fn kind_name(&mut self, layer: Resource<LentLayer>) -> engine::Result<String> {
        let name = with_layer(&layer, |_, facts, _| layer_kind_name(facts.meshes))?;
        Ok(name.into())
    }

    fn visible(&mut self, layer: Resource<LentLayer>) -> engine::Result<bool> {
        with_layer(&layer, |_, facts, _| facts.visible)
    }

    fn removed(&mut self, layer: Resource<LentLayer>) -> engine::Result<bool> {
        with_layer(&layer, |_, facts, _| facts.removed)
    }

    fn transform(&mut self, layer: Resource<LentLayer>) -> engine::Result<Vec<f32>> {
        with_layer(&layer, |doc, _, i| {
            doc.layer_matrix(i).to_cols_array().to_vec()
        })
    }

    fn cropped(&mut self, layer: Resource<LentLayer>) -> engine::Result<bool> {
        with_layer(&layer, |_, facts, _| facts.cropped)
    }

    // A layer handle names a layer of the lent document: nothing to free.
    fn drop(&mut self, _: Resource<LentLayer>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostAppEvent for State {
    fn kind(&mut self, _: Resource<LentAppEvent>) -> engine::Result<String> {
        Ok(self.app_event()?.0.clone())
    }

    fn name(&mut self, _: Resource<LentAppEvent>) -> engine::Result<Option<String>> {
        Ok(self.app_event()?.1.clone())
    }

    fn drop(&mut self, _: Resource<LentAppEvent>) -> engine::Result<()> {
        Ok(())
    }
}

/// `f` with the lent document, or a trap if there is none (a handle used
/// outside the call it was lent for).
pub(crate) fn with_document<R>(f: impl FnOnce(&dyn Doc) -> R) -> engine::Result<R> {
    if DOCUMENT.is_set() {
        return Ok(DOCUMENT.with(|doc| f(doc)));
    }
    #[cfg(wire)]
    if COPIED.is_set() {
        return Ok(COPIED.with(|doc| f(doc)));
    }
    Err(format_err!("the document is only lent during a call"))
}

/// The lent document as it is, which the call's edits are made against.
pub(crate) fn base() -> engine::Result<Base> {
    if DOCUMENT.is_set() {
        return Ok(DOCUMENT.with(Base::of));
    }
    Err(format_err!("the document is only lent during a call"))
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
            span(start, count, doc.splats().len())
                .map(|i| doc.is_selectable(i))
                .collect()
        })
    }

    fn selected_count(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.selected_count() as u32)
    }

    fn revision(&mut self, _: Resource<LentDocument>) -> engine::Result<u64> {
        with_document(|doc| doc.tag())
    }

    fn selected(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<bool>> {
        with_document(|doc| {
            span(start, count, doc.splats().len())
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

    fn layer_count(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.layer_facts().len() as u32)
    }

    fn layer(
        &mut self,
        _: Resource<LentDocument>,
        index: u32,
    ) -> engine::Result<Option<Resource<LentLayer>>> {
        with_document(|doc| {
            (index < doc.layer_facts().len() as u32).then(|| Resource::new_own(index))
        })
    }

    fn active_layer(&mut self, _: Resource<LentDocument>) -> engine::Result<u32> {
        with_document(|doc| doc.active_layer() as u32)
    }

    fn layer_order(&mut self, _: Resource<LentDocument>) -> engine::Result<Vec<u32>> {
        with_document(|doc| doc.layer_order())
    }

    fn layer_of(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<u32>> {
        with_document(|doc| {
            let layer_of = doc.layer_of();
            layer_of[span(start, count, layer_of.len())]
                .iter()
                .map(|&l| u32::from(l))
                .collect()
        })
    }

    fn states(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<States>> {
        with_document(|doc| {
            span(start, count, doc.splats().len())
                .map(|i| states_of(doc.state_bits(i)))
                .collect()
        })
    }

    fn units_per_meter(&mut self, _: Resource<LentDocument>) -> engine::Result<Option<f32>> {
        with_document(|doc| doc.units_per_meter())
    }

    fn up(&mut self, _: Resource<LentDocument>) -> engine::Result<(f32, f32, f32)> {
        // Only during a call, as the document's other reads.
        with_document(|_| self.seen.up.into())
    }

    fn active_object(&mut self, _: Resource<LentDocument>) -> engine::Result<ObjectRef> {
        with_document(|_| crate::object::to_wit(self.seen.active))
    }

    fn plugin_data(
        &mut self,
        _: Resource<LentDocument>,
        key: String,
        layer: Option<u32>,
    ) -> engine::Result<Option<String>> {
        with_document(|doc| {
            doc.plugin_data(layer.map(|l| l as usize))
                .and_then(|data| data.get(&key).cloned())
        })
    }

    fn measurements(&mut self, _: Resource<LentDocument>) -> engine::Result<Vec<WitMeasurement>> {
        with_document(|doc| {
            doc.measurements()
                .iter()
                .map(crate::measure::to_wit)
                .collect()
        })
    }

    fn setting(
        &mut self,
        _: Resource<LentDocument>,
        name: String,
    ) -> engine::Result<Option<SettingValue>> {
        with_document(|doc| crate::settings::get(doc.lighting(), &name))
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<LentDocument>) -> engine::Result<()> {
        Ok(())
    }
}

/// The WIT flags for a splat's state `bits`.
fn states_of(bits: u8) -> States {
    let state = SplatState::from_bits(bits);
    let mut flags = States::empty();
    for (flag, wit) in [
        (SplatState::SELECTED, States::SELECTED),
        (SplatState::HIDDEN, States::HIDDEN),
        (SplatState::LOCKED, States::LOCKED),
        (SplatState::DELETED, States::DELETED),
    ] {
        if state.has(flag) {
            flags |= wit;
        }
    }
    flags
}

/// The name of what a layer holds (`layer.kind-name`).
fn layer_kind_name(meshes: bool) -> &'static str {
    match meshes {
        true => "meshes",
        false => "splats",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_layer_kinds_are_names_txt_s() {
        let named: std::collections::BTreeSet<_> = [true, false]
            .map(super::layer_kind_name)
            .into_iter()
            .collect();
        assert_eq!(named, crate::names::set("layer-kind"));
    }
}
