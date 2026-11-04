# Roadmap

Open work, roughly by area. Move items out as they land.

## Next up

- Photoreal mesh-in-capture.

## Lighting

### Environment capture

- A movable probe point.
- Re-capture automatically after edits.
- Captures that blend several probes, for big meshes.

### Contact shadows

- Map clusters for far-apart meshes.
- A high-quality stills mode.

### Relighting

Design: `docs/design/relighting.md`.

- Detect sunny captures. Luminance vs normal needs the normal's sign: try orienting by the
  scene up, or outward from local centroids.
- Relit splats in "Capture from splats".

## Layers

- Groups and multi-select (deferred).

## Scene setup

Design: `docs/design/scene-setup.md`.

**Done:** Level Scene, the pick API, Measure + Set length (with ΔX/ΔY/ΔZ and From plane), the
Level tool (one click or three points), crop volumes and the Align tool (point pairs).

**Open:**

- Align: refine with ICP after the point pairs, or isolate a selection subject.
- Draw the cut part ghosted while cropping.
- Align heading (two points along a wall).
- Save measurements in projects.
- Reference planes kept in the document, shared by tools (plane crop, select by side,
  section view, mirror): see the end of section 1 of the design.

## Walk

- A better scale guess (5.8× too big on a metric 15M-splat scan), or a two-point
  "set scale" measurement.
- Build the walk source off the UI thread too (~0.3 s for 15M splats). Selections bump the
  revision, so a selection made while walking costs one rebuild.
- Faster tiles (cluster removal is ~25 % of a tile).
- Smoother voxel-staircase walls.

## Plugin API

Docs: `docs/plugins.md`.

**In place (compile-time plugins):**

- Tools and panels, both with viewport overlays.
- Menu items, with clipboard commands, checkboxes and submenus.
- Camera moves and view settings.
- Splat and mesh formats; project formats (`.gwproj` is one).
- WGSL per-splat filters.
- Values and colors, settings between sessions, plugin data in documents.
- Depth-tested lines, markers and meshes drawn in the scene (`ScenePainter`).

**In place (sandboxed plugins):** WebAssembly components (`gw-plugin-wasm`, desktop only) add
menu items, panels (UI as data, with overlays in the scene and saved settings), splat formats,
background jobs, splat edits and viewport tools (with their own keys, saved settings, surface
picks and hit previews).

**Open:**

- Sandboxed plugins on the web: the next phase in `docs/design/sandboxed-plugins.md`.
- Show the active tool's keys somewhere (status bar, Controls window). A tool's keys win over
  the app's while it's active (H doesn't hide while a tool that took H is picked), so a taken
  shortcut shouldn't be a surprise.
- See-through geometry is drawn over all splats (there's no splat depth to test it against).

## Selection

### Attribute selection

- A "connected only" option for Select Similar: grow from the click through neighbours
  (needs a spatial index).
- An isolation / local density attribute for floaters (CPU job, grid neighbour counts).
- "Edit in panel": hand the Similar tool's filter to the panel.
- Saved user presets.
- Rules combined with Any as well as All.

### Depth limit

- Translucent surfaces have no opaque fragment, so nothing limits there.
- Meshes don't count as surface yet.

## Generate and process

### Decimate

Asked for after a 10M → 1M porch bake came out as polka dots. The refit is done.

- A merge cost from the coverage/color error of the fitted merge, instead of Runnalls.
  Runnalls grows with mass, so all groups end up the same size; flat areas should get big,
  stretched splats and detail small ones.
- Refit merged colors too.
- Bake dense → decimate to a final budget in one job (adaptive bake). ~2.5 GB for 10M SH-3
  splats, so maybe per part.

### Fill

- Multithreaded (~1.1 s per 1M selected splats).
- A coverage preview overlay.

## File formats

- glTF `KHR_gaussian_splatting` import/export.
- PlayCanvas compressed PLY (`chunk` element, currently refused in `ply.rs`).
- SOG: unbundled `meta.json` folders.
- SOG: smaller files. Needs a better lossless WebP encoder: ours are 10–20 % bigger than
  splat-transform's, and 2.5× on near-constant images.

## Rendering and performance

### Splat frame time

The sort is now the biggest part (~4.8 ms for 14.5M keys, ~1/3 of memory bandwidth).

- Fewer key bits (24-bit log depth = 3 passes).
- Fused count/scatter (onesweep).
- Subgroups where available.
- The draw (~6.5 ms, input-limited) might move to a compute rasterizer like Brush's.

### Other

- DX12 pipeline creation is slow with FXC (~5 s): switch to DXC.
- Fewer full CPU passes per edit on huge scenes: they run in parallel now (~23 ms per
  selection on 20M splats, 16 cores), but the single-threaded web build still does ~120 ms.
  Next: counts kept up to date by the commands, and caches keyed by a content revision that
  selection changes don't bump (scene sphere, walk grid, layer counts).
- Lower memory peaks when big edits add splats. Duplicating 17.8M of the house scene's 19.8M
  splats peaks at ~11 GB (~3.5 GB before it), ~8.7 GB after. Two ~1 GB savings:
  - Pack splats straight into wgpu's staging memory (`Queue::write_buffer_with`) in
    `GpuSplats::write_splats` and the first upload, instead of packing into `Vec`s that
    `write_buffer` then copies (the packed data exists twice; loading peaks too).
  - `SplatCloud::append`: reserve exactly what's added rather than letting each `Vec`
    double (39.5M slots reserved for 37.6M splats, the old arrays alive during the copy).
  Also unexplained: ~1.5 GB of the peak, and why most of the 8.7 GB after it is committed but
  not in the working set (grown capacity? driver-mapped staging?).
- Chunked buffers beyond the per-binding limit.

## Command line

Notes: `docs/notes/cli.md`.

- Cleanup steps: apply a project's crops, delete by attribute rules (opacity, scale, …),
  crop by box/sphere.
- Formats through the plugin registry (plugins' formats too), once it can be built without
  egui.
- Recipe files that replay a list of steps, and recording one from the app's history.
- Mesh inputs and mesh outputs (glTF/PLY) for projects with mesh layers.

## Web

- The threaded build (jobs, file reading and saving, walk tiles on Web Workers, their
  parallel loops on a rayon pool of workers; see `app.md`) is in place. Open:
  - The UI thread's parallel loops (SH bands, splat packing, face selection) run on it
    alone on the web.
  - Sandboxed plugins on the web (see Plugins above).

## Editing tools

- Gizmo snapping and orientation.
- Lattice: view-aligned cages, soft falloff into unselected neighbours, multithreaded apply.

## Meshes

### Import and rendering

- More glTF extensions: `KHR_materials_*` (transmission, clearcoat, sheen, specular, ior),
  `KHR_lights_punctual`, `KHR_mesh_quantization`, Draco/meshopt.
- Picking/selecting nodes in the viewport, and per-node transforms in the Outliner.
- Alpha-masked shadow casters.
- Soft shadows / cascades for large scenes.
- Persist the HDRI path.

### Mesh editing

Goal: simple stand-ins (like Outer Shell blockers) need no other app.

**Done:** mesh primitives (Primitives → Make Mesh), hide/lock for faces, transforms of
selected faces, painting faces.

**Open:**

- Save face flags (hidden, locked) in projects.
- A cheaper drag preview for faces of big meshes (index subsets moved by the draw matrix).
- A live preview while painting faces.
- Leave hidden faces out of the bake.
- More mesh tools (extrude, merge vertices).

### Mesh-to-splat

Design: `docs/design/mesh-to-splat.md`.

- More than one GPU batch in flight, if the frame-paced bake is slow.
- Spacing from the scene's splat size.
- Two-sided shading for double-sided thin geometry (now mirrored).
- Scene splats in the sun's (and sky) maps.
- Environment captured from the splat scene.
- Bounce light: depth-peeled sky maps for "outdoors with cover", or a BVH for interiors.
- Sky map clusters for big scenes (a 30 m garden gets ~3 cm texels).

## Splats to mesh

Design: `docs/design/capture-priors.md`. Uses the capture (COLMAP cameras, LichtFeld MoGe-2
depth/normal priors, pinhole + OPENCV) for free-space carving, a TSDF field and normal
refinement.

**Done:** stages 1–4 (the capture data, view depth renders, the views in the field, depth
priors) and stage 5 (normal priors; house: reference → mesh median 2.38 → 2.05 cm).

**Open:**

- Depth-derived normals for captures without priors.
- Priors past a crop cut.
- Whole tiles missing at 4096 cells. Cause found, not fixed:
  - `fill_inside` seeds only from coarse *deep* samples. The coarse factor is ~11 there, so
    deep air starts ~33 cells above a surface, while a tile reaches only ~25 cells past its
    core. A tile with the lawn near its top gets no seed, fills solid and has no surface.
  - Fix options: seed from the tile border where the coarse flood found empty space, a finer
    coarse grid, or a bigger margin.
  - Open mode skips the fill, so it's unaffected.
- Harsh color transitions in some meshes (simplifier color weight? surfaces between
  differently colored splat layers?).
- Textures baked from the splats instead of vertex colors.
- A sparse field (only bricks near splats), so empty tiles cost nothing.
- Multithread the flood fill and Surface Nets.
- Optimal (solved) vertex placement when simplifying.
- A preview of the grid bounds.
