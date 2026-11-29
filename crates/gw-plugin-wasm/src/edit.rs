//! Edits to the document from plugins: the `editing` interface. A plugin
//! asks for them while a menu item, panel event, tool's call or job runs;
//! the host checks each at once and keeps it in the store as a
//! [`gw_core::Edit`](Edit), the same edits compiled-in plugins make, with
//! the call's `label`. Once the call returns they're handed to the app, in
//! the order asked and before the selections the call returned, each made
//! against the document as the ones before it left it (a selection after a
//! delete then leaves out the deleted splats).
//!
//! They name the document the call ran on as their base, so one that an
//! undo made since has made stale is refused rather than landing on what
//! took the index (`History::apply`). Indices past the end of the document
//! the call saw (and the layers it added) are left out here, as the WIT
//! says; an edit of a layer removed since it was asked for fails when it's
//! made, and the app says why.

use crate::engine;
use crate::engine::Store;
use gw_plugin_api::gw_core::{
    Edit, LayerChange, NewLayer, SelectionMode, Snapshot, SplatCloud, SplatValues, Splats as Which,
    StateChange as Change,
};

use crate::Action;
use crate::bindings::gausswerk::plugin::editing::{Host, StateChange};
use crate::bindings::gausswerk::plugin::splat_io::Splats;
use crate::format::too_large;
use crate::host::{State, with_document};

/// An edit a call asked for, with its undo step's name.
#[derive(Debug, PartialEq)]
pub(crate) struct Labeled {
    pub label: String,
    pub edit: Edit,
}

/// A job's edits come back from a worker apart (`lane.rs`) as bytes. Only
/// the kinds `editing` makes cross.
#[cfg(wire)]
mod wire_impls {
    use super::{Change, Edit, Labeled, LayerChange, NewLayer, SplatValues, Which};
    use crate::wire::{In, Out, Result, Wire, get_cloud, put_cloud};

    fn change(c: Change) -> u8 {
        match c {
            Change::Delete => 0,
            Change::Hide => 1,
            Change::Unhide => 2,
            Change::Lock => 3,
            Change::Unlock => 4,
        }
    }

    fn get_change(input: &mut In<'_>) -> Result<Change> {
        Ok(match input.u8()? {
            0 => Change::Delete,
            1 => Change::Hide,
            2 => Change::Unhide,
            3 => Change::Lock,
            4 => Change::Unlock,
            n => return Err(format!("state change {n}")),
        })
    }

    fn put_values(out: &mut Out, v: &SplatValues) {
        out.some(v.positions.as_ref(), |out, v| out.pod(v));
        out.some(v.scales.as_ref(), |out, v| out.pod(v));
        out.some(v.rotations.as_ref(), |out, v| out.pod(v));
        out.some(v.opacities.as_ref(), |out, v| out.pod(v));
        out.some(v.sh_dc.as_ref(), |out, v| out.pod(v));
        out.some(v.sh_rest.as_ref(), |out, v| out.pod(v));
        // Values, not lengths of what follows (`In::len` checks those).
        out.u32(v.sh_rest_count as u32);
    }

    fn get_values(input: &mut In<'_>) -> Result<SplatValues> {
        Ok(SplatValues {
            positions: input.some(In::pod)?,
            scales: input.some(In::pod)?,
            rotations: input.some(In::pod)?,
            opacities: input.some(In::pod)?,
            sh_dc: input.some(In::pod)?,
            sh_rest: input.some(In::pod)?,
            sh_rest_count: input.u32()? as usize,
        })
    }

    impl Wire for Labeled {
        fn put(&self, out: &mut Out) {
            out.str(&self.label);
            match &self.edit {
                Edit::SetStates {
                    splats: Which::Indices(indices),
                    change: c,
                } => {
                    out.u8(0);
                    out.pod(indices);
                    out.u8(change(*c));
                }
                Edit::SetSplats { splats, values } => {
                    out.u8(1);
                    out.pod(splats);
                    put_values(out, values);
                }
                Edit::AddLayer {
                    name,
                    content: NewLayer::Splats(cloud),
                    settings,
                    select,
                } if settings.is_empty() => {
                    out.u8(2);
                    out.str(name);
                    put_cloud(out, cloud, true);
                    out.bool(*select);
                }
                Edit::ChangeLayer {
                    layer,
                    change: LayerChange::Visible(visible),
                } => {
                    out.u8(3);
                    out.u32(*layer as u32);
                    out.bool(*visible);
                }
                Edit::SetPluginData { key, layer, value } => {
                    out.u8(4);
                    out.str(key);
                    out.some(layer.as_ref(), |out, l| out.u32(*l as u32));
                    out.some(value.as_ref(), |out, v| out.str(v));
                }
                other => unreachable!("`editing` makes no such edit: {other:?}"),
            }
        }

        fn get(input: &mut In<'_>) -> Result<Self> {
            let label = input.str()?;
            let edit = match input.u8()? {
                0 => Edit::SetStates {
                    splats: Which::Indices(input.pod()?),
                    change: get_change(input)?,
                },
                // The values are checked against the splats when it's made.
                1 => Edit::SetSplats {
                    splats: input.pod()?,
                    values: get_values(input)?,
                },
                2 => Edit::AddLayer {
                    name: input.str()?,
                    content: NewLayer::Splats(get_cloud(input, false)?),
                    settings: Vec::new(),
                    select: input.bool()?,
                },
                3 => Edit::ChangeLayer {
                    layer: input.u32()? as usize,
                    change: LayerChange::Visible(input.bool()?),
                },
                4 => Edit::SetPluginData {
                    key: input.str()?,
                    layer: input.some(|input| Ok(input.u32()? as usize))?,
                    value: input.some(In::str)?,
                },
                n => return Err(format!("edit {n}")),
            };
            Ok(Self { label, edit })
        }
    }
}

/// A store's part in edits.
pub(crate) struct EditState {
    /// A call that may edit is running.
    open: bool,
    edits: Vec<Labeled>,
    /// Splats the call's `add-layer`s add: indices up to the lent
    /// document's splats and these name splats.
    added: usize,
    /// Bytes the edits hold, and how many they may.
    held: usize,
    room: usize,
}

impl EditState {
    pub fn new(room: usize) -> Self {
        Self {
            open: false,
            edits: Vec::new(),
            added: 0,
            held: 0,
            room,
        }
    }

    /// Keeps `edit`, which holds `bytes`.
    fn push(&mut self, label: String, edit: Edit, bytes: usize) -> Result<(), String> {
        if !self.open {
            return Err(
                "edits can only be made during `run-menu-item`, `update`, `run-job`, `input` and `hits`".into(),
            );
        }
        if self.held + bytes > self.room {
            return Err(too_large(self.room));
        }
        self.held += bytes;
        if let Edit::AddLayer {
            content: NewLayer::Splats(cloud),
            ..
        } = &edit
        {
            self.added += cloud.len();
        }
        self.edits.push(Labeled { label, edit });
        Ok(())
    }

    /// How many splats the call's edits may name.
    fn splats(&self) -> engine::Result<usize> {
        Ok(with_document(|doc| doc.splats().len())? + self.added)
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
        let edit = Edit::SetStates {
            splats: Which::Indices(within(indices, self.edit.splats()?)),
            change: change.into(),
        };
        Ok(self.edit.push(label, edit, bytes))
    }

    fn set_splats(
        &mut self,
        indices: Vec<u32>,
        values: Splats,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let sh = with_document(|doc| doc.splats().sh_rest_count)?;
        let len = self.edit.splats()?;
        let bytes = size_of_val(&indices[..]) + size(&values);
        let result = checked(values, indices.len(), sh, false).and_then(|values| {
            let (splats, values) = rows_within(indices, values, len);
            self.edit
                .push(label, Edit::SetSplats { splats, values }, bytes)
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
            .and_then(|()| checked(splats, n, sh, true))
            .and_then(|values| {
                let edit = Edit::AddLayer {
                    name,
                    content: NewLayer::Splats(into_cloud(values, n)),
                    settings: Vec::new(),
                    select,
                };
                self.edit.push(label, edit, bytes)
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
            let edit = Edit::ChangeLayer {
                layer,
                change: LayerChange::Visible(visible),
            };
            self.edit.push(label, edit, bytes)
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
        let edit = Edit::SetPluginData { key, layer, value };
        Ok(self.edit.push(label, edit, bytes))
    }
}

/// The WIT enum and the core one are separate types (the WIT one is
/// generated), so this maps between them.
impl From<StateChange> for Change {
    fn from(change: StateChange) -> Self {
        match change {
            StateChange::Delete => Self::Delete,
            StateChange::Hide => Self::Hide,
            StateChange::Unhide => Self::Unhide,
            StateChange::Lock => Self::Lock,
            StateChange::Unlock => Self::Unlock,
        }
    }
}

/// `indices` but those past `len`.
fn within(mut indices: Vec<u32>, len: usize) -> Vec<u32> {
    indices.retain(|&i| (i as usize) < len);
    indices
}

/// `indices` and their rows of `values`, but those past `len`.
fn rows_within(indices: Vec<u32>, values: SplatValues, len: usize) -> (Vec<u32>, SplatValues) {
    if indices.iter().all(|&i| (i as usize) < len) {
        return (indices, values);
    }
    let keep: Vec<bool> = indices.iter().map(|&i| (i as usize) < len).collect();
    fn rows<T: Copy>(list: Option<Vec<T>>, keep: &[bool], each: usize) -> Option<Vec<T>> {
        list.map(|list| {
            list.chunks(each.max(1))
                .zip(keep)
                .filter(|(_, k)| **k)
                .flat_map(|(row, _)| row.iter().copied())
                .collect()
        })
    }
    let n = values.sh_rest_count;
    let values = SplatValues {
        positions: rows(values.positions, &keep, 1),
        scales: rows(values.scales, &keep, 1),
        rotations: rows(values.rotations, &keep, 1),
        opacities: rows(values.opacities, &keep, 1),
        sh_dc: rows(values.sh_dc, &keep, 1),
        // A splat's coefficients are a row of `n`; none if there are none.
        sh_rest: values.sh_rest.map(|rest| match n {
            0 => rest,
            n => rows(Some(rest), &keep, n).unwrap_or_default(),
        }),
        sh_rest_count: n,
    };
    (within(indices, len), values)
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

/// `splats` as values for `n` splats with `sh` higher SH coefficients
/// each, or (unless `full`) none of some, if they are; its rotations
/// normalized. Checked here as well as when made, so that the plugin hears
/// what's wrong from the call that asked.
fn checked(splats: Splats, n: usize, sh: usize, full: bool) -> Result<SplatValues, String> {
    // Each list as `N`-value items, if it has any.
    fn items<const N: usize>(
        name: &str,
        list: Vec<f32>,
        n: usize,
        full: bool,
    ) -> Result<Option<Vec<[f32; N]>>, String> {
        Ok(flat(name, list, n, N, full)?.map(|list| list.as_chunks().0.to_vec()))
    }
    // `as_chunks` (above) views a flat list as `[f32; N]` items.
    fn flat(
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
    Ok(SplatValues {
        positions: items("positions", splats.positions, n, full)?,
        scales: items("scales", splats.scales, n, full)?,
        rotations,
        opacities: flat("opacities", splats.opacities, n, 1, full)?,
        sh_dc: items("colors", splats.colors, n, full)?,
        sh_rest: flat("sh-rest", splats.sh_rest, n, sh, full)?,
        sh_rest_count: sh,
    })
}

/// The `n` splats of `values`, every value there.
fn into_cloud(values: SplatValues, n: usize) -> SplatCloud {
    SplatCloud {
        positions: values.positions.unwrap_or_default(),
        scales: values.scales.unwrap_or_default(),
        rotations: values.rotations.unwrap_or_default(),
        opacities: values.opacities.unwrap_or_default(),
        sh_dc: values.sh_dc.unwrap_or_default(),
        sh_rest: values.sh_rest.unwrap_or_default(),
        sh_rest_count: values.sh_rest_count,
        ..SplatCloud::with_capacity(n, 0)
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
    state.added = 0;
    let result = f(store);
    let state = &mut store.data_mut().edit;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.edits.clear();
    }
    result
}

/// The edits the last call asked for.
pub(crate) fn take(store: &mut Store<State>) -> Vec<Labeled> {
    let state = &mut store.data_mut().edit;
    state.held = 0;
    state.added = 0;
    std::mem::take(&mut state.edits)
}

/// How many splats `edits` add.
pub(crate) fn added(edits: &[Labeled]) -> usize {
    let added = |e: &Labeled| match &e.edit {
        Edit::AddLayer {
            content: NewLayer::Splats(cloud),
            ..
        } => cloud.len(),
        _ => 0,
    };
    edits.iter().map(added).sum()
}

/// A `select` action's edit: the splats at `indices` but those past `len`
/// combined with the selection as `mode` says.
pub(crate) fn select(indices: Vec<u32>, mode: SelectionMode, label: String, len: usize) -> Labeled {
    let edit = Edit::Select {
        splats: Which::Indices(within(indices, len)),
        mode,
    };
    Labeled { label, edit }
}

/// What a finished job or a tool's hits come to: `edits`, then the
/// selections among `actions`, as one undoable edit, and the GPU work to
/// do after it.
pub(crate) struct Outcome {
    /// Named by its one part's label, or else by the call.
    pub edit: Option<Labeled>,
    /// The `select-by-filter`s and `set-splat-colors` among the actions,
    /// in order: they need the app's editor context, which the call that
    /// asked for them didn't have, so they're done after `edit`
    /// (`crate::apply_gpu`).
    pub gpu: Vec<Action>,
    /// The last status asked for.
    pub status: Option<String>,
}

/// The [`Outcome`] of `edits` and `actions` asked for by a call named
/// `name`, for `doc`.
pub(crate) fn outcome(
    name: &str,
    actions: Vec<Action>,
    mut edits: Vec<Labeled>,
    doc: &Snapshot,
) -> Outcome {
    let len = doc.splats().len() + added(&edits);
    let (mut gpu, mut status) = (Vec::new(), None);
    for action in actions {
        match action {
            Action::Select((indices, mode, label)) => {
                edits.push(select(indices, mode.into(), label, len));
            }
            Action::Status(message) => status = Some(message),
            // `@` names the whole action the pattern matched.
            gpu_work @ (Action::SelectByFilter(_) | Action::SetSplatColors(_)) => {
                gpu.push(gpu_work)
            }
        }
    }
    let edit = match edits.len() {
        0 => None,
        1 => edits.pop(),
        _ => Some(Labeled {
            label: name.into(),
            edit: Edit::Batch(edits.into_iter().map(|e| e.edit).collect()),
        }),
    };
    Outcome { edit, gpu, status }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gw_plugin_api::gw_core::{Document, History, Named, SplatState, assert_edit_undoes};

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

    fn labeled(label: &str, edit: Edit) -> Labeled {
        Labeled {
            label: label.into(),
            edit,
        }
    }

    #[test]
    fn values_are_checked_and_rotations_normalized() {
        let values = checked(splats(2), 2, 0, true).unwrap();
        assert_eq!(values.rotations.unwrap()[1], [1.0, 0.0, 0.0, 0.0]);
        let nan = Splats {
            opacities: vec![0.0, f32::NAN],
            ..splats(2)
        };
        assert!(checked(nan, 2, 0, true).unwrap_err().contains("finite"));
        let zero = Splats {
            rotations: vec![0.0; 8],
            ..splats(2)
        };
        assert!(checked(zero, 2, 0, true).unwrap_err().contains("zero"));
        // Kept lists may be empty, unless every one must be there.
        let some = Splats {
            positions: Vec::new(),
            ..splats(2)
        };
        assert!(
            checked(some.clone(), 2, 0, false)
                .unwrap()
                .positions
                .is_none()
        );
        assert!(checked(some, 2, 0, true).is_err());
        let rest = Splats {
            sh_rest: vec![0.0; 9],
            ..splats(2)
        };
        assert!(checked(rest, 2, 9, false).unwrap_err().contains("(9 each)"));
    }

    #[test]
    fn indices_past_the_end_are_left_out_with_their_values() {
        let values = SplatValues {
            opacities: Some(vec![1.0, 2.0, 3.0]),
            sh_rest: Some((0..27).map(|k| k as f32).collect()),
            sh_rest_count: 9,
            ..SplatValues::default()
        };
        let (indices, values) = rows_within(vec![4, 9, 2], values, 5);
        assert_eq!(indices, [4, 2]);
        assert_eq!(values.opacities.unwrap(), [1.0, 3.0]);
        let rest = values.sh_rest.unwrap();
        assert_eq!(rest.len(), 18);
        assert_eq!(rest[9], 18.0, "the third splat's row");
        assert_eq!(within(vec![0, 7, 3], 4), [0, 3]);
    }

    #[test]
    fn a_calls_edits_and_selections_are_one_step_named_by_its_one_part_or_the_call() {
        let doc = document(4);
        let hide = || {
            labeled(
                "Hide",
                Edit::SetStates {
                    splats: Which::Indices(vec![0]),
                    change: Change::Hide,
                },
            )
        };
        let one = outcome("Tool", Vec::new(), vec![hide()], &doc);
        assert_eq!(one.edit, Some(hide()));
        let select = Action::Select((
            vec![0, 1, 3, 99],
            crate::bindings::gausswerk::plugin::types::SelectionMode::Add,
            "Select".into(),
        ));
        let both = outcome("Tool", vec![select], vec![hide()], &doc)
            .edit
            .unwrap();
        assert_eq!(both.label, "Tool");
        let Edit::Batch(parts) = &both.edit else {
            panic!("{both:?}");
        };
        assert_eq!(
            parts[1],
            Edit::Select {
                splats: Which::Indices(vec![0, 1, 3]),
                mode: SelectionMode::Add,
            },
            "after the hide, past the end left out"
        );

        // Made as a compiled-in plugin's: the selection leaves out the
        // splat hidden before it.
        let mut doc = doc;
        let named = Named::new(both.label, both.edit, &doc);
        assert_eq!(History::default().apply(&mut doc, named), Ok(true));
        let selected: Vec<bool> = doc.states().iter().map(|s| s.is_selected()).collect();
        assert_eq!(selected, [false, true, false, true]);
    }

    /// Each kind of edit `editing` makes crosses to a worker apart and back
    /// as it was.
    #[cfg(wire)]
    #[test]
    fn edits_cross_as_bytes_whole() {
        use crate::wire::{decode, encode};
        let values = SplatValues {
            opacities: Some(vec![1.0, 2.0]),
            sh_rest: Some(vec![0.5; 18]),
            sh_rest_count: 9,
            ..SplatValues::default()
        };
        let edits = [
            Edit::SetStates {
                splats: Which::Indices(vec![3, 1]),
                change: Change::Unlock,
            },
            Edit::SetSplats {
                splats: vec![0, 7],
                values,
            },
            Edit::AddLayer {
                name: "more".into(),
                content: NewLayer::Splats(into_cloud(checked(splats(3), 3, 0, true).unwrap(), 3)),
                settings: Vec::new(),
                select: true,
            },
            Edit::ChangeLayer {
                layer: 12,
                change: LayerChange::Visible(true),
            },
            Edit::SetPluginData {
                key: "test/k".into(),
                layer: Some(12),
                value: None,
            },
        ];
        for edit in edits {
            let edit = labeled("Label", edit);
            let back: Labeled = decode(&encode(&edit)).unwrap();
            assert_eq!(back, edit);
        }
    }

    /// The edits `editing` makes undo and redo cleanly, as every edit does.
    #[test]
    fn edits_undo_cleanly() {
        let doc = || {
            let mut doc = document(3000);
            doc.set_flags(&[1], SplatState::LOCKED, true);
            doc.set_flags(&[2500], SplatState::SELECTED, true);
            doc
        };
        let n = 3000;
        let set = Splats {
            positions: (0..3 * n).map(|k| k as f32 * 0.5).collect(),
            opacities: vec![2.0; n],
            ..splats(n)
        };
        let values = checked(set, n, 0, false).unwrap();
        let add = Splats {
            sh_rest: vec![0.5; 1200 * 9],
            ..splats(1200)
        };
        let edits = [
            Edit::SetStates {
                splats: Which::Indices((0..3000).collect()),
                change: Change::Hide,
            },
            Edit::SetSplats {
                splats: (0..3000).collect(),
                values,
            },
            Edit::AddLayer {
                name: "more".into(),
                content: NewLayer::Splats(into_cloud(checked(add, 1200, 9, true).unwrap(), 1200)),
                settings: Vec::new(),
                select: true,
            },
            Edit::ChangeLayer {
                layer: 0,
                change: LayerChange::Visible(false),
            },
            Edit::SetPluginData {
                key: "test/k".into(),
                layer: Some(0),
                value: Some("v".into()),
            },
        ];
        for edit in edits {
            assert_eq!(assert_edit_undoes(&mut doc(), edit), Ok(true));
        }
    }
}
