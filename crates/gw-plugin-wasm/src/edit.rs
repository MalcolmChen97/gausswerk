//! Edits to the splats from plugins: the `editing` interface. A plugin asks
//! for them while a menu item, panel event or job runs; the host checks
//! each at once, keeps it in the store, and once the call returns turns it
//! into a command, in the order asked and before the actions the call
//! returned.
//!
//! The app applies commands only after the frame (`EditorContext::execute`
//! queues them), so these work out which splats they touch when first
//! applied, after the commands before them: a selection after a delete
//! then leaves out the deleted splats.

use crate::engine;
use crate::engine::Store;
use gw_plugin_api::gw_core::plugin_data::{DataOwner, SetPluginData};
use gw_plugin_api::gw_core::{
    AddLayer, Batch, Command, Document, Layer, SelectionChange, SelectionMode, Snapshot,
    SplatCloud, SplatState, convert_sh_rest,
};

use crate::bindings::gausswerk::plugin::editing::{Host, StateChange};
use crate::bindings::gausswerk::plugin::splat_io::Splats;
use crate::format::too_large;
use crate::host::{State, with_document};
use crate::{Action, selection_change};

/// An edit a plugin asked for, checked.
pub(crate) enum Edit {
    States {
        indices: Vec<u32>,
        change: StateChange,
        label: String,
    },
    Splats {
        indices: Vec<u32>,
        values: Values,
        label: String,
    },
    Layer {
        name: String,
        cloud: SplatCloud,
        select: bool,
        label: String,
    },
    LayerVisible {
        layer: usize,
        visible: bool,
        label: String,
    },
    PluginData {
        key: String,
        layer: Option<usize>,
        value: Option<String>,
        label: String,
    },
}

/// The data `set-splats` sets: `None` for what it keeps.
#[derive(Debug)]
pub(crate) struct Values {
    positions: Option<Vec<[f32; 3]>>,
    scales: Option<Vec<[f32; 3]>>,
    rotations: Option<Vec<[f32; 4]>>,
    opacities: Option<Vec<f32>>,
    colors: Option<Vec<[f32; 3]>>,
    /// With its count per splat.
    sh_rest: Option<(Vec<f32>, usize)>,
}

/// A job's edits come back from a worker apart (`lane.rs`) as bytes,
/// checked there already.
#[cfg(wire)]
mod wire_impls {
    use super::{Edit, StateChange, Values};
    use crate::wire::{In, Out, Result, Wire, get_cloud, put_cloud};

    fn change(c: StateChange) -> u8 {
        match c {
            StateChange::Delete => 0,
            StateChange::Hide => 1,
            StateChange::Unhide => 2,
            StateChange::Lock => 3,
            StateChange::Unlock => 4,
        }
    }

    fn get_change(input: &mut In<'_>) -> Result<StateChange> {
        Ok(match input.u8()? {
            0 => StateChange::Delete,
            1 => StateChange::Hide,
            2 => StateChange::Unhide,
            3 => StateChange::Lock,
            4 => StateChange::Unlock,
            n => return Err(format!("state change {n}")),
        })
    }

    impl Wire for Edit {
        fn put(&self, out: &mut Out) {
            match self {
                Edit::States {
                    indices,
                    change: c,
                    label,
                } => {
                    out.u8(0);
                    out.pod(indices);
                    out.u8(change(*c));
                    out.str(label);
                }
                Edit::Splats {
                    indices,
                    values,
                    label,
                } => {
                    out.u8(1);
                    out.pod(indices);
                    let v = values;
                    out.some(v.positions.as_ref(), |out, v| out.pod(v));
                    out.some(v.scales.as_ref(), |out, v| out.pod(v));
                    out.some(v.rotations.as_ref(), |out, v| out.pod(v));
                    out.some(v.opacities.as_ref(), |out, v| out.pod(v));
                    out.some(v.colors.as_ref(), |out, v| out.pod(v));
                    out.some(v.sh_rest.as_ref(), |out, (v, n)| {
                        out.pod(v);
                        out.len(*n);
                    });
                    out.str(label);
                }
                Edit::Layer {
                    name,
                    cloud,
                    select,
                    label,
                } => {
                    out.u8(2);
                    out.str(name);
                    put_cloud(out, cloud, true);
                    out.bool(*select);
                    out.str(label);
                }
                Edit::LayerVisible {
                    layer,
                    visible,
                    label,
                } => {
                    out.u8(3);
                    out.len(*layer);
                    out.bool(*visible);
                    out.str(label);
                }
                Edit::PluginData {
                    key,
                    layer,
                    value,
                    label,
                } => {
                    out.u8(4);
                    out.str(key);
                    out.some(layer.as_ref(), |out, l| out.len(*l));
                    out.some(value.as_ref(), |out, v| out.str(v));
                    out.str(label);
                }
            }
        }

        fn get(input: &mut In<'_>) -> Result<Self> {
            Ok(match input.u8()? {
                0 => Edit::States {
                    indices: input.pod()?,
                    change: get_change(input)?,
                    label: input.str()?,
                },
                1 => {
                    let indices: Vec<u32> = input.pod()?;
                    let values = Values {
                        positions: input.some(In::pod)?,
                        scales: input.some(In::pod)?,
                        rotations: input.some(In::pod)?,
                        opacities: input.some(In::pod)?,
                        colors: input.some(In::pod)?,
                        sh_rest: input.some(|input| Ok((input.pod()?, input.len()?)))?,
                    };
                    let n = indices.len();
                    let fits = |len: Option<usize>| len.is_none_or(|len| len == n);
                    let agree = fits(values.positions.as_ref().map(Vec::len))
                        && fits(values.scales.as_ref().map(Vec::len))
                        && fits(values.rotations.as_ref().map(Vec::len))
                        && fits(values.opacities.as_ref().map(Vec::len))
                        && fits(values.colors.as_ref().map(Vec::len))
                        && values
                            .sh_rest
                            .as_ref()
                            .is_none_or(|(v, k)| v.len() == n * k);
                    if !agree {
                        return Err("an edit whose values don't agree with its splats".into());
                    }
                    Edit::Splats {
                        indices,
                        values,
                        label: input.str()?,
                    }
                }
                2 => Edit::Layer {
                    name: input.str()?,
                    cloud: get_cloud(input, false)?,
                    select: input.bool()?,
                    label: input.str()?,
                },
                3 => Edit::LayerVisible {
                    layer: input.len()?,
                    visible: input.bool()?,
                    label: input.str()?,
                },
                4 => Edit::PluginData {
                    key: input.str()?,
                    layer: input.some(In::len)?,
                    value: input.some(In::str)?,
                    label: input.str()?,
                },
                n => return Err(format!("edit {n}")),
            })
        }
    }
}

/// A store's part in edits.
pub(crate) struct EditState {
    /// A call that may edit is running.
    open: bool,
    edits: Vec<Edit>,
    /// Bytes the edits hold, and how many they may.
    held: usize,
    room: usize,
}

impl EditState {
    pub fn new(room: usize) -> Self {
        Self {
            open: false,
            edits: Vec::new(),
            held: 0,
            room,
        }
    }

    /// Keeps `edit`, which holds `bytes`.
    fn push(&mut self, edit: Edit, bytes: usize) -> Result<(), String> {
        if !self.open {
            return Err(
                "edits can only be made during `run-menu-item`, `update`, `run-job`, `input` and `hits`".into(),
            );
        }
        if self.held + bytes > self.room {
            return Err(too_large(self.room));
        }
        self.held += bytes;
        self.edits.push(edit);
        Ok(())
    }
}

impl Host for State {
    fn change_states(
        &mut self,
        indices: Vec<u32>,
        change: StateChange,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let bytes = size_of_val(&indices[..]);
        let edit = Edit::States {
            indices,
            change,
            label,
        };
        Ok(self.edit.push(edit, bytes))
    }

    fn set_splats(
        &mut self,
        indices: Vec<u32>,
        values: Splats,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let sh = with_document(|doc| doc.splats().sh_rest_count)?;
        let bytes = size_of_val(&indices[..]) + size(&values);
        let result = Values::new(values, indices.len(), sh, false).and_then(|values| {
            let edit = Edit::Splats {
                indices,
                values,
                label,
            };
            self.edit.push(edit, bytes)
        });
        Ok(result)
    }

    fn add_layer(
        &mut self,
        name: String,
        splats: Splats,
        select: bool,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let n = splats.opacities.len();
        if n == 0 {
            return Ok(Err("no splats to add".into()));
        }
        let sh = splats.sh_rest.len() / n;
        let bytes = size(&splats);
        let result = check_sh(sh)
            .and_then(|()| Values::new(splats, n, sh, true))
            .and_then(|values| {
                let cloud = values.into_cloud(n);
                let edit = Edit::Layer {
                    name,
                    cloud,
                    select,
                    label,
                };
                self.edit.push(edit, bytes)
            });
        Ok(result)
    }

    fn set_layer_visible(
        &mut self,
        layer: u32,
        visible: bool,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let layer = crate::app_control::live_layer(layer)?;
        let bytes = label.len();
        Ok(layer.and_then(|layer| {
            let edit = Edit::LayerVisible {
                layer,
                visible,
                label,
            };
            self.edit.push(edit, bytes)
        }))
    }

    fn commit_transform(
        &mut self,
        delta: Vec<f32>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        Ok(crate::app_control::commit_transform(self, &delta, label))
    }

    fn set_plugin_data(
        &mut self,
        key: String,
        layer: Option<u32>,
        value: Option<String>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        if key.is_empty() {
            return Ok(Err("an empty key".into()));
        }
        let layer = match layer.map(crate::app_control::live_layer).transpose()? {
            Some(Err(why)) => return Ok(Err(why)),
            Some(Ok(layer)) => Some(layer),
            None => None,
        };
        let bytes = key.len() + value.as_ref().map_or(0, String::len) + label.len();
        let edit = Edit::PluginData {
            key,
            layer,
            value,
            label,
        };
        Ok(self.edit.push(edit, bytes))
    }
}

/// `set-layer-visible`: a layer shown or hidden, if it's still there when
/// made.
struct LayerVisible {
    label: String,
    layer: usize,
    visible: bool,
    /// Whether it was shown, while applied.
    before: Option<bool>,
}

impl Command for LayerVisible {
    fn name(&self) -> &str {
        &self.label
    }

    fn apply(&mut self, doc: &mut Document) {
        self.before = doc
            .layers()
            .get(self.layer)
            .filter(|l| !l.removed)
            .map(|l| l.visible);
        if self.before.is_some() {
            doc.layer_mut(self.layer).visible = self.visible;
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if let Some(visible) = self.before.take() {
            doc.layer_mut(self.layer).visible = visible;
        }
    }
}

/// `set-plugin-data`: a [`SetPluginData`], worked out when first made,
/// after the edits before it (nothing if the value is already that, or the
/// layer is gone).
struct PluginDataEdit {
    label: String,
    owner: DataOwner,
    key: String,
    value: Option<String>,
    made: Option<SetPluginData>,
}

impl Command for PluginDataEdit {
    fn name(&self) -> &str {
        &self.label
    }

    fn apply(&mut self, doc: &mut Document) {
        if self.made.is_none() {
            let (key, value) = (self.key.clone(), self.value.clone());
            self.made = SetPluginData::new(self.label.clone(), doc, self.owner, key, value);
        }
        if let Some(made) = &mut self.made {
            made.apply(doc);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if let Some(made) = &mut self.made {
            made.revert(doc);
        }
    }
}

/// The bytes `splats` holds.
fn size(splats: &Splats) -> usize {
    let lists = [
        &splats.positions,
        &splats.scales,
        &splats.rotations,
        &splats.opacities,
        &splats.colors,
        &splats.sh_rest,
    ];
    lists.iter().map(|l| size_of_val(&l[..])).sum()
}

fn check_sh(sh: usize) -> Result<(), String> {
    match [0, 9, 24, 45].contains(&sh) {
        true => Ok(()),
        false => Err(format!(
            "{sh} higher SH coefficients per splat (0, 9, 24 or 45 expected)"
        )),
    }
}

impl Values {
    /// Checks `splats` holds values for `n` splats with `sh` higher SH
    /// coefficients each, or (unless `full`) none of some.
    fn new(splats: Splats, n: usize, sh: usize, full: bool) -> Result<Self, String> {
        // Each list as `N`-value items, if it has any.
        fn items<const N: usize>(
            name: &str,
            list: Vec<f32>,
            n: usize,
            full: bool,
        ) -> Result<Option<Vec<[f32; N]>>, String> {
            Ok(checked(name, list, n, N, full)?.map(|list| list.as_chunks().0.to_vec()))
        }
        // `as_chunks` (above) views a flat list as `[f32; N]` items.
        fn checked(
            name: &str,
            list: Vec<f32>,
            n: usize,
            each: usize,
            full: bool,
        ) -> Result<Option<Vec<f32>>, String> {
            if list.is_empty() && !(full && each > 0) {
                return Ok(None);
            }
            if list.len() != each * n {
                return Err(format!(
                    "{} values in `{name}` for {n} splats ({each} each)",
                    list.len()
                ));
            }
            if !list.iter().all(|v| v.is_finite()) {
                return Err(format!("`{name}` has values that aren't finite"));
            }
            Ok(Some(list))
        }
        let mut rotations = items::<4>("rotations", splats.rotations, n, full)?;
        for q in rotations.iter_mut().flatten() {
            let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
            if !(length > 1e-12 && length.is_finite()) {
                return Err("a rotation of zero length".into());
            }
            *q = q.map(|c| c / length);
        }
        let sh_rest = checked("sh-rest", splats.sh_rest, n, sh, full)?.map(|rest| (rest, sh));
        Ok(Self {
            positions: items("positions", splats.positions, n, full)?,
            scales: items("scales", splats.scales, n, full)?,
            rotations,
            opacities: checked("opacities", splats.opacities, n, 1, full)?,
            colors: items("colors", splats.colors, n, full)?,
            sh_rest,
        })
    }

    /// The `n` splats, every value there.
    fn into_cloud(self, n: usize) -> SplatCloud {
        let (sh_rest, sh_rest_count) = self.sh_rest.unwrap_or_default();
        SplatCloud {
            positions: self.positions.unwrap_or_default(),
            scales: self.scales.unwrap_or_default(),
            rotations: self.rotations.unwrap_or_default(),
            opacities: self.opacities.unwrap_or_default(),
            sh_dc: self.colors.unwrap_or_default(),
            sh_rest,
            sh_rest_count,
            ..SplatCloud::with_capacity(n, 0)
        }
    }
}

/// Calls `f` (`run-menu-item`, `update`, `run-job`, or a tool's `input` or
/// `hits`) with edits allowed.
/// They're kept in the store for [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    let state = &mut store.data_mut().edit;
    state.open = true;
    state.edits.clear();
    state.held = 0;
    let result = f(store);
    let state = &mut store.data_mut().edit;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.edits.clear();
    }
    result
}

/// The edits the last call asked for.
pub(crate) fn take(store: &mut Store<State>) -> Vec<Edit> {
    let state = &mut store.data_mut().edit;
    state.held = 0;
    std::mem::take(&mut state.edits)
}

/// What a finished job or a tool's hits come to: `edits`, then the
/// selections among `actions`, as one undoable edit named `name`, and the
/// GPU work to do after it.
pub(crate) struct Outcome {
    pub command: Option<Box<dyn Command>>,
    /// The `select-by-filter`s and `set-splat-colors` among the actions,
    /// in order: they need the app's editor context, which the call that
    /// asked for them didn't have, so they're done after `command`
    /// (`crate::apply_gpu`).
    pub gpu: Vec<Action>,
    /// The last status asked for.
    pub status: Option<String>,
}

/// The [`Outcome`] of `edits` and `actions` asked for by a call on `doc`,
/// as the document will be when it's applied.
pub(crate) fn outcome(
    name: &str,
    actions: Vec<Action>,
    edits: Vec<Edit>,
    doc: &Snapshot,
) -> Outcome {
    let mut sequence = Commands::new(doc);
    let mut commands: Vec<_> = edits.into_iter().map(|e| Some(sequence.edit(e))).collect();
    let (mut gpu, mut status) = (Vec::new(), None);
    for action in actions {
        match action {
            Action::Select((indices, mode, label)) => {
                commands.push(sequence.select(indices, mode.into(), label));
            }
            Action::Status(message) => status = Some(message),
            // `@` names the whole action the pattern matched.
            gpu_work @ (Action::SelectByFilter(_) | Action::SetSplatColors(_)) => {
                gpu.push(gpu_work)
            }
        }
    }
    Outcome {
        command: Batch::of(name, commands),
        gpu,
        status,
    }
}

/// Turns a call's edits and selections into commands, in order.
pub(crate) struct Commands<'a> {
    doc: &'a Snapshot,
    /// A command was made already, so the document these are applied to
    /// won't be `doc` any more.
    made: bool,
}

impl<'a> Commands<'a> {
    pub fn new(doc: &'a Snapshot) -> Self {
        Self { doc, made: false }
    }

    pub fn edit(&mut self, edit: Edit) -> Box<dyn Command> {
        self.made = true;
        match edit {
            Edit::States {
                indices,
                change,
                label,
            } => Box::new(ChangeStates {
                label,
                indices,
                change,
                touched: None,
                before: Vec::new(),
            }),
            Edit::Splats {
                indices,
                values,
                label,
            } => Box::new(SetSplats {
                label,
                indices,
                values,
                touched: None,
                before: None,
            }),
            Edit::Layer {
                name,
                cloud,
                select,
                label,
            } => Box::new(AddLayer::new(label, cloud, Layer::new(name), select)),
            Edit::LayerVisible {
                layer,
                visible,
                label,
            } => Box::new(LayerVisible {
                label,
                layer,
                visible,
                before: None,
            }),
            Edit::PluginData {
                key,
                layer,
                value,
                label,
            } => Box::new(PluginDataEdit {
                label,
                owner: layer.map_or(DataOwner::Document, DataOwner::Layer),
                key,
                value,
                made: None,
            }),
        }
    }

    /// Selects the splats at `indices`. The first command is worked out at
    /// once, against `doc`, so one that changes nothing makes no undo step;
    /// later ones only when applied.
    pub fn select(
        &mut self,
        indices: Vec<u32>,
        mode: SelectionMode,
        label: String,
    ) -> Option<Box<dyn Command>> {
        if !std::mem::replace(&mut self.made, true) {
            let change = selection_change(self.doc, &indices, mode, label)?;
            return Some(Box::new(change));
        }
        Some(Box::new(Select {
            label,
            indices,
            mode,
            change: None,
        }))
    }
}

/// The splats among `indices` for which `keep` holds, each once, in order.
fn targets(doc: &Snapshot, indices: &[u32], keep: impl Fn(usize) -> bool) -> Vec<u32> {
    let mut hit = vec![false; doc.states().len()];
    for &i in indices {
        if let Some(h) = hit.get_mut(i as usize) {
            *h = true;
        }
    }
    (0..hit.len())
        .filter(|&i| hit[i] && keep(i))
        .map(|i| i as u32)
        .collect()
}

/// `change-states`.
struct ChangeStates {
    label: String,
    indices: Vec<u32>,
    change: StateChange,
    /// The splats it changes, once first applied.
    touched: Option<Vec<u32>>,
    /// Their states from before, while applied.
    before: Vec<SplatState>,
}

impl Command for ChangeStates {
    fn name(&self) -> &str {
        &self.label
    }

    fn apply(&mut self, doc: &mut Document) {
        let (flag, on) = match self.change {
            StateChange::Delete => (SplatState::DELETED, true),
            StateChange::Hide => (SplatState::HIDDEN, true),
            StateChange::Unhide => (SplatState::HIDDEN, false),
            StateChange::Lock => (SplatState::LOCKED, true),
            StateChange::Unlock => (SplatState::LOCKED, false),
        };
        let touched = self.touched.get_or_insert_with(|| {
            targets(doc, &self.indices, |i| match on {
                true => doc.is_selectable(i),
                // Deleted splats stay deleted, as with Unhide All.
                false => doc.states()[i].has(flag) && !doc.states()[i].is_deleted(),
            })
        });
        self.before = touched.iter().map(|&i| doc.states()[i as usize]).collect();
        let states = doc.edit_states(&*touched);
        for &i in touched.iter() {
            let state = &mut states[i as usize];
            state.set(flag, on);
            // What can't be selected isn't.
            if on {
                state.set(SplatState::SELECTED, false);
            }
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if let Some(touched) = &self.touched {
            let states = doc.edit_states(touched);
            for (&i, &state) in touched.iter().zip(&self.before) {
                states[i as usize] = state;
            }
        }
    }
}

/// `set-splats`.
struct SetSplats {
    label: String,
    indices: Vec<u32>,
    values: Values,
    /// The splats it changes, with where their values are in `values`,
    /// once first applied.
    touched: Option<(Vec<u32>, Vec<usize>)>,
    /// Their data from before, while applied.
    before: Option<SplatCloud>,
}

impl Command for SetSplats {
    fn name(&self) -> &str {
        &self.label
    }

    fn apply(&mut self, doc: &mut Document) {
        let (touched, at) = self.touched.get_or_insert_with(|| {
            let len = doc.states().len();
            // A splat named twice gets the later values.
            (0..self.indices.len())
                .filter(|&k| {
                    let i = self.indices[k] as usize;
                    i < len && doc.is_selectable(i)
                })
                .map(|k| (self.indices[k], k))
                .unzip()
        });
        self.before = Some(doc.splats().subset(touched));
        let v = &self.values;
        let cloud = doc.edit_splats(&*touched).splats;
        let n = cloud.sh_rest_count;
        for (&i, &k) in touched.iter().zip(at.iter()) {
            let i = i as usize;
            if let Some(p) = &v.positions {
                cloud.positions[i] = p[k];
            }
            if let Some(s) = &v.scales {
                cloud.scales[i] = s[k];
            }
            if let Some(r) = &v.rotations {
                cloud.rotations[i] = r[k];
            }
            if let Some(o) = &v.opacities {
                cloud.opacities[i] = o[k];
            }
            if let Some(c) = &v.colors {
                cloud.sh_dc[i] = c[k];
            }
            if let Some((rest, m)) = &v.sh_rest {
                // A layer added in the same call may have changed the
                // count since it was asked for.
                let src = &rest[k * m..(k + 1) * m];
                let dst = &mut cloud.sh_rest[i * n..(i + 1) * n];
                dst.iter_mut()
                    .zip(convert_sh_rest(src, n))
                    .for_each(|(d, s)| *d = s);
            }
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if let (Some((touched, _)), Some(before)) = (&self.touched, self.before.take()) {
            doc.edit_splats(touched).splats.set_subset(touched, &before);
        }
    }
}

/// A selection after other commands of the same call: worked out when
/// first applied.
struct Select {
    label: String,
    indices: Vec<u32>,
    mode: SelectionMode,
    /// Once first applied; `None` inside if it changes nothing.
    change: Option<Option<SelectionChange>>,
}

impl Command for Select {
    fn name(&self) -> &str {
        &self.label
    }

    fn apply(&mut self, doc: &mut Document) {
        let change = self.change.get_or_insert_with(|| {
            selection_change(doc, &self.indices, self.mode, self.label.clone())
        });
        if let Some(change) = change {
            change.apply(doc);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if let Some(Some(change)) = &mut self.change {
            change.revert(doc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn splats(n: usize) -> Splats {
        Splats {
            positions: vec![0.0; 3 * n],
            scales: vec![0.0; 3 * n],
            rotations: [2.0, 0.0, 0.0, 0.0].repeat(n),
            opacities: vec![0.0; n],
            colors: vec![0.0; 3 * n],
            sh_rest: Vec::new(),
        }
    }

    fn document(n: usize) -> Document {
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for i in 0..n {
            cloud.positions.push([i as f32, 0.0, 0.0]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        Document::new(cloud, "test")
    }

    #[test]
    fn values_are_checked_and_rotations_normalized() {
        let values = Values::new(splats(2), 2, 0, true).unwrap();
        assert_eq!(values.rotations.unwrap()[1], [1.0, 0.0, 0.0, 0.0]);
        let nan = Splats {
            opacities: vec![0.0, f32::NAN],
            ..splats(2)
        };
        assert!(Values::new(nan, 2, 0, true).unwrap_err().contains("finite"));
        let zero = Splats {
            rotations: vec![0.0; 8],
            ..splats(2)
        };
        assert!(Values::new(zero, 2, 0, true).unwrap_err().contains("zero"));
        // Kept lists may be empty, unless every one must be there.
        let some = Splats {
            positions: Vec::new(),
            ..splats(2)
        };
        assert!(
            Values::new(some.clone(), 2, 0, false)
                .unwrap()
                .positions
                .is_none()
        );
        assert!(Values::new(some, 2, 0, true).is_err());
        let rest = Splats {
            sh_rest: vec![0.0; 9],
            ..splats(2)
        };
        assert!(
            Values::new(rest, 2, 9, false)
                .unwrap_err()
                .contains("(9 each)")
        );
    }

    #[test]
    fn edits_leave_splats_that_cant_be_selected() {
        let mut doc = document(4);
        doc.set_flags(&[1], SplatState::LOCKED, true);
        doc.set_flags(&[2], SplatState::DELETED, true);
        doc.set_flags(&[2], SplatState::HIDDEN, true);
        doc.set_flags(&[3], SplatState::SELECTED, true);
        let before = document(4);
        let mut commands = Commands::new(&before);
        let values = Values::new(
            Splats {
                opacities: vec![5.0; 4],
                ..splats(0)
            },
            4,
            0,
            false,
        )
        .unwrap();
        let mut set = commands.edit(Edit::Splats {
            indices: vec![0, 1, 2, 3],
            values,
            label: "Set".into(),
        });
        set.apply(&mut doc);
        assert_eq!(doc.splats().opacities, [5.0, 0.0, 0.0, 5.0]);
        set.revert(&mut doc);
        assert_eq!(doc.splats().opacities, [0.0; 4]);

        let mut hide = commands.edit(Edit::States {
            indices: vec![1, 3, 99],
            change: StateChange::Hide,
            label: "Hide".into(),
        });
        hide.apply(&mut doc);
        assert!(!doc.states()[1].is_hidden(), "locked: left");
        assert!(doc.states()[3].is_hidden() && !doc.states()[3].is_selected());
        hide.revert(&mut doc);
        assert!(doc.states()[3].is_selected());

        // Unhide leaves deleted splats deleted and hidden.
        let mut unhide = commands.edit(Edit::States {
            indices: vec![2],
            change: StateChange::Unhide,
            label: "Unhide".into(),
        });
        unhide.apply(&mut doc);
        assert!(doc.states()[2].is_hidden());
    }

    /// Plugins' edits undo, redo and mark what they change, as the app's do.
    #[test]
    fn edits_undo_cleanly() {
        let doc = || {
            let mut doc = document(3000);
            doc.set_flags(&[1], SplatState::LOCKED, true);
            doc.set_flags(&[2500], SplatState::SELECTED, true);
            doc
        };
        let every = |n: u32| (0..n).collect::<Vec<u32>>();
        let values = || {
            let n = 3000;
            let set = Splats {
                positions: (0..3 * n).map(|k| k as f32 * 0.5).collect(),
                opacities: vec![2.0; n],
                ..splats(n)
            };
            Values::new(set, n, 0, false).unwrap()
        };
        let edits = [
            || Edit::States {
                indices: (0..3000).collect(),
                change: StateChange::Hide,
                label: "Hide".into(),
            },
            || Edit::States {
                indices: vec![2999, 1, 1500],
                change: StateChange::Lock,
                label: "Lock".into(),
            },
        ];
        for edit in edits {
            let mut d = doc();
            let command = Commands::new(&doc()).edit(edit());
            gw_plugin_api::gw_core::assert_undoes(&mut d, command);
        }

        let mut d = doc();
        let command = Commands::new(&doc()).edit(Edit::Splats {
            indices: every(3000),
            values: values(),
            label: "Set".into(),
        });
        gw_plugin_api::gw_core::assert_undoes(&mut d, command);

        let mut d = doc();
        let command = Commands::new(&doc()).edit(Edit::Layer {
            name: "more".into(),
            cloud: document(1200).splats().clone(),
            select: true,
            label: "Add".into(),
        });
        gw_plugin_api::gw_core::assert_undoes(&mut d, command);

        // A selection after another command: worked out when first applied.
        let mut d = doc();
        let before = doc();
        let mut commands = Commands::new(&before);
        commands.edit(Edit::States {
            indices: vec![0],
            change: StateChange::Hide,
            label: "Hide".into(),
        });
        let select = commands.select(every(2000), SelectionMode::Add, "Select".into());
        gw_plugin_api::gw_core::assert_undoes(&mut d, select.unwrap());
    }
}
