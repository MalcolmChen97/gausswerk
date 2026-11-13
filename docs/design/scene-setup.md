# Scene setup: measure, level, crop

Three tools for the first minutes after importing a capture: set its scale, make it level, cut
it down to what matters. Walk, the sun/sky, contact shadows and the meshing grid all assume a
sensible scale and up direction, and most captures have neither.

Status: done: Level to selection, the pick API, Measure with Set length, the Level tool and
crop volumes (`gw_core::{scene_setup, crop}`, Transform panel, `gw_tools::{MeasureTool, LevelTool,
CropTool}`); see `docs/notes/editing.md` for how each works and what differs from this sketch.

## Shared prerequisite: picking a surface point from a tool

Measure and three-point levelling need "the point on the surface under this pixel". The app
already does this for focus (`FrameParams::pick` → `pick.wgsl` → `pick::seen_depth`, plus
the mesh pick, then `receive_focus` turns the depth into a world point), but tools can't
ask for it.

Plugin API addition, shaped like jobs (a handle the tool polls):

```rust
// gw-plugin-api
pub enum ToolAction {
    // ..
    /// Find the surface point seen at a viewport pixel (splats and meshes,
    /// whichever is nearer); it arrives in the handle a few frames later.
    Pick([f32; 2], PickHandle),
}

/// `None` while pending; `Some(None)` if nothing solid is there.
#[derive(Clone, Default)]
pub struct PickHandle(Arc<Mutex<Option<Option<Vec3>>>>);

impl EditorContext<'_> {
    /// One pick is evaluated at a time; a newer request replaces a queued one.
    pub fn pick(&mut self, viewport_px: [f32; 2]) -> PickHandle { .. }
}
```

App side: generalise `pending_focus` into a pending pick with a consumer (`Focus` or
`Tool(PickHandle)`), and move the depth → world point maths out of `receive_focus` into a
function both use. Hover picking every frame is fine: the pick pass reads one pixel's
splat list, and a request made while one is in flight replaces the queued one, so
it can't pile up.

## 1. Measure / set scale

**Tool** `MeasureTool` (`ToolGroup::Other`, icon `RULER`, key `U`: `M` toggles the mip filter):

- Click a point, then a second point: the tool draws a line with its length as a label at
  the midpoint. Shift+click starts a chain (a polyline with each segment's length and the
  total). Esc clears the measurement.
- While hovering, the tool picks under the cursor and draws a dot on the surface, so it's
  clear what a click will hit. Points are world-space `Vec3`s; the overlay is drawn with
  `gw_tools::overlay::to_screen` (the lattice and transform tools still have their own
  copies, `project`, which could move to it).
- Options bar: **Real length** (meters) and **Set length**. Lengths show in m or cm once the
  scale is known, else in scene units.

**Set length rescales the document.** Type the real length of the measured segment (e.g.
"2.10 m" for a door's height). The tool computes `s = typed / measured` and applies one
undoable `Batch` (a `SetLayerTransforms` and a `SetUnits`) that scales every layer's `Trs` by `s` (meshes
included) about the measured points' centroid, so the measured spot stays in view. The measurement
is rescaled too, so it then reads the typed value. Captures (`CaptureRef`) live in layer
space, so COLMAP cameras and depth priors follow the layer transform and stay consistent.
For a chain, the total is what gets set.

The document also records the result: `units_per_meter: Option<f32>` on `Document`, saved in
`.gwproj`, becomes `1` after Set length (the scene is now metric) and is part of the same
`Batch` so undo restores it. `WalkSettings::units_per_meter` becomes "the document's value,
or the current guess when it's unset", and measurements show in metres once it's set.

A **Units only** option in `more_options` sets `units_per_meter` without moving anything,
for scenes that must keep their original coordinates (e.g. to stay aligned with an
external model).

**Measuring from a plane** (done): "the height between two floors" from two clicked points
reads too high unless one is exactly above the other. Measure's *From plane* mode fits the
plane of the surface around a click (splats or mesh faces within a radius on screen) and
measures later clicks square to it, with how far each target's own surface is from
parallel. The plane fitting is a shared `PlanePicker` (`gw_plugin_api`) so the Level tool
levels from one click too. Distance mode also shows each segment's ΔX/ΔY/ΔZ.

Later: save measurements in the project as annotations, and snap to vertices on mesh
layers. *Reference planes*: planes kept in the document (named, shown, saved in
`.gwproj`, in world or layer space), made with `PlanePicker` and used by several tools: a
plane crop (a third crop shape that cuts a half-space), select by side of a plane, a
section/clipping view, mirroring, aligning scans by matching planes, snapping, and Measure
from a saved plane. Worth designing once a second of those is wanted; until then a plane
lives in the tool that made it.

## 2. Level / ground plane

The up direction is a discrete choice (`UpAxis`: ±Y, ±Z, stored in the project). Levelling
rotates the content so that a chosen plane's normal lines up with that axis. It doesn't
introduce a free-form up vector, so nothing that reads `camera.up` needs to change.

Two ways to get the plane:

- **From the selection** (no picking needed, so it can come first). Select a patch of
  floor with any selection tool and press *Level to selection*. The normal is already
  computed: `TransformTarget::orientation` is the selection's principal frame, and its Y
  axis is "across the thinnest extent, i.e. the normal of a flat patch". Flip it to agree
  with the current up vector.
- **Three points**: a `LevelTool` that picks three points on the floor (or more, then fits a
  least-squares plane) and previews the result.

Applying the level:

1. `R = Quat::from_rotation_arc(normal, up)`, pivot = plane centroid.
2. Optionally ("Put floor at 0") translate along up so the plane passes through the origin
   at height 0. Walk and the sky maps then get a meaningful ground height.
3. One `Batch` of `SetLayer` commands that pre-multiply every layer's `Trs` by the delta,
   meshes included. Captures (`CaptureRef`) live in layer space, so they follow.
   Preview it with `preview_layer` per layer before committing.

**Align heading** (done, the Level tool's Wall mode): once the floor is level, click a wall
(once, two points along it or three or more on it) and the scene turns about up only, so the
wall's front faces along a horizontal axis: the nearest one by default (at most 45°), or one
chosen. `SceneMove::heading` takes the horizontal parts of the wall's facing and the target
axis and turns by the signed angle between them about up (not `from_rotation_arc`, which for
opposite directions may pick an axis that tips the scene over). Applied like levelling.

## 3. Crop volume

A crop is a **per-layer, non-destructive** box or sphere. Splats whose centres fall outside
it are treated as hidden everywhere: drawing, picking, selection, sky/sun maps, export and
walk collision. You can keep adjusting it, and *Apply crop* turns it into ordinary
`DELETED` flags, so export and undo behave as they do today.

### Data

```rust
// gw-core/src/layer.rs
pub struct Crop {
    pub shape: CropShape,          // Box | Sphere
    /// Unit cube / unit sphere → layer space. In layer space so the
    /// crop moves with the layer's transform.
    pub volume: Trs,
    /// Keep the outside instead (cut a hole).
    pub invert: bool,
}

pub struct Layer {
    // ..
    pub crop: Option<Crop>,
}

impl Layer {
    /// Whether a splat centred at `local` (layer space) survives the crop.
    pub fn keeps(&self, local: Vec3) -> bool { .. }
}
```

Editing a crop is a plain `SetLayer` command, and the live preview is the existing
`ToolAction::PreviewLayer`. The layer table is rewritten every frame, so changing a crop
needs no GPU resync at all.

### GPU

`LayerGpu` is 192 bytes now (two `mat4`, a padded `mat3`, `params`), and the layer table is
a uniform of 256 entries, so each entry can take at most 256 bytes. Add the crop as
an affine layer→unit-volume matrix in three `vec4` rows (48 bytes → 240). Its shape and
`invert` need a slot: pack `relit` into the bit flags already in `params.z`
(`contact_flags`), and use the freed `params.w` for the shape (0 none, 1 box, 2 sphere;
negative = inverted).

One WGSL helper, `layer_keeps(layer, local_center) -> bool`, goes next to the existing
`layer.params.y` visibility checks. There are six: `splat.wgsl` (cs_project),
`pick.wgsl`, `select.wgsl`, `attributes.wgsl`, `sky.wgsl` and `sky_light.wgsl`. View-depth
renders (`view_depth.rs`) go through the same layer table.

### CPU

About a dozen places test `layer.is_shown()` together with the splat's state flags
(`layer::flatten` for export, `Document::is_selectable`, `selection_stats`,
`collision/source.rs`, `walk.rs`, `meshing/mod.rs`, ...). Rather than adding the crop
test to each one, add `Document::is_drawn(i)` (= not deleted, not hidden, layer shown,
`keeps(centre)`) and switch them all to it. That's a small refactor worth doing anyway.

### Tool

`CropTool` (`ToolGroup::Transform`, icon `CROP`):

- With no crop on the active layer, the first click on *Add box* / *Add sphere* fits one to
  the layer's `robust_bounds`, so a few distant floaters don't blow it up.
- Six face handles, dragged along their axis in screen space (the lattice tool's handle
  code is the starting point), plus `gw_tools::gizmo::interact` to move and rotate the
  whole volume. Ctrl snaps to the grid. The cut-away part can be drawn dimmed rather than
  hidden while the tool is active (a "ghost" look like `LOOK_DROPPED`), which makes
  adjusting much easier.
- Options bar: shape, invert, *Fit to selection*, *Apply* (crop → `DELETED`, then clear
  the crop; one `Batch`), *Remove*.
- The Layers panel shows a crop icon on cropped layers, with a toggle to disable the crop
  without deleting it.

Project file: `Crop` goes into the layer record. Older projects simply have no crop,
so this is additive.

## Order

1. **Level to selection**: no new API. `SetLayer` batches and previews already exist.
2. **Pick API** + **Measure** with Set length (rescales the document) + `units_per_meter` in the document (walk uses it).
3. **Three-point level**, which reuses the pick API.
4. **Crop**: the biggest of the three, because of the GPU layout change and the
   `is_drawn` refactor.

Tests: a kittest per tool on a synthetic scene (a tilted plane of splats → level → its
normal matches up within 0.5°; two splats a known distance apart → measure, Set length → the layers scaled and the measurement reads the typed value, undo restores both; crop a cube
and check selection, pick and export all skip the outside), plus a gw-render test that
`layer_keeps` and `Layer::keeps` agree on a grid of points.
