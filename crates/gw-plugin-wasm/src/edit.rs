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
use gw_plugin_api::glam::{Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::lattice::{Interpolation, Lattice};
use gw_plugin_api::gw_core::lighting::LightingSettings;
use gw_plugin_api::gw_core::paint::{Paint, PaintMode};
use gw_plugin_api::gw_core::scene_setup::SceneMove;
use gw_plugin_api::gw_core::{
    Edit, LayerChange, NewLayer, SelectionMode, Snapshot, SplatCloud, SplatValues, Splats as Which,
    StateChange as Change, Trs,
};

use crate::Action;
use crate::bindings::gausswerk::plugin::editing::{
    Host, HostPaint, HostStep, SplatSet, StateChange,
};
use crate::bindings::gausswerk::plugin::host::{Measurement as WitMeasurement, SettingValue};
use crate::bindings::gausswerk::plugin::splat_io::Splats;
use crate::bindings::gausswerk::plugin::types::SelectionMode as WitMode;
use crate::engine::Resource;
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
    use super::{
        Change, Edit, Interpolation, Labeled, Lattice, LayerChange, Mat4, NewLayer, Paint,
        PaintMode, Quat, SceneMove, SelectionMode, SplatValues, Trs, Vec3, Which,
    };
    use crate::wire::{In, Out, Result, Wire, get_cloud, put_cloud};

    fn put_which(out: &mut Out, which: &Which) {
        match which {
            Which::Indices(indices) => {
                out.u8(0);
                out.pod(indices);
            }
            Which::Mask(words) => {
                out.u8(1);
                out.pod(words);
            }
            Which::All => out.u8(2),
            Which::Selected => out.u8(3),
            Which::Unselected => out.u8(4),
            Which::Layer(layer) => {
                out.u8(5);
                out.u32(*layer as u32);
            }
        }
    }

    fn get_which(input: &mut In<'_>) -> Result<Which> {
        Ok(match input.u8()? {
            0 => Which::Indices(input.pod()?),
            1 => Which::Mask(input.pod()?),
            2 => Which::All,
            3 => Which::Selected,
            4 => Which::Unselected,
            5 => Which::Layer(input.u32()? as usize),
            n => return Err(format!("splats {n}")),
        })
    }

    fn mode(mode: SelectionMode) -> u8 {
        match mode {
            SelectionMode::Set => 0,
            SelectionMode::Add => 1,
            SelectionMode::Subtract => 2,
            SelectionMode::Intersect => 3,
        }
    }

    fn get_mode(input: &mut In<'_>) -> Result<SelectionMode> {
        Ok(match input.u8()? {
            0 => SelectionMode::Set,
            1 => SelectionMode::Add,
            2 => SelectionMode::Subtract,
            3 => SelectionMode::Intersect,
            n => return Err(format!("selection mode {n}")),
        })
    }

    fn put_paint(out: &mut Out, paint: &Paint) {
        // Taken apart, so that a field added to `Paint` is added here too.
        let Paint {
            recolor,
            color,
            mode,
            strength,
            flatten,
            set_opacity,
            opacity,
        } = *paint;
        out.bool(recolor);
        out.floats(&color.to_array());
        out.u8(match mode {
            PaintMode::Paint => 0,
            PaintMode::Tint => 1,
        });
        out.f32(strength);
        out.f32(flatten);
        out.bool(set_opacity);
        out.f32(opacity);
    }

    fn get_paint(input: &mut In<'_>) -> Result<Paint> {
        Ok(Paint {
            recolor: input.bool()?,
            color: Vec3::from_array(input.floats()?),
            mode: match input.u8()? {
                0 => PaintMode::Paint,
                1 => PaintMode::Tint,
                n => return Err(format!("paint mode {n}")),
            },
            strength: input.f32()?,
            flatten: input.f32()?,
            set_opacity: input.bool()?,
            opacity: input.f32()?,
        })
    }

    fn put_lattice(out: &mut Out, lattice: &Lattice) {
        out.floats(&lattice.origin.to_array());
        out.floats(&lattice.rotation.to_array());
        out.floats(&lattice.size.to_array());
        for n in lattice.resolution() {
            out.u32(n as u32);
        }
        out.u8(match lattice.interpolation {
            Interpolation::Smooth => 0,
            Interpolation::Linear => 1,
        });
        let points: Vec<[f32; 3]> = lattice.points.iter().map(|p| p.to_array()).collect();
        out.pod(&points);
    }

    fn get_lattice(input: &mut In<'_>) -> Result<Lattice> {
        let origin = Vec3::from_array(input.floats()?);
        let rotation = Quat::from_array(input.floats()?);
        let size = Vec3::from_array(input.floats()?);
        let resolution = [input.u32()?, input.u32()?, input.u32()?].map(|n| n as usize);
        let interpolation = match input.u8()? {
            0 => Interpolation::Smooth,
            1 => Interpolation::Linear,
            n => return Err(format!("interpolation {n}")),
        };
        let points: Vec<[f32; 3]> = input.pod()?;
        let points = points.into_iter().map(Vec3::from_array).collect();
        Lattice::from_parts(origin, rotation, size, resolution, interpolation, points)
            .map_err(String::from)
    }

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

    /// The parts of a layer `editing` sets.
    fn put_change(out: &mut Out, change: &LayerChange) {
        match change {
            LayerChange::Visible(visible) => {
                out.u8(0);
                out.bool(*visible);
            }
            LayerChange::Name(name) => {
                out.u8(1);
                out.str(name);
            }
            LayerChange::Transform(t) => {
                out.u8(2);
                out.floats(&t.translation.to_array());
                out.floats(&t.rotation.to_array());
                out.floats(&t.scale.to_array());
            }
            LayerChange::Relit(relit) => {
                out.u8(3);
                out.bool(*relit);
            }
            other => unreachable!("`editing` sets no such part: {other:?}"),
        }
    }

    fn get_change_of_layer(input: &mut In<'_>) -> Result<LayerChange> {
        Ok(match input.u8()? {
            0 => LayerChange::Visible(input.bool()?),
            1 => LayerChange::Name(input.str()?),
            2 => LayerChange::Transform(Trs {
                translation: Vec3::from_array(input.floats()?),
                rotation: Quat::from_array(input.floats()?),
                scale: Vec3::from_array(input.floats()?),
            }),
            3 => LayerChange::Relit(input.bool()?),
            n => return Err(format!("layer change {n}")),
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
            put_edit(out, &self.edit);
        }

        fn get(input: &mut In<'_>) -> Result<Self> {
            let label = input.str()?;
            let edit = get_edit(input)?;
            Ok(Self { label, edit })
        }
    }

    fn put_edit(out: &mut Out, edit: &Edit) {
        match edit {
            Edit::SetStates { splats, change: c } => {
                out.u8(0);
                put_which(out, splats);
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
            Edit::ChangeLayer { layer, change } => {
                out.u8(3);
                out.u32(*layer as u32);
                put_change(out, change);
            }
            Edit::SetPluginData { key, layer, value } => {
                out.u8(4);
                out.str(key);
                out.some(layer.as_ref(), |out, l| out.u32(*l as u32));
                out.some(value.as_ref(), |out, v| out.str(v));
            }
            Edit::RemoveLayer { layer } => {
                out.u8(5);
                out.u32(*layer as u32);
            }
            Edit::DuplicateLayer { layer } => {
                out.u8(6);
                out.u32(*layer as u32);
            }
            Edit::MoveLayer {
                layer,
                target,
                above,
            } => {
                out.u8(7);
                out.u32(*layer as u32);
                out.u32(*target as u32);
                out.bool(*above);
            }
            Edit::MergeLayer { src, dst } => {
                out.u8(8);
                out.u32(*src as u32);
                out.u32(*dst as u32);
            }
            Edit::ApplyCrop { layer } => {
                out.u8(9);
                out.u32(*layer as u32);
            }
            Edit::ReduceSh { layer, keep } => {
                out.u8(10);
                out.u32(*layer as u32);
                out.u8(*keep);
            }
            Edit::MoveScene { scene_move } => {
                out.u8(11);
                out.floats(&scene_move.rotation.to_array());
                out.f32(scene_move.scale);
                out.floats(&scene_move.translation.to_array());
            }
            Edit::SetUnits { per_meter } => {
                out.u8(12);
                out.some(per_meter.as_ref(), |out, u| out.f32(*u));
            }
            Edit::MoveSelection { delta, soft } => {
                out.u8(13);
                out.floats(&delta.to_cols_array());
                out.some(soft.as_ref(), |out, r| out.f32(*r));
            }
            Edit::MergeSplats {
                splats,
                sizes,
                weights,
                merged,
            } => {
                out.u8(14);
                out.pod(splats);
                out.pod(sizes);
                out.pod(weights);
                put_cloud(out, merged, true);
            }
            Edit::Paint {
                splats,
                weights,
                paint,
            } => {
                out.u8(15);
                out.pod(splats);
                out.pod(weights);
                put_paint(out, paint);
            }
            Edit::Deform { lattice } => {
                out.u8(16);
                put_lattice(out, lattice);
            }
            Edit::Select { splats, mode: m } => {
                out.u8(17);
                put_which(out, splats);
                out.u8(mode(*m));
            }
            Edit::SetLighting { lighting } => {
                out.u8(18);
                crate::host::put_lighting(out, lighting);
            }
            Edit::AddMeasurement { measurement } => {
                out.u8(19);
                crate::measure::put(out, measurement);
            }
            Edit::ChangeMeasurement { index, measurement } => {
                out.u8(20);
                out.u32(*index as u32);
                crate::measure::put(out, measurement);
            }
            Edit::RemoveMeasurement { index } => {
                out.u8(21);
                out.u32(*index as u32);
            }
            Edit::Batch(parts) => {
                out.u8(22);
                out.len(parts.len());
                parts.iter().for_each(|part| put_edit(out, part));
            }
            other => unreachable!("`editing` makes no such edit: {other:?}"),
        }
    }

    fn get_edit(input: &mut In<'_>) -> Result<Edit> {
        Ok(match input.u8()? {
            0 => Edit::SetStates {
                splats: get_which(input)?,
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
                change: get_change_of_layer(input)?,
            },
            4 => Edit::SetPluginData {
                key: input.str()?,
                layer: input.some(|input| Ok(input.u32()? as usize))?,
                value: input.some(In::str)?,
            },
            5 => Edit::RemoveLayer {
                layer: input.u32()? as usize,
            },
            6 => Edit::DuplicateLayer {
                layer: input.u32()? as usize,
            },
            7 => Edit::MoveLayer {
                layer: input.u32()? as usize,
                target: input.u32()? as usize,
                above: input.bool()?,
            },
            8 => Edit::MergeLayer {
                src: input.u32()? as usize,
                dst: input.u32()? as usize,
            },
            9 => Edit::ApplyCrop {
                layer: input.u32()? as usize,
            },
            10 => Edit::ReduceSh {
                layer: input.u32()? as usize,
                keep: input.u8()?,
            },
            11 => Edit::MoveScene {
                scene_move: SceneMove {
                    rotation: Quat::from_array(input.floats()?),
                    scale: input.f32()?,
                    translation: Vec3::from_array(input.floats()?),
                },
            },
            12 => Edit::SetUnits {
                per_meter: input.some(In::f32)?,
            },
            13 => Edit::MoveSelection {
                delta: Mat4::from_cols_array(&input.floats()?),
                soft: input.some(In::f32)?,
            },
            14 => Edit::MergeSplats {
                splats: input.pod()?,
                sizes: input.pod()?,
                weights: input.pod()?,
                merged: get_cloud(input, false)?,
            },
            15 => Edit::Paint {
                splats: input.pod()?,
                weights: input.pod()?,
                paint: get_paint(input)?,
            },
            16 => Edit::Deform {
                lattice: get_lattice(input)?,
            },
            17 => Edit::Select {
                splats: get_which(input)?,
                mode: get_mode(input)?,
            },
            18 => Edit::SetLighting {
                lighting: crate::host::get_lighting(input)?,
            },
            19 => Edit::AddMeasurement {
                measurement: crate::measure::get(input)?,
            },
            20 => Edit::ChangeMeasurement {
                index: input.u32()? as usize,
                measurement: crate::measure::get(input)?,
            },
            21 => Edit::RemoveMeasurement {
                index: input.u32()? as usize,
            },
            22 => Edit::Batch(
                (0..input.len()?)
                    .map(|_| get_edit(input))
                    .collect::<Result<_>>()?,
            ),
            n => return Err(format!("edit {n}")),
        })
    }
}

/// The host's side of a `step` handle: which step it opened. Public
/// because the bindings name it in their public types.
pub struct Step {
    id: u64,
}

/// The step open in the call under way: its edits are `edits[start..]`.
struct OpenStep {
    id: u64,
    label: String,
    start: usize,
}

/// A store's part in edits.
pub(crate) struct EditState {
    /// A call that may edit is running.
    open: bool,
    edits: Vec<Labeled>,
    step: Option<OpenStep>,
    /// Steps opened so far, which numbers the next.
    steps: u64,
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
            step: None,
            steps: 0,
            added: 0,
            held: 0,
            room,
        }
    }

    /// Keeps `edit`, which holds `bytes`.
    fn push(&mut self, label: String, edit: Edit, bytes: usize) -> Result<(), String> {
        self.check_open()?;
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

    fn check_open(&self) -> Result<(), String> {
        if self.open {
            return Ok(());
        }
        Err(concat!(
            "edits can only be made during ",
            crate::asking_calls!(),
            ", ",
            crate::tool_calls!(),
            ", `hits` and `run-job`"
        )
        .into())
    }

    /// Opens a step named `label`: the edits from here on are one.
    fn open_step(&mut self, label: String) -> Result<u64, String> {
        self.check_open()?;
        if self.step.is_some() {
            return Err("a step is open already: steps don't nest".into());
        }
        self.steps += 1;
        self.step = Some(OpenStep {
            id: self.steps,
            label,
            start: self.edits.len(),
        });
        Ok(self.steps)
    }

    /// Makes the open step's edits one, named its label, and closes it.
    fn close_step(&mut self) {
        let Some(step) = self.step.take() else {
            return;
        };
        let parts: Vec<Edit> = self.edits.drain(step.start..).map(|e| e.edit).collect();
        let edit = match <[Edit; 1]>::try_from(parts) {
            Ok([one]) => one,
            Err(parts) if parts.is_empty() => return,
            Err(parts) => Edit::Batch(parts),
        };
        self.edits.push(Labeled {
            label: step.label,
            edit,
        });
    }

    /// Takes back step `id`'s edits and closes it, if it's the one open.
    fn cancel_step(&mut self, id: u64) -> Result<(), String> {
        match &self.step {
            Some(step) if step.id == id => {
                self.edits.truncate(step.start);
                self.added = added(&self.edits);
                self.step = None;
                Ok(())
            }
            _ => Err("the step is closed".into()),
        }
    }

    /// How many splats the call's edits may name.
    fn splats(&self) -> engine::Result<usize> {
        Ok(with_document(|doc| doc.splats().len())? + self.added)
    }

    /// The lighting as the call's edits leave it: its last `set-setting`'s,
    /// else the lent document's.
    fn lighting(&self) -> engine::Result<LightingSettings> {
        let set = flat(&self.edits).into_iter().rev().find_map(|e| match e {
            Edit::SetLighting { lighting } => Some(lighting.clone()),
            _ => None,
        });
        match set {
            Some(lighting) => Ok(lighting),
            None => with_document(|doc| doc.lighting().clone()),
        }
    }

    /// Keeps `lighting`: in the last edit if that sets the lighting with
    /// `label` too (and is in the open step, if one is), so that settings
    /// in a row are one undo step.
    fn push_lighting(&mut self, label: String, lighting: LightingSettings) -> Result<(), String> {
        let start = self.step.as_ref().map_or(0, |s| s.start);
        if self.open
            && self.edits.len() > start
            && let Some(Labeled {
                label: last,
                edit: Edit::SetLighting { lighting: kept },
            }) = self.edits.last_mut()
            && *last == label
        {
            *kept = lighting;
            return Ok(());
        }
        let bytes = label.len() + size_of::<LightingSettings>();
        self.push(label, Edit::SetLighting { lighting }, bytes)
    }

    /// Measurement `index`, if the scene has it once the call's edits
    /// before are made.
    fn measurement(&self, index: u32) -> engine::Result<Result<usize, String>> {
        let kept = with_document(|doc| doc.measurements().len())?;
        let count = flat(&self.edits).into_iter().fold(kept, |n, e| match e {
            Edit::AddMeasurement { .. } => n + 1,
            Edit::RemoveMeasurement { .. } => n.saturating_sub(1),
            _ => n,
        });
        let index = index as usize;
        Ok((index < count)
            .then_some(index)
            .ok_or_else(|| format!("no measurement {index}")))
    }
}

impl Host for State {
    fn open_step(&mut self, label: String) -> engine::Result<Result<Resource<Step>, String>> {
        Ok(match self.edit.open_step(label) {
            Ok(id) => Ok(self.table.push(Step { id })?),
            Err(e) => Err(e),
        })
    }

    fn set_setting(
        &mut self,
        name: String,
        value: SettingValue,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let mut lighting = self.edit.lighting()?;
        Ok(crate::settings::set(&mut lighting, &name, value)
            .and_then(|()| self.edit.push_lighting(label, lighting)))
    }

    fn add_measurement(
        &mut self,
        measurement: WitMeasurement,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        Ok(
            crate::measure::from_wit(measurement).and_then(|measurement| {
                let bytes = label.len() + crate::measure::bytes(&measurement);
                self.edit
                    .push(label, Edit::AddMeasurement { measurement }, bytes)
            }),
        )
    }

    fn change_measurement(
        &mut self,
        index: u32,
        measurement: WitMeasurement,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let index = self.edit.measurement(index)?;
        Ok(index.and_then(|index| {
            let measurement = crate::measure::from_wit(measurement)?;
            let bytes = label.len() + crate::measure::bytes(&measurement);
            let edit = Edit::ChangeMeasurement { index, measurement };
            self.edit.push(label, edit, bytes)
        }))
    }

    fn remove_measurement(
        &mut self,
        index: u32,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let index = self.edit.measurement(index)?;
        Ok(index.and_then(|index| {
            let bytes = label.len();
            self.edit
                .push(label, Edit::RemoveMeasurement { index }, bytes)
        }))
    }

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

    fn remove_layer(&mut self, layer: u32, label: String) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| Ok(Edit::RemoveLayer { layer }))
    }

    fn duplicate_layer(&mut self, layer: u32, label: String) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| Ok(Edit::DuplicateLayer { layer }))
    }

    fn move_layer(
        &mut self,
        layer: u32,
        target: u32,
        above: bool,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let target = crate::app_control::live_layer(target)?;
        self.layer_edit(layer, label, |layer| {
            Ok(Edit::MoveLayer {
                layer,
                target: target?,
                above,
            })
        })
    }

    fn merge_layer(
        &mut self,
        src: u32,
        dst: u32,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let dst = crate::app_control::live_layer(dst)?;
        self.layer_edit(src, label, |src| Ok(Edit::MergeLayer { src, dst: dst? }))
    }

    fn set_layer_name(
        &mut self,
        layer: u32,
        name: String,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| {
            if name.trim().is_empty() {
                return Err("an empty name".into());
            }
            Ok(Edit::ChangeLayer {
                layer,
                change: LayerChange::Name(name),
            })
        })
    }

    fn set_layer_transform(
        &mut self,
        layer: u32,
        translation: Vec<f32>,
        rotation: Vec<f32>,
        scale: Vec<f32>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| {
            let scale = Vec3::from(floats::<3>("scale", &scale)?);
            if scale.cmpeq(Vec3::ZERO).any() {
                return Err("a scale of zero".into());
            }
            let trs = Trs {
                translation: floats::<3>("translation", &translation)?.into(),
                rotation: rotation_from(&rotation)?,
                scale,
            };
            Ok(Edit::ChangeLayer {
                layer,
                change: LayerChange::Transform(trs),
            })
        })
    }

    fn set_layer_relit(
        &mut self,
        layer: u32,
        relit: bool,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| {
            Ok(Edit::ChangeLayer {
                layer,
                change: LayerChange::Relit(relit),
            })
        })
    }

    fn apply_crop(&mut self, layer: u32, label: String) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| Ok(Edit::ApplyCrop { layer }))
    }

    fn reduce_sh(
        &mut self,
        layer: u32,
        keep: u8,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        self.layer_edit(layer, label, |layer| match keep {
            0..=3 => Ok(Edit::ReduceSh { layer, keep }),
            _ => Err(format!("{keep} SH bands to keep (0 to 3)")),
        })
    }

    fn move_scene(
        &mut self,
        rotation: Vec<f32>,
        scale: f32,
        translation: Vec<f32>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let scene_move = || -> Result<Edit, String> {
            if !(scale.is_finite() && scale > 0.0) {
                return Err(format!("a scale of {scale} (a positive number expected)"));
            }
            Ok(Edit::MoveScene {
                scene_move: SceneMove {
                    rotation: rotation_from(&rotation)?,
                    scale,
                    translation: floats::<3>("translation", &translation)?.into(),
                },
            })
        };
        let bytes = label.len();
        Ok(scene_move().and_then(|edit| self.edit.push(label, edit, bytes)))
    }

    fn set_units(
        &mut self,
        per_meter: Option<f32>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        if per_meter.is_some_and(|u| !(u.is_finite() && u > 0.0)) {
            return Ok(Err("units per meter must be a positive number".into()));
        }
        let bytes = label.len();
        Ok(self.edit.push(label, Edit::SetUnits { per_meter }, bytes))
    }

    fn move_selection(
        &mut self,
        delta: Vec<f32>,
        soft: Option<f32>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let edit = || -> Result<Edit, String> {
            let delta = Mat4::from_cols_array(&floats::<16>("delta", &delta)?);
            if soft.is_some_and(|r| !(r.is_finite() && r > 0.0)) {
                return Err("a soft radius must be a positive number".into());
            }
            Ok(Edit::MoveSelection { delta, soft })
        };
        let bytes = label.len();
        Ok(edit().and_then(|edit| self.edit.push(label, edit, bytes)))
    }

    fn merge_splats(
        &mut self,
        splats: Vec<u32>,
        sizes: Vec<u32>,
        weights: Vec<f32>,
        merged: Splats,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let len = self.edit.splats()?;
        let bytes = size_of_val(&splats[..]) + size_of_val(&sizes[..]) + size(&merged);
        let groups = sizes.len();
        let edit = || -> Result<Edit, String> {
            let total: u64 = sizes.iter().map(|&s| u64::from(s)).sum();
            if sizes.contains(&0) || total != splats.len() as u64 {
                return Err("each group needs a splat, and `sizes` must add up to `splats`".into());
            }
            if weights.len() != splats.len() || !weights.iter().all(|w| w.is_finite() && *w >= 0.0)
            {
                return Err("`weights` needs a weight, not negative, per splat".into());
            }
            if let Some(past) = splats.iter().find(|&&i| i as usize >= len) {
                return Err(format!("no splat {past}"));
            }
            if merged.opacities.len() != groups {
                return Err(format!(
                    "{} merged splats for {groups} groups",
                    merged.opacities.len()
                ));
            }
            let sh = merged.sh_rest.len() / groups.max(1);
            check_sh(sh)?;
            let merged = into_cloud(checked(merged, groups, sh, true)?, groups);
            Ok(Edit::MergeSplats {
                splats,
                sizes,
                weights,
                merged,
            })
        };
        Ok(edit().and_then(|edit| self.edit.push(label, edit, bytes)))
    }

    fn paint_splats(
        &mut self,
        splats: Vec<u32>,
        weights: Vec<f32>,
        paint: Resource<PaintSettings>,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let paint = self.table.get(&paint)?.0;
        if weights.len() != splats.len() || !weights.iter().all(|w| (0.0..=1.0).contains(w)) {
            return Ok(Err("`weights` needs a weight, 0 to 1, per splat".into()));
        }
        let len = self.edit.splats()?;
        let bytes = size_of_val(&splats[..]) + size_of_val(&weights[..]) + label.len();
        let (splats, weights) = splats
            .into_iter()
            .zip(weights)
            .filter(|&(i, _)| (i as usize) < len)
            .unzip();
        let edit = Edit::Paint {
            splats,
            weights,
            paint,
        };
        Ok(self.edit.push(label, edit, bytes))
    }

    fn deform(
        &mut self,
        origin: Vec<f32>,
        rotation: Vec<f32>,
        size: Vec<f32>,
        resolution: Vec<u32>,
        points: Vec<f32>,
        interpolation: String,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let bytes = size_of_val(&points[..]) + label.len();
        let edit = || -> Result<Edit, String> {
            let resolution = resolution
                .iter()
                .map(|&n| n as usize)
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| format!("{} values in `resolution` (3 expected)", resolution.len()))?;
            if !points.len().is_multiple_of(3) || !points.iter().all(|v| v.is_finite()) {
                return Err("`points` needs x, y and z, finite, per point".into());
            }
            let interpolation = match interpolation.as_str() {
                "smooth" => Interpolation::Smooth,
                "linear" => Interpolation::Linear,
                other => return Err(format!("no interpolation `{other}`")),
            };
            let lattice = Lattice::from_parts(
                floats::<3>("origin", &origin)?.into(),
                rotation_from(&rotation)?,
                floats::<3>("size", &size)?.into(),
                resolution,
                interpolation,
                points
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&p| p.into())
                    .collect(),
            )?;
            Ok(Edit::Deform { lattice })
        };
        Ok(edit().and_then(|edit| self.edit.push(label, edit, bytes)))
    }

    fn select_set(
        &mut self,
        splats: SplatSet,
        mode: WitMode,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let bytes = set_size(&splats) + label.len();
        let edit = self.which(splats)?.map(|splats| Edit::Select {
            splats,
            mode: mode.into(),
        });
        Ok(edit.and_then(|edit| self.edit.push(label, edit, bytes)))
    }

    fn change_set_states(
        &mut self,
        splats: SplatSet,
        change: StateChange,
        label: String,
    ) -> engine::Result<Result<(), String>> {
        let bytes = set_size(&splats) + label.len();
        let edit = self.which(splats)?.map(|splats| Edit::SetStates {
            splats,
            change: change.into(),
        });
        Ok(edit.and_then(|edit| self.edit.push(label, edit, bytes)))
    }
}

/// The host's side of a `paint` handle: the settings it's been given.
pub struct PaintSettings(Paint);

impl PaintSettings {
    /// Sets `value` if it's 0 to 1, with `set`.
    fn unit(
        &mut self,
        name: &str,
        value: f32,
        set: impl FnOnce(&mut Paint, f32),
    ) -> Result<(), String> {
        match (0.0..=1.0).contains(&value) {
            true => {
                set(&mut self.0, value);
                Ok(())
            }
            false => Err(format!("a {name} of {value} (0 to 1 expected)")),
        }
    }
}

impl HostStep for State {
    fn cancel(&mut self, step: Resource<Step>) -> engine::Result<Result<(), String>> {
        let id = self.table.get(&step)?.id;
        Ok(self.edit.cancel_step(id))
    }

    // Dropping the handle closes its step, if it's still open.
    fn drop(&mut self, step: Resource<Step>) -> engine::Result<()> {
        let id = self.table.delete(step)?.id;
        if self.edit.step.as_ref().is_some_and(|s| s.id == id) {
            self.edit.close_step();
        }
        Ok(())
    }
}

impl HostPaint for State {
    fn new(&mut self) -> engine::Result<Resource<PaintSettings>> {
        Ok(self.table.push(PaintSettings(Paint::default()))?)
    }

    fn set_color(
        &mut self,
        paint: Resource<PaintSettings>,
        color: Option<(f32, f32, f32)>,
    ) -> engine::Result<Result<(), String>> {
        let settings = self.table.get_mut(&paint)?;
        let Some((r, g, b)) = color else {
            settings.0.recolor = false;
            return Ok(Ok(()));
        };
        if ![r, g, b].iter().all(|c| (0.0..=1.0).contains(c)) {
            return Ok(Err(format!(
                "a color of {r}, {g}, {b} (0 to 1 each expected)"
            )));
        }
        settings.0.recolor = true;
        settings.0.color = Vec3::new(r, g, b);
        Ok(Ok(()))
    }

    fn set_mode(
        &mut self,
        paint: Resource<PaintSettings>,
        mode: String,
    ) -> engine::Result<Result<(), String>> {
        let settings = self.table.get_mut(&paint)?;
        settings.0.mode = match mode.as_str() {
            "paint" => PaintMode::Paint,
            "tint" => PaintMode::Tint,
            other => return Ok(Err(format!("no paint mode `{other}`"))),
        };
        Ok(Ok(()))
    }

    fn set_strength(
        &mut self,
        paint: Resource<PaintSettings>,
        strength: f32,
    ) -> engine::Result<Result<(), String>> {
        let settings = self.table.get_mut(&paint)?;
        Ok(settings.unit("strength", strength, |p, v| p.strength = v))
    }

    fn set_flatten(
        &mut self,
        paint: Resource<PaintSettings>,
        flatten: f32,
    ) -> engine::Result<Result<(), String>> {
        let settings = self.table.get_mut(&paint)?;
        Ok(settings.unit("flatten", flatten, |p, v| p.flatten = v))
    }

    fn set_opacity(
        &mut self,
        paint: Resource<PaintSettings>,
        opacity: Option<f32>,
    ) -> engine::Result<Result<(), String>> {
        let settings = self.table.get_mut(&paint)?;
        let Some(opacity) = opacity else {
            settings.0.set_opacity = false;
            return Ok(Ok(()));
        };
        Ok(settings.unit("opacity", opacity, |p, v| {
            p.set_opacity = true;
            p.opacity = v;
        }))
    }

    fn drop(&mut self, paint: Resource<PaintSettings>) -> engine::Result<()> {
        self.table.delete(paint)?;
        Ok(())
    }
}

impl State {
    /// The splats `set` names, but those past the end of the document.
    fn which(&self, set: SplatSet) -> engine::Result<Result<Which, String>> {
        Ok(Ok(match set {
            SplatSet::All => Which::All,
            SplatSet::Selected => Which::Selected,
            SplatSet::Unselected => Which::Unselected,
            SplatSet::Layer(layer) => match crate::app_control::live_layer(layer)? {
                Ok(layer) => Which::Layer(layer),
                Err(why) => return Ok(Err(why)),
            },
            SplatSet::Mask(words) => Which::mask_within(words, self.edit.splats()?),
        }))
    }

    /// Keeps the edit `make` makes of layer `layer`, if it's there.
    fn layer_edit(
        &mut self,
        layer: u32,
        label: String,
        make: impl FnOnce(usize) -> Result<Edit, String>,
    ) -> engine::Result<Result<(), String>> {
        let layer = crate::app_control::live_layer(layer)?;
        let bytes = label.len();
        Ok(layer
            .and_then(make)
            .and_then(|edit| self.edit.push(label, edit, bytes)))
    }
}

/// `list` as `N` finite values, named `name` in what's wrong.
fn floats<const N: usize>(name: &str, list: &[f32]) -> Result<[f32; N], String> {
    let values: [f32; N] = list
        .try_into()
        .map_err(|_| format!("{} values in `{name}` ({N} expected)", list.len()))?;
    match values.iter().all(|v| v.is_finite()) {
        true => Ok(values),
        false => Err(format!("`{name}` has values that aren't finite")),
    }
}

/// The rotation `wxyz` is, w, x, y, z, normalized.
fn rotation_from(wxyz: &[f32]) -> Result<Quat, String> {
    let [w, x, y, z] = floats::<4>("rotation", wxyz)?;
    let q = Quat::from_xyzw(x, y, z, w);
    let length = q.length();
    if !(length > 1e-12 && length.is_finite()) {
        return Err("a rotation of zero length".into());
    }
    Ok(q / length)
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

/// The bytes `set` holds.
fn set_size(set: &SplatSet) -> usize {
    match set {
        SplatSet::Mask(words) => size_of_val(&words[..]),
        _ => 0,
    }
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

/// Calls `f` (one of [`crate::asking_calls`] or [`crate::tool_calls`], a
/// tool's `hits` or `run-job`) with edits allowed.
/// They're kept in the store for [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    let state = &mut store.data_mut().edit;
    state.open = true;
    state.edits.clear();
    state.step = None;
    state.held = 0;
    state.added = 0;
    let result = f(store);
    let state = &mut store.data_mut().edit;
    // A step still open closes with its call.
    state.close_step();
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
    let added = |e: &Edit| match e {
        Edit::AddLayer {
            content: NewLayer::Splats(cloud),
            ..
        } => cloud.len(),
        _ => 0,
    };
    flat(edits).into_iter().map(added).sum()
}

/// `edits`, with a step's batch as its parts, in order.
fn flat(edits: &[Labeled]) -> Vec<&Edit> {
    // `'a` ties the edits gathered to the one they're borrowed from.
    fn gather<'a>(edit: &'a Edit, into: &mut Vec<&'a Edit>) {
        match edit {
            Edit::Batch(parts) => parts.iter().for_each(|p| gather(p, into)),
            edit => into.push(edit),
        }
    }
    let mut all = Vec::new();
    edits.iter().for_each(|e| gather(&e.edit, &mut all));
    all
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

    /// A turned lattice around splats 0 to 9 of [`document`], a corner
    /// moved.
    fn bent_lattice() -> Lattice {
        let mut lattice = Lattice::around(
            Vec3::new(0.0, -1.0, -1.0),
            Vec3::new(9.0, 1.0, 1.0),
            Quat::from_rotation_z(0.25),
            [3, 2, 2],
            Interpolation::Linear,
        );
        lattice.points[0] += Vec3::Y;
        lattice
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
        use gw_plugin_api::gw_core::measure::{MeasureKind, Measurement};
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
            Edit::RemoveLayer { layer: 2 },
            Edit::DuplicateLayer { layer: 2 },
            Edit::MoveLayer {
                layer: 2,
                target: 0,
                above: true,
            },
            Edit::MergeLayer { src: 2, dst: 1 },
            Edit::ChangeLayer {
                layer: 1,
                change: LayerChange::Name("n".into()),
            },
            Edit::ChangeLayer {
                layer: 1,
                change: LayerChange::Transform(Trs {
                    translation: Vec3::new(1.0, 2.0, 3.0),
                    rotation: Quat::from_rotation_y(0.5),
                    scale: Vec3::splat(2.0),
                }),
            },
            Edit::ChangeLayer {
                layer: 1,
                change: LayerChange::Relit(true),
            },
            Edit::ApplyCrop { layer: 1 },
            Edit::ReduceSh { layer: 1, keep: 2 },
            Edit::MoveScene {
                scene_move: SceneMove {
                    rotation: Quat::from_rotation_x(0.25),
                    scale: 2.0,
                    translation: Vec3::Y,
                },
            },
            Edit::SetUnits {
                per_meter: Some(3.0),
            },
            Edit::MoveSelection {
                delta: Mat4::from_translation(Vec3::X),
                soft: Some(0.5),
            },
            Edit::MergeSplats {
                splats: vec![0, 1, 2],
                sizes: vec![2, 1],
                weights: vec![1.0, 0.5, 1.0],
                merged: into_cloud(checked(splats(2), 2, 0, true).unwrap(), 2),
            },
            Edit::Paint {
                splats: vec![2, 0],
                weights: vec![0.5, 1.0],
                paint: Paint {
                    mode: PaintMode::Tint,
                    set_opacity: true,
                    ..Paint::default()
                },
            },
            Edit::Deform {
                lattice: bent_lattice(),
            },
            Edit::Select {
                splats: Which::Mask(vec![5, 1]),
                mode: SelectionMode::Intersect,
            },
            Edit::Select {
                splats: Which::Layer(3),
                mode: SelectionMode::Subtract,
            },
            Edit::SetStates {
                splats: Which::Unselected,
                change: Change::Lock,
            },
            Edit::SetLighting {
                lighting: LightingSettings {
                    sun: true,
                    sun_color: [1.0, 0.5, 0.25],
                    tone_mapping: 1,
                    ..LightingSettings::default()
                },
            },
            Edit::AddMeasurement {
                measurement: Measurement {
                    name: "tape".into(),
                    visible: false,
                    kind: MeasureKind::Distance {
                        points: vec![Vec3::ZERO, Vec3::X],
                    },
                },
            },
            Edit::ChangeMeasurement {
                index: 2,
                measurement: Measurement {
                    name: "height".into(),
                    visible: true,
                    kind: MeasureKind::FromPlane {
                        point: Vec3::ZERO,
                        normal: Vec3::Y,
                        targets: vec![Vec3::ONE],
                    },
                },
            },
            Edit::RemoveMeasurement { index: 1 },
            Edit::Batch(vec![
                Edit::SetUnits { per_meter: None },
                Edit::Batch(vec![Edit::RemoveLayer { layer: 0 }]),
            ]),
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
            Edit::Paint {
                splats: (0..3000).collect(),
                weights: vec![0.5; 3000],
                paint: Paint::default(),
            },
            Edit::Deform {
                lattice: bent_lattice(),
            },
            Edit::Select {
                splats: Which::Unselected,
                mode: SelectionMode::Set,
            },
            Edit::SetStates {
                splats: Which::Mask(vec![u32::MAX; 3000 / 32]),
                change: Change::Delete,
            },
        ];
        for edit in edits {
            assert_eq!(assert_edit_undoes(&mut doc(), edit), Ok(true));
        }
    }
}
