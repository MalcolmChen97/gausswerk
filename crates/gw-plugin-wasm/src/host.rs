//! What a plugin's store holds, and the functions the plugin may call back
//! into: the `host` interface of `wit/gausswerk.wit`.

mod meshes;

use gw_plugin_api::glam;
use gw_plugin_api::gw_core::crop::Crop;
use gw_plugin_api::gw_core::encoding::{sh_dc_to_rgb, sigmoid};
use gw_plugin_api::gw_core::faces::PlacedPrimitive;
use gw_plugin_api::gw_core::lighting::LightingSettings;
use gw_plugin_api::gw_core::measure::Measurement;
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::gw_core::plugin_data::PluginData;
use gw_plugin_api::gw_core::{Base, LayerContent, Snapshot, SplatCloud, SplatState, UpAxis};
#[cfg(not(wcmp))]
use wasmtime::StoreLimits;

#[cfg(wire)]
use self::meshes::{CopiedFlags, CopiedMeshes};
pub(crate) use self::meshes::{Flags, Part, number_of, numbered, placed};
use crate::bindings::gausswerk::plugin::host::{
    FaceState, Host, HostAppEvent, HostDocument, HostLayer, LayerKind,
    Measurement as WitMeasurement, SettingValue, SplatState as States,
};
use crate::bindings::gausswerk::plugin::types::ObjectRef;
use crate::edit::EditState;
use crate::edit::crop::CropVolumeCopy;
use crate::engine;
use crate::engine::{Resource, ResourceTable, format_err};
use crate::files::Files;
use crate::format::FileState;
use crate::job::JobState;
#[cfg(wire)]
use crate::job::Reads;
use crate::mesh::builder::Room;
use crate::mesh::scene::Catalog;
use crate::seen::Seen;
use crate::settings::layer::LayerSettings;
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
    fn up_axis(&self) -> UpAxis;
    /// The scene's plugin data (`None`), or layer `layer`'s.
    fn plugin_data(&self, layer: Option<usize>) -> Option<&PluginData>;
    fn lighting(&self) -> &LightingSettings;
    fn measurements(&self) -> &[Measurement];
    /// Layer `layer`'s scene, if it holds meshes.
    fn mesh_scene(&self, layer: usize) -> Option<MeshScene>;
    /// How many nodes layer `layer`'s scene has, if it holds meshes.
    fn node_count(&self, layer: usize) -> Option<usize>;
    /// A primitive of a node's mesh, by their numbers.
    fn part(&self, layer: usize, node: usize, primitive: usize) -> Option<Part>;
    fn face_flags(&self, key: &PlacedPrimitive) -> Flags<'_>;
}

/// What a plugin reads of a layer besides its transform.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerFacts {
    pub name: String,
    pub meshes: bool,
    pub visible: bool,
    pub removed: bool,
    pub crop: Option<Crop>,
    pub settings: LayerSettings,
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
            crop: l.crop.clone(),
            settings: LayerSettings::of(l),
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

    fn up_axis(&self) -> UpAxis {
        Snapshot::up_axis(self)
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

    fn mesh_scene(&self, layer: usize) -> Option<MeshScene> {
        meshes::scene_of(self, layer).cloned()
    }

    fn node_count(&self, layer: usize) -> Option<usize> {
        Some(meshes::scene_of(self, layer)?.nodes.len())
    }

    fn part(&self, layer: usize, node: usize, primitive: usize) -> Option<Part> {
        Part::of(self, layer, node, primitive)
    }

    fn face_flags(&self, key: &PlacedPrimitive) -> Flags<'_> {
        Flags::of(self, key)
    }
}

/// What a job reads of a document, copied to a worker apart in the
/// threaded web build.
#[cfg(wire)]
pub(crate) struct Copied {
    splats: SplatCloud,
    facts: Facts,
}

/// What the rest of a document (its layers, their transforms, crops and
/// visibility) comes to for each splat and layer.
#[cfg(wire)]
struct Facts {
    layer_of: Vec<u16>,
    matrices: Vec<glam::Mat4>,
    /// Per splat: [`SELECTABLE`], [`SELECTED`] (only if selectable).
    flags: Vec<u8>,
    selected: usize,
    tag: u64,
    /// Per splat, as [`SplatState::bits`].
    states: Vec<u8>,
    layers: Vec<LayerFacts>,
    active_layer: usize,
    layer_order: Vec<u32>,
    units_per_meter: Option<f32>,
    up_axis: UpAxis,
    plugin_data: PluginData,
    lighting: LightingSettings,
    measurements: Vec<Measurement>,
    meshes: CopiedMeshes,
}

#[cfg(wire)]
crate::wire::wire!(struct LayerFacts { name, meshes, visible, removed, crop, settings, plugin_data });
#[cfg(wire)]
crate::wire::wire!(struct Facts {
    layer_of, matrices, flags, selected, tag, states, layers, active_layer, layer_order,
    units_per_meter, up_axis, plugin_data, lighting, measurements, meshes,
});
#[cfg(wire)]
crate::wire::wire!(enum UpAxis { 0 PosY, 1 NegY, 2 PosZ, 3 NegZ });

#[cfg(wire)]
const SELECTABLE: u8 = 1;
#[cfg(wire)]
const SELECTED: u8 = 2;

#[cfg(wire)]
impl Facts {
    /// Works out each splat's flags, on this thread; with `meshes`, the
    /// layers' scenes too.
    fn of(doc: &Snapshot, meshes: bool) -> Self {
        let flags: Vec<u8> = (0..doc.states().len())
            .map(|i| match doc.is_selectable(i) {
                true if doc.states()[i].is_selected() => SELECTABLE | SELECTED,
                true => SELECTABLE,
                false => 0,
            })
            .collect();
        Self {
            layer_of: doc.layer_of().to_vec(),
            matrices: (0..doc.layers().len())
                .map(|l| doc.layer_matrix(l))
                .collect(),
            selected: flags.iter().filter(|&&f| f & SELECTED != 0).count(),
            flags,
            tag: revision(doc),
            states: doc.states().iter().map(|s| s.bits()).collect(),
            layers: facts_of(doc),
            active_layer: doc.active_layer(),
            layer_order: Doc::layer_order(doc),
            units_per_meter: doc.units_per_meter(),
            up_axis: doc.up_axis(),
            plugin_data: doc.plugin_data().clone(),
            lighting: doc.lighting().clone(),
            measurements: doc.measurements().to_vec(),
            meshes: CopiedMeshes::of(doc, meshes),
        }
    }

    /// Fails unless they agree with each other, for `n` splats.
    fn check(&self, n: usize) -> crate::wire::Result<()> {
        if self.layer_of.len() != n || self.flags.len() != n || self.states.len() != n {
            return Err("a document whose splats and states don't agree".into());
        }
        let layers = self.layers.len();
        if layers != self.matrices.len()
            || layers != self.meshes.nodes.len()
            || self.active_layer >= layers.max(1)
        {
            return Err("a document whose layers don't agree".into());
        }
        let mut ordered = self.layer_order.clone();
        ordered.sort_unstable();
        if !ordered.iter().copied().eq(0..layers as u32) {
            return Err("a document whose layer order doesn't list each layer once".into());
        }
        if self.layer_of.iter().any(|&l| l as usize >= layers) {
            return Err("a document with splats in layers it hasn't".into());
        }
        Ok(())
    }
}

#[cfg(wire)]
impl Copied {
    /// Writes what a [`Copied`] of `doc` holds, without a copy of its
    /// splats: of the higher SH coefficients only their count, and no meshes,
    /// unless the job `reads` them.
    pub(crate) fn put(out: &mut crate::wire::Out, doc: &Snapshot, reads: Reads) {
        crate::wire::put_cloud(out, doc.splats(), reads.sh_rest);
        out.put(&Facts::of(doc, reads.meshes));
    }

    pub(crate) fn get(input: &mut crate::wire::In<'_>) -> crate::wire::Result<Self> {
        let splats = crate::wire::get_cloud(input, true)?;
        let facts: Facts = input.get()?;
        facts.check(splats.len())?;
        Ok(Self { splats, facts })
    }
}

#[cfg(wire)]
impl Doc for Copied {
    fn splats(&self) -> &SplatCloud {
        &self.splats
    }

    fn layer_of(&self) -> &[u16] {
        &self.facts.layer_of
    }

    fn layer_matrix(&self, layer: usize) -> glam::Mat4 {
        self.facts.matrices[layer]
    }

    fn is_selectable(&self, i: usize) -> bool {
        self.facts.flags[i] & SELECTABLE != 0
    }

    fn is_selected(&self, i: usize) -> bool {
        self.facts.flags[i] & SELECTED != 0
    }

    fn selected_count(&self) -> usize {
        self.facts.selected
    }

    fn tag(&self) -> u64 {
        self.facts.tag
    }

    fn state_bits(&self, i: usize) -> u8 {
        self.facts.states[i]
    }

    fn layer_facts(&self) -> Vec<LayerFacts> {
        self.facts.layers.clone()
    }

    fn active_layer(&self) -> usize {
        self.facts.active_layer
    }

    fn layer_order(&self) -> Vec<u32> {
        self.facts.layer_order.clone()
    }

    fn units_per_meter(&self) -> Option<f32> {
        self.facts.units_per_meter
    }

    fn up_axis(&self) -> UpAxis {
        self.facts.up_axis
    }

    fn plugin_data(&self, layer: Option<usize>) -> Option<&PluginData> {
        match layer {
            None => Some(&self.facts.plugin_data),
            Some(l) => self.facts.layers.get(l).map(|l| &l.plugin_data),
        }
    }

    fn lighting(&self) -> &LightingSettings {
        &self.facts.lighting
    }

    fn measurements(&self) -> &[Measurement] {
        &self.facts.measurements
    }

    fn mesh_scene(&self, layer: usize) -> Option<MeshScene> {
        self.facts.meshes.scenes.get(layer)?.clone()
    }

    fn node_count(&self, layer: usize) -> Option<usize> {
        Some(self.facts.meshes.nodes.get(layer)?.as_ref()?.len())
    }

    fn part(&self, layer: usize, node: usize, primitive: usize) -> Option<Part> {
        let nodes = self.facts.meshes.nodes.get(layer)?.as_ref()?;
        nodes.get(node)?.get(primitive).copied()
    }

    fn face_flags(&self, key: &PlacedPrimitive) -> Flags<'_> {
        let flags = self.facts.meshes.flags.get(key);
        flags.map(CopiedFlags::lent).unwrap_or_default()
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
    /// The plugin's id ([`crate::Manifest::id`]).
    pub id: String,
    /// Its stderr, logged a line at a time (`wasi.rs` writes it).
    pub stderr: crate::stderr::StderrLines,
    pub table: ResourceTable,
    /// The memory limit; on wcmp it's written into the component instead
    /// (`memory.rs`).
    #[cfg(not(wcmp))]
    pub limits: StoreLimits,
    /// What a format's call reads into or writes (see `format.rs`).
    pub file: FileState,
    /// The room for the scenes of meshes it builds (see `mesh/builder.rs`).
    pub builders: Room,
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
    /// The full id of what `id` names within the plugin: a tool, or a key
    /// of its data in the document. Others' names start with their ids, so
    /// no two plugins' meet.
    pub(crate) fn own(&self, id: &str) -> String {
        format!("{}/{id}", self.id)
    }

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
        with_layer(&layer, |_, facts, _| facts.crop.is_some_and(|c| c.is_on()))
    }

    fn crop(
        &mut self,
        layer: Resource<LentLayer>,
    ) -> engine::Result<Vec<Resource<CropVolumeCopy>>> {
        let crop = with_layer(&layer, |_, facts, _| facts.crop)?;
        let volumes = crop.into_iter().flat_map(|c| c.volumes);
        volumes
            .map(|v| Ok(self.table.push(CropVolumeCopy(v))?))
            .collect()
    }

    fn setting(
        &mut self,
        layer: Resource<LentLayer>,
        name: String,
    ) -> engine::Result<Option<SettingValue>> {
        with_layer(&layer, |_, facts, _| {
            crate::settings::layer::get(&facts.settings, facts.meshes, &name)
        })
    }

    fn meshes(&mut self, layer: Resource<LentLayer>) -> engine::Result<Option<Resource<Catalog>>> {
        if !self.job.reads().meshes {
            return Ok(None);
        }
        let Some(scene) = with_layer(&layer, |doc, _, i| doc.mesh_scene(i))? else {
            return Ok(None);
        };
        Ok(Some(self.table.push(Catalog::new(&scene))?))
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
    #[cfg(web_threads)]
    crate::calls::worker::wanted()?;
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

    fn shown_opacities(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let layers = looks(doc);
            let opacities = &doc.splats().opacities;
            span(start, count, opacities.len())
                .map(|i| sigmoid(opacities[i]) * layers[doc.layer_of()[i] as usize].1)
                .collect()
        })
    }

    fn shown_colors(
        &mut self,
        _: Resource<LentDocument>,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<f32>> {
        with_document(|doc| {
            let layers = looks(doc);
            let dc = &doc.splats().sh_dc;
            span(start, count, dc.len())
                .flat_map(|i| {
                    let (color, _) = layers[doc.layer_of()[i] as usize];
                    (color * sh_dc_to_rgb(dc[i])).to_array()
                })
                .collect()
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
        if !self.job.reads().sh_rest {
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

    fn face_states(
        &mut self,
        _: Resource<LentDocument>,
        layer: u32,
        node: u32,
        primitive: u32,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<FaceState>> {
        with_document(|doc| {
            let Some((key, part)) = placed(doc, layer, node, primitive) else {
                return Vec::new();
            };
            let flags = doc.face_flags(&key);
            span(start, count, part.triangles as usize)
                .map(|t| flags.state(t))
                .collect()
        })
    }

    fn units_per_meter(&mut self, _: Resource<LentDocument>) -> engine::Result<Option<f32>> {
        with_document(|doc| doc.units_per_meter())
    }

    fn up(&mut self, _: Resource<LentDocument>) -> engine::Result<(f32, f32, f32)> {
        with_document(|doc| doc.up_axis().direction().into())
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
        let key = self.own(&key);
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

/// What each layer's color adjustment does to its splats: a matrix for
/// their colors, and a factor for their opacities.
fn looks(doc: &dyn Doc) -> Vec<(glam::Mat3, f32)> {
    let layers = doc.layer_facts().into_iter();
    layers
        .map(|l| (l.settings.adjust.matrix(), l.settings.adjust.opacity))
        .collect()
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
pub(crate) fn layer_kind_name(meshes: bool) -> &'static str {
    match meshes {
        true => "meshes",
        false => "splats",
    }
}
