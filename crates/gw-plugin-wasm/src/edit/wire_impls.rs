//! A job's edits come back from a worker apart (`lane.rs`) as bytes. Only
//! the kinds `editing` makes cross.

use gw_plugin_api::FaceTint;
use gw_plugin_api::gw_core::crop::{Crop, CropShape, CropVolume};
use gw_plugin_api::gw_core::lattice::{Interpolation, Lattice};
use gw_plugin_api::gw_core::lighting::LightingSettings;
use gw_plugin_api::gw_core::measure::{MeasureKind, Measurement};
use gw_plugin_api::gw_core::paint::{FacePaint, Paint, PaintMode};
use gw_plugin_api::gw_core::scene_setup::SceneMove;
use gw_plugin_api::gw_core::{
    Edit, Faces, LayerChange, NewLayer, SelectionMode, SplatValues, Splats as Which,
    StateChange as Change, Trs,
};

use super::Labeled;
use crate::wire::{In, Out, Result, Wire, wire};

wire!(struct Labeled { label, edit });

wire!(enum Edit {
    0 SetStates { splats, change },
    // The values are checked against the splats when it's made.
    1 SetSplats { splats, values },
    2 AddLayer { name, content, settings, select },
    3 ChangeLayer { layer, change },
    4 SetPluginData { key, layer, value },
    5 RemoveLayer { layer },
    6 DuplicateLayer { layer },
    7 MoveLayer { layer, target, above },
    8 MergeLayer { src, dst },
    9 ApplyCrop { layer },
    10 ReduceSh { layer, keep },
    11 MoveScene { scene_move },
    12 SetUnits { per_meter },
    13 MoveSelection { delta, soft },
    14 MergeSplats { splats, sizes, weights, merged },
    15 Paint { splats, weights, paint },
    16 Deform { lattice },
    17 Select { splats, mode },
    18 SetLighting { lighting },
    19 AddMeasurement { measurement },
    20 ChangeMeasurement { index, measurement },
    21 RemoveMeasurement { index },
    22 Batch(parts),
    23 SetUpAxis { up },
    24 SelectFaces { faces, mode },
    25 SetFaceStates { faces, change },
    26 SplitOffFaces { faces },
    27 PaintFaces { faces, paint };
    else "`editing` makes no such edit"
});

wire!(enum Which {
    0 Indices(indices),
    1 Mask(words),
    2 All,
    3 Selected,
    4 Unselected,
    5 Layer(layer),
});
wire!(enum Faces {
    0 Hits(hits),
    1 All,
    2 Selected,
    3 Unselected,
    4 Layer(layer),
});
wire!(struct FacePaint { key, weights, only });
wire!(struct FaceTint { faces, color });
wire!(enum Change { 0 Delete, 1 Hide, 2 Unhide, 3 Lock, 4 Unlock });
wire!(enum SelectionMode { 0 Set, 1 Add, 2 Subtract, 3 Intersect });
wire!(struct SplatValues {
    positions, scales, rotations, opacities, sh_dc, sh_rest, sh_rest_count,
});
wire!(enum NewLayer { 0 Splats(cloud), 1 Mesh(scene) });
wire!(enum LayerChange {
    0 Visible(visible),
    1 Name(name),
    2 Transform(transform),
    3 Relit(relit),
    4 Adjust(adjust),
    5 ContactShadows(settings),
    6 CapturedLight(light),
    7 LightBaked(baked),
    8 Crop(crop),
    9 NodeVisible { node, visible },
    10 NodeTransform { node, local };
    else "`editing` sets no such part"
});
wire!(struct Trs { translation, rotation, scale });
wire!(struct Crop { volumes });
wire!(struct CropVolume { shape, volume, cut, enabled });
wire!(enum CropShape { 0 Box, 1 Sphere });
wire!(struct SceneMove { rotation, scale, translation });
wire!(struct Paint { recolor, color, mode, strength, flatten, set_opacity, opacity });
wire!(enum PaintMode { 0 Paint, 1 Tint });
wire!(enum Interpolation { 0 Smooth, 1 Linear });
wire!(struct Measurement { name, visible, kind });
wire!(enum MeasureKind {
    0 Distance { points },
    1 FromPlane { point, normal, targets },
});

impl Wire for Lattice {
    fn put(&self, out: &mut Out) {
        out.put(&self.origin);
        out.put(&self.rotation);
        out.put(&self.size);
        self.resolution().iter().for_each(|n| out.put(n));
        out.put(&self.interpolation);
        out.put(&self.points);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        let (origin, rotation, size) = (input.get()?, input.get()?, input.get()?);
        let resolution = [input.get()?, input.get()?, input.get()?];
        let (interpolation, points) = (input.get()?, input.get()?);
        Self::from_parts(origin, rotation, size, resolution, interpolation, points)
            .map_err(String::from)
    }
}

/// As JSON, as projects save it: its fields cross without a line here for
/// each.
impl Wire for LightingSettings {
    fn put(&self, out: &mut Out) {
        out.put(&serde_json::to_string(self).expect("lighting is plain data"));
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        serde_json::from_str(&input.get::<String>()?).map_err(|e| format!("lighting: {e}"))
    }
}
