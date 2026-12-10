//! A job's edits come back from a worker apart (`lane.rs`) as bytes. Only
//! the kinds `editing` makes cross.

use super::{
    Change, Edit, Interpolation, Labeled, Lattice, LayerChange, Mat4, NewLayer, Paint, PaintMode,
    Quat, SceneMove, SelectionMode, SplatValues, Trs, Vec3, Which,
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
